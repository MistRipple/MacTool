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
    pub(super) fn from_bulk(path: PathBuf, stamp: Stamp, alloc_bytes: u64) -> Self {
        Self {
            path,
            stamp,
            bytes: alloc_bytes,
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
    let raw = open(&row.path, &row.stamp)?;
    let mut f = (&raw).take(limit);
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    while !prog.stop() {
        let n = f.read(&mut buf)?;
        if n == 0 {
            if Stamp::new(&raw.metadata()?) != row.stamp {
                return Err(io::ErrorKind::InvalidData.into());
            }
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

fn copy_suffix_rank(path: &Path) -> u8 {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let has_copy_marker = [
        "-copy",
        "_copy",
        " copy",
        "-backup",
        "_backup",
        " backup",
        "-old",
        "_old",
        " 副本",
        "的副本",
    ]
    .iter()
    .any(|suffix| stem.len() > suffix.len() && stem.ends_with(suffix));
    let has_numbered_dup = stem.ends_with(')')
        && stem.rfind(" (").is_some_and(|pos| {
            pos > 0
                && stem[pos + 2..stem.len() - 1]
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                && stem.len() > pos + 3
        });
    u8::from(has_copy_marker || has_numbered_dup)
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
        if limit == PREFIX {
            prog.set_detail("计算前缀哈希", "Hashing file prefixes");
        } else {
            prog.set_detail("计算完整哈希", "Hashing full files");
        }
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
    let verify_pairs: usize = files
        .chunk_by(|a, b| a.stamp.len == b.stamp.len && a.digest == b.digest)
        .map(|g| g.len().saturating_sub(1))
        .sum();
    prog.checked.store(0, Ordering::Relaxed);
    prog.total.store(verify_pairs as u64, Ordering::Relaxed);
    prog.set_detail("逐字节精确核验", "Verifying byte-for-byte");
    out.rows.reserve_exact(files.len());
    let mut group_id = 0usize;
    for group in files.chunk_by_mut(|a, b| a.stamp.len == b.stamp.len && a.digest == b.digest) {
        if prog.stop() {
            return;
        }
        group.sort_unstable_by(|a, b| {
            (
                copy_suffix_rank(&a.path),
                a.path.components().count(),
                &a.path,
            )
                .cmp(&(
                    copy_suffix_rank(&b.path),
                    b.path.components().count(),
                    &b.path,
                ))
        });
        let Some(anchor_idx) = group.iter().position(|c| open(&c.path, &c.stamp).is_ok()) else {
            out.skipped += group.len();
            prog.checked
                .fetch_add(group.len().saturating_sub(1) as u64, Ordering::Relaxed);
            continue;
        };
        if anchor_idx > 0 {
            out.skipped += anchor_idx;
            prog.checked.fetch_add(anchor_idx as u64, Ordering::Relaxed);
        }
        let Some((first, rest)) = group[anchor_idx..].split_first_mut() else {
            continue;
        };
        let keeper = std::sync::Arc::new((first.path.clone(), first.stamp.clone()));
        let start = out.rows.len();
        let mut current_group = 0;
        for file in rest {
            if prog.stop() {
                return;
            }
            let same =
                identical(&keeper.0, &keeper.1, &file.path, &file.stamp, prog).unwrap_or(false);
            prog.checked.fetch_add(1, Ordering::Relaxed);
            if !same {
                out.skipped += 1;
                continue;
            }
            if out.rows.len() == start {
                group_id += 1;
                current_group = group_id;
                out.rows.push(first.take_row(Kind::Original, current_group));
            }
            let mut row = file.take_row(Kind::Copy, current_group);
            row.stamp = Some(file.stamp.clone());
            row.keeper = Some(keeper.clone());
            out.rows.push(row);
        }
    }
    prog.total.store(0, Ordering::Relaxed);
}
