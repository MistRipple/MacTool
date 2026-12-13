//! Buffered, bounded I/O for the REKOENC1 file format. Authenticate the
//! entire ciphertext before decoding any JSON or creating attachment files.
use super::*;
use std::io::{BufReader, BufWriter, Seek, SeekFrom};
const CHUNK: usize = 128 * 1024;

struct Mac {
    inner: Sha256,
    outer: Sha256,
}
impl Mac {
    fn new(key: &[u8; 32], header: &[u8]) -> Self {
        let mut ipad = [0x36u8; 64];
        let mut opad = [0x5cu8; 64];
        for i in 0..32 {
            ipad[i] ^= key[i];
            opad[i] ^= key[i];
        }
        Self {
            inner: Sha256::new().chain_update(ipad).chain_update(header),
            outer: Sha256::new().chain_update(opad),
        }
    }
    fn finish(self) -> [u8; 32] {
        self.outer
            .chain_update(self.inner.finalize())
            .finalize()
            .into()
    }
}
struct Cipher {
    key: [u8; 32],
    nonce: [u8; 16],
    position: u64,
}
impl Cipher {
    fn new(header: &[u8; 40], password: &str) -> (Self, Mac) {
        let (key, mac) = derive_keys(password, header[8..24].try_into().unwrap());
        (
            Self {
                key,
                nonce: header[24..].try_into().unwrap(),
                position: 0,
            },
            Mac::new(&mac, header),
        )
    }
    fn apply(&mut self, mut data: &mut [u8]) {
        while !data.is_empty() {
            let skip = (self.position % 32) as usize;
            let n = data.len().min(32 - skip);
            let block = Sha256::new()
                .chain_update(self.key)
                .chain_update(self.nonce)
                .chain_update((self.position / 32).to_le_bytes())
                .finalize();
            for (byte, k) in data[..n].iter_mut().zip(&block[skip..]) {
                *byte ^= *k;
            }
            data = &mut data[n..];
            self.position += n as u64;
        }
    }
}
pub(super) struct Output<'a> {
    file: fs::File,
    crypto: Option<(Cipher, Mac)>,
    remaining: u64,
    cancel: &'a AtomicBool,
}
impl Write for Output<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        checkpoint(self.cancel).map_err(io::Error::other)?;
        let len = bytes.len().min(CHUNK);
        self.remaining = self
            .remaining
            .checked_sub(len as u64)
            .ok_or_else(|| io::Error::other("备份文件超过 1 GiB"))?;
        if let Some((cipher, mac)) = &mut self.crypto {
            let mut buf = bytes[..len].to_vec();
            cipher.apply(&mut buf);
            mac.inner.update(&buf);
            self.file.write_all(&buf)?;
        } else {
            self.file.write_all(&bytes[..len])?
        }
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub(super) fn output<'a>(
    mut file: fs::File,
    pwd: Option<&str>,
    cancel: &'a AtomicBool,
) -> Result<BufWriter<Output<'a>>, String> {
    let crypto = if let Some(pass) = pwd {
        let mut header = [0; 40];
        header[..8].copy_from_slice(BACKUP_MAGIC_ENC);
        fill_random(&mut header[8..])?;
        file.write_all(&header)
            .and_then(|_| file.write_all(&[0; 32]))
            .map_err(ioerr)?;
        Some(Cipher::new(&header, pass))
    } else {
        None
    };
    let remaining = MAX_ARCHIVE - file.stream_position().map_err(ioerr)?;
    Ok(BufWriter::with_capacity(
        CHUNK,
        Output {
            file,
            crypto,
            remaining,
            cancel,
        },
    ))
}
pub(super) fn finish(writer: BufWriter<Output>) -> io::Result<()> {
    let mut out = writer.into_inner().map_err(|e| e.into_error())?;
    if let Some((_, mac)) = out.crypto {
        out.file.seek(SeekFrom::Start(40))?;
        out.file.write_all(&mac.finish())?;
    }
    out.file.sync_all()
}

struct Input<'a> {
    file: fs::File,
    remaining: u64,
    cipher: Option<Cipher>,
    cancel: &'a AtomicBool,
    identity: mistkit::filesystem::Identity,
    path: &'a Path,
}
impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        checkpoint(self.cancel).map_err(io::Error::other)?;
        if self.remaining == 0 {
            return if self.identity.matches(self.path) {
                Ok(0)
            } else {
                Err(io::Error::other("备份文件已更改"))
            };
        }
        let len = buf.len().min(self.remaining as usize);
        if len == 0 {
            return Ok(0);
        }
        let n = self.file.read(&mut buf[..len])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(c) = &mut self.cipher {
            c.apply(&mut buf[..n]);
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

pub(super) fn input<'a>(
    path: &'a Path,
    password: Option<&str>,
    cancel: &'a AtomicBool,
) -> Result<(impl Read + 'a, bool), String> {
    let identity = mistkit::filesystem::Identity::read(path).map_err(ioerr)?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(ioerr)?;
    let len = file.metadata().map_err(ioerr)?.len();
    if len > MAX_ARCHIVE {
        return Err("备份文件超过 1 GiB".into());
    }
    let mut header = [0; 40];
    file.read_exact(&mut header[..8]).map_err(ioerr)?;
    let encrypted = header[..8] == *BACKUP_MAGIC_ENC;
    let cipher = if encrypted {
        let pass = password
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("此备份已加密，请输入备份密码")?;
        let mut tag = [0; 32];
        file.read_exact(&mut header[8..])
            .and_then(|_| file.read_exact(&mut tag))
            .map_err(ioerr)?;
        let (cipher, mut mac) = Cipher::new(&header, pass);
        let mut buf = vec![0; CHUNK];
        let mut body = (&mut file).take(len - 72);
        loop {
            checkpoint(cancel)?;
            let n = body.read(&mut buf).map_err(ioerr)?;
            if n == 0 {
                break;
            }
            mac.inner.update(&buf[..n]);
        }
        let diff = mac
            .finish()
            .iter()
            .zip(tag)
            .fold(0u8, |v, (a, b)| v | (a ^ b));
        if diff != 0 || !identity.matches(path) {
            return Err("备份密码错误或文件已被篡改".into());
        }
        Some(cipher)
    } else {
        None
    };
    let offset = if encrypted { 72 } else { 0 };
    file.seek(SeekFrom::Start(offset)).map_err(ioerr)?;
    Ok((
        BufReader::with_capacity(
            CHUNK,
            Input {
                file,
                remaining: len - offset,
                cipher,
                cancel,
                identity,
                path,
            },
        ),
        encrypted,
    ))
}
