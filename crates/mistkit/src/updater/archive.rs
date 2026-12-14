//! An archive is staged once and digested while it arrives. The path is
//! private to this transaction and disappears on cancellation or failure.
use crate::filesystem::Stage;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub struct Archive {
    _directory: Stage,
    path: PathBuf,
    size: u64,
    digest: String,
}

pub(super) struct Writer {
    directory: Stage,
    path: PathBuf,
    output: File,
    digest: Sha256,
    size: u64,
}
impl Writer {
    pub(super) fn new() -> io::Result<Self> {
        let directory = Stage::new(&std::env::temp_dir())?;
        let path = directory.path().join("archive");
        let output = File::create_new(&path)?;
        Ok(Self {
            directory,
            path,
            output,
            digest: Sha256::new(),
            size: 0,
        })
    }
    pub(super) fn finish(self) -> io::Result<Archive> {
        self.output.sync_data()?;
        drop(self.output);
        Ok(Archive {
            _directory: self.directory,
            path: self.path,
            size: self.size,
            digest: format!("{:x}", self.digest.finalize()),
        })
    }
}
impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.output.write(buf)?;
        self.digest.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}
impl Archive {
    pub fn read_exact(input: impl Read, size: u64) -> io::Result<Self> {
        let mut writer = Writer::new()?;
        if io::copy(&mut input.take(size), &mut writer)? != size {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        writer.finish()
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn sha256(&self) -> &str {
        &self.digest
    }
    pub(super) fn send(&self, output: &mut impl Write) -> io::Result<()> {
        let file = File::open(self.path())?;
        if file.metadata()?.len() != self.size
            || io::copy(&mut file.take(self.size), output)? != self.size
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

#[test]
fn archive_consumes_only_signed_length_and_cleans_up() {
    let mut src = &b"abcNEXT"[..];
    let archive = Archive::read_exact(&mut src, 3).unwrap();
    assert_eq!(src, b"NEXT");
    assert_eq!(archive.sha256(), super::manifest::sha256_hex(b"abc"));
    let path = archive.path().to_owned();
    let mut data = Vec::new();
    archive.send(&mut data).unwrap();
    assert_eq!(data, b"abc");
    drop(archive);
    assert!(!path.exists());
    assert!(Archive::read_exact(&b"short"[..], 6).is_err());
}
