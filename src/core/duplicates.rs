use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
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
fn digest(row: &Row, limit: u64, prog: &Progress) -> io::Result<[u8; 32]> {
    let mut f = open(&row.path, row.stamp.as_ref().unwrap())?.take(limit);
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
pub(super) fn groups(files: Vec<Row>, prog: &Progress, out: &mut Report) {
    let mut sizes = BTreeMap::<u64, Vec<Row>>::new();
    for r in files {
        sizes
            .entry(r.stamp.as_ref().unwrap().len)
            .or_default()
            .push(r)
    }
    let mut groups: Vec<_> = sizes.into_values().rev().filter(|g| g.len() > 1).collect();
    for limit in [8192, u64::MAX] {
        prog.total.store(0, Ordering::Relaxed);
        prog.checked.store(0, Ordering::Relaxed);
        prog.total.store(
            groups.iter().map(|g| g.len() as u64).sum(),
            Ordering::Relaxed,
        );
        let mut next = vec![];
        for group in groups {
            let mut hashes = BTreeMap::<[u8; 32], Vec<Row>>::new();
            for r in group {
                if prog.stop() {
                    return;
                }
                match digest(&r, limit, prog) {
                    Ok(hash) => hashes.entry(hash).or_default().push(r),
                    Err(_) => out.skipped += 1,
                }
                prog.checked.fetch_add(1, Ordering::Relaxed);
            }
            next.extend(hashes.into_values().filter(|g| g.len() > 1));
        }
        groups = next;
    }
    prog.total.store(0, Ordering::Relaxed);
    for (i, mut group) in groups.into_iter().enumerate() {
        if prog.stop() {
            return;
        }
        group.sort_by(|a, b| a.path.cmp(&b.path));
        let mut it = group.into_iter();
        let mut first = it.next().unwrap();
        first.kind = Kind::Original;
        first.group = i + 1;
        let stamp = first.stamp.take().unwrap();
        let mut rest = vec![];
        for mut copy in it {
            if identical(
                &first.path,
                &stamp,
                &copy.path,
                copy.stamp.as_ref().unwrap(),
                prog,
            )
            .unwrap_or(false)
            {
                copy.group = i + 1;
                copy.keeper = Some((first.path.clone(), stamp.clone()));
                rest.push(copy)
            } else {
                out.skipped += 1
            }
        }
        if !rest.is_empty() {
            out.rows.push(first);
            out.rows.extend(rest)
        }
    }
}
