use super::*;
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;

fn open(path: &Path, stamp: &Stamp) -> io::Result<fs::File> {
    if !exact(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || scan::cloud(&m) || &Stamp::new(&m) != stamp {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}
/// Keep exactly one compact record per candidate until duplicate membership
/// is established. Empty paths mark eliminated records during an in-place pass.
pub(super) struct Candidate {
    path: PathBuf,
    stamp: Stamp,
    bytes: u64,
    digest: [u8; 32],
}
impl Candidate {
    pub(super) fn new(path: PathBuf, m: &fs::Metadata) -> Self {
        Self {
            path,
            stamp: Stamp::new(m),
            bytes: m.blocks() * 512,
            digest: [0; 32],
        }
    }
    fn take_row(&mut self, kind: Kind, group: usize) -> Row {
        let mut row = Row::display(std::mem::take(&mut self.path), kind, self.bytes);
        row.group = group;
        row.modified = self.stamp.mtime.0;
        row
    }
}

fn digest(row: &Candidate, limit: u64, prog: &Progress) -> io::Result<[u8; 32]> {
    let mut f = open(&row.path, &row.stamp)?.take(limit);
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    while !prog.stop() {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finalize().into());
        }
        h.update(&buf[..n]);
    }
    Err(io::ErrorKind::Interrupted.into())
}
pub(super) fn identical(
    a: &Path,
    sa: &Stamp,
    b: &Path,
    sb: &Stamp,
    prog: &Progress,
) -> io::Result<bool> {
    if sa.len != sb.len || (sa.dev, sa.ino) == (sb.dev, sb.ino) {
        return Ok(false);
    }
    let mut x = open(a, sa)?;
    let mut y = open(b, sb)?;
    let (mut left, mut right) = ([0; 65536], [0; 65536]);
    let mut remaining = sa.len;
    while remaining > 0 && !prog.stop() {
        let n = remaining.min(left.len() as u64) as usize;
        x.read_exact(&mut left[..n])?;
        y.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(remaining == 0 && Stamp::new(&x.metadata()?) == *sa && Stamp::new(&y.metadata()?) == *sb)
}
fn retain_matches(files: &mut Vec<Candidate>) {
    files.sort_unstable_by_key(|r| (Reverse(r.stamp.len), r.digest));
    for group in files.chunk_by_mut(|a, b| a.stamp.len == b.stamp.len && a.digest == b.digest) {
        if let [only] = group {
            only.path.clear();
        }
    }
    files.retain(|r| !r.path.as_os_str().is_empty());
}

pub(super) fn groups(mut files: Vec<Candidate>, prog: &Progress, out: &mut Report) {
    const PREFIX: u64 = 8192;
    retain_matches(&mut files);
    for limit in [PREFIX, u64::MAX] {
        prog.total.store(0, Ordering::Relaxed);
        prog.checked.store(0, Ordering::Relaxed);
        // Prefixes of small files already contain the entire body.
        let needed = |r: &Candidate| limit == PREFIX || r.stamp.len > PREFIX;
        let count = files.iter().filter(|r| needed(r)).count();
        if count == 0 {
            break;
        }
        prog.total.store(count as u64, Ordering::Relaxed);
        for r in files.iter_mut().filter(|r| needed(r)) {
            if prog.stop() {
                return;
            }
            match digest(r, limit, prog) {
                Ok(hash) => r.digest = hash,
                Err(_) => {
                    r.path.clear();
                    out.skipped += 1;
                }
            }
            prog.checked.fetch_add(1, Ordering::Relaxed);
        }
        files.retain(|r| !r.path.as_os_str().is_empty());
        retain_matches(&mut files);
    }
    prog.total.store(0, Ordering::Relaxed);
    out.rows.reserve_exact(files.len());
    for (i, group) in files
        .chunk_by_mut(|a, b| a.stamp.len == b.stamp.len && a.digest == b.digest)
        .enumerate()
    {
        if prog.stop() {
            return;
        }
        group.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let Some((first, rest)) = group.split_first_mut() else {
            continue;
        };
        let keeper = std::sync::Arc::new((first.path.clone(), first.stamp.clone()));
        let start = out.rows.len();
        for file in rest {
            if prog.stop() {
                return;
            }
            if !identical(&keeper.0, &keeper.1, &file.path, &file.stamp, prog).unwrap_or(false) {
                out.skipped += 1;
                continue;
            }
            if out.rows.len() == start {
                out.rows.push(first.take_row(Kind::Original, i + 1));
            }
            let mut row = file.take_row(Kind::Copy, i + 1);
            row.stamp = Some(file.stamp.clone());
            row.keeper = Some(keeper.clone());
            out.rows.push(row);
        }
    }
}
