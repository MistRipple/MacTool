//! Transient storage for the v2 column writer. All columns share one memory
//! budget. Sealed blocks can be streamed in column order without materialising
//! the full output, and without mutating any existing read-only mapping.
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

use lz4_flex::block::{compress_into, decompress_into, get_maximum_output_size};
use memmap2::MmapMut;
use mistkit::filesystem::Stage;

const PAGE: usize = 128 * 1024;
const RESIDENT: usize = 24 * 1024 * 1024;

pub(super) struct Blocks {
    dir: PathBuf,
    capacity: usize,
    written: usize,
    in_memory: usize,
    memory: Option<MmapMut>,
    overflow: Option<File>,
    scratch: Vec<u8>,
}

// Local differences keep sequential offsets, inode numbers and timestamps
// compressible. Pages are independent, with the first value relative to zero.
// This transform never reaches the mmap file or the persisted CRC.
#[derive(Default, Clone, Copy)]
enum Encoding {
    #[default]
    Bytes,
    Words,
    Longs,
}
impl Encoding {
    fn transform<const RESTORE: bool>(self, page: &mut [u8]) {
        macro_rules! differences {
            ($t:ty) => {{
                let mut previous: $t = 0;
                for bytes in page.as_chunks_mut::<{ size_of::<$t>() }>().0 {
                    let value = <$t>::from_le_bytes(*bytes);
                    if RESTORE {
                        previous = previous.wrapping_add(value);
                        *bytes = previous.to_le_bytes();
                    } else {
                        *bytes = value.wrapping_sub(previous).to_le_bytes();
                        previous = value;
                    }
                }
            }};
        }
        match self {
            Self::Bytes => (),
            Self::Words => differences!(u32),
            Self::Longs => differences!(u64),
        }
    }
}

#[derive(Default)]
pub(super) struct Column {
    encoding: Encoding,
    tail: Vec<u8>,
    blocks: Vec<Block>,
}

struct Block {
    checksum: Option<u32>,
    offset: usize,
    size: usize,
}

impl Blocks {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            capacity: RESIDENT,
            written: 0,
            in_memory: 0,
            memory: None,
            overflow: None,
            scratch: Vec::new(),
        }
    }

    fn seal(&mut self, raw: &[u8]) -> io::Result<Block> {
        self.scratch.resize(get_maximum_output_size(PAGE), 0);
        let size = compress_into(raw, &mut self.scratch).map_err(io::Error::other)?;
        let offset = self.written;
        let end = offset
            .checked_add(size)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        if end <= self.capacity {
            if self.memory.is_none() {
                self.memory = Some(MmapMut::map_anon(self.capacity)?);
            }
            self.in_memory = end;
            self.memory.as_mut().unwrap()[offset..end].copy_from_slice(&self.scratch[..size]);
        } else {
            if self.overflow.is_none() {
                fs::create_dir_all(&self.dir)?;
                let stage = Stage::new(&self.dir)?;
                let path = stage.path().join("columns");
                let file = File::options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                // Keep only the descriptor. A cancellation, failure or process
                // exit cannot leave the names in an orphaned scratch file.
                fs::remove_file(path)?;
                self.overflow = Some(file);
            }
            self.overflow
                .as_mut()
                .unwrap()
                .write_all(&self.scratch[..size])?;
        }
        self.written = end;
        Ok(Block {
            offset,
            size,
            checksum: (end > self.capacity).then(|| crc32fast::hash(&self.scratch[..size])),
        })
    }

    fn read(&self, block: &Block, packed: &mut [u8], raw: &mut [u8]) -> io::Result<()> {
        let end = block.offset + block.size;
        let data = if end <= self.capacity {
            &self.memory.as_ref().unwrap()[block.offset..end]
        } else {
            let start = self.in_memory;
            let chunk = &mut packed[..block.size];
            self.overflow
                .as_ref()
                .unwrap()
                .read_exact_at(chunk, (block.offset - start) as u64)?;
            &*chunk
        };
        // Catch scratch corruption before it can be incorporated in a valid
        // output checksum and replace a working mapped snapshot.
        if block
            .checksum
            .is_some_and(|crc| crc32fast::hash(data) != crc)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "damaged snapshot scratch block",
            ));
        }
        let len = decompress_into(data, raw).map_err(io::Error::other)?;
        if len != PAGE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid snapshot block",
            ));
        }
        Ok(())
    }
}

impl Column {
    pub fn words() -> Self {
        Self {
            encoding: Encoding::Words,
            ..Self::default()
        }
    }
    pub fn longs() -> Self {
        Self {
            encoding: Encoding::Longs,
            ..Self::default()
        }
    }
    pub fn offsets() -> Self {
        Self {
            tail: vec![0; 4],
            ..Self::words()
        }
    }
    pub fn append_offset(&mut self, offset: usize, storage: &mut Blocks) -> io::Result<()> {
        let value = u32::try_from(offset).map_err(|_| io::ErrorKind::FileTooLarge)?;
        self.append(&value.to_le_bytes(), storage)
    }

    pub fn len(&self) -> usize {
        self.blocks.len() * PAGE + self.tail.len()
    }

    #[inline]
    pub fn append(&mut self, mut data: &[u8], storage: &mut Blocks) -> io::Result<()> {
        while !data.is_empty() {
            if self.tail.len() == PAGE {
                self.encoding.transform::<false>(&mut self.tail);
                self.blocks.push(storage.seal(&self.tail)?);
                self.tail.clear();
            }
            let take = data.len().min(PAGE - self.tail.len());
            self.tail.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        Ok(())
    }

    pub fn stream<W: Write>(
        &self,
        storage: &Blocks,
        w: &mut W,
        crc: &mut crc32fast::Hasher,
    ) -> io::Result<()> {
        if !self.blocks.is_empty() {
            let mut raw = vec![0; PAGE];
            let mut compressed = if storage.overflow.is_some() {
                vec![0; get_maximum_output_size(PAGE)]
            } else {
                Vec::new()
            };
            for block in &self.blocks {
                storage.read(block, &mut compressed, &mut raw)?;
                self.encoding.transform::<true>(&mut raw);
                w.write_all(&raw)?;
                crc.update(&raw);
            }
        }
        super::stream_aligned_bytes(w, crc, &self.tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn damaged_scratch_cannot_become_a_valid_snapshot() {
        let d = tempfile::tempdir().unwrap();
        let mut blocks = Blocks::new(d.path().into());
        blocks.capacity = 0;
        let mut col = Column::default();
        col.append(&vec![1; PAGE + 1], &mut blocks).unwrap();
        let file = blocks.overflow.as_ref().unwrap();
        let mut b = [0; 1];
        file.read_exact_at(&mut b, 0).unwrap();
        file.write_all_at(&[b[0] ^ 1], 0).unwrap();
        let err = col
            .stream(&blocks, &mut Vec::new(), &mut crc32fast::Hasher::new())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(d.path().read_dir().unwrap().count(), 0);
    }
    #[test]
    fn interleaved_columns_preserve_all_bytes_and_alignment_across_budget() {
        let d = tempfile::tempdir().unwrap();
        let mut blocks = Blocks::new(d.path().into());
        blocks.capacity = PAGE + 4096;
        let mut a = Column::words();
        let mut b = Column::longs();
        let mut x = 39149u32;
        let mut input = vec![0; PAGE * 4 + 7];
        for byte in &mut input {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (x >> 24) as u8;
        }
        for chunk in input.chunks(5103) {
            a.append(chunk, &mut blocks).unwrap();
            b.append(chunk, &mut blocks).unwrap();
        }
        assert!(blocks.overflow.is_some() && blocks.memory.is_some());
        assert_eq!(d.path().read_dir().unwrap().count(), 0);
        let mut raw = Vec::new();
        let mut crc = crc32fast::Hasher::new();
        for col in [a, b] {
            col.stream(&blocks, &mut raw, &mut crc).unwrap();
        }
        input.push(0);
        assert_eq!(raw, input.repeat(2));
        assert_eq!(crc.finalize(), crc32fast::hash(&raw));
    }
}
