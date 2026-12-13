//! Inspect only headers and load commands, independent of Xcode command line tools.
use std::{fs::File, os::unix::fs::FileExt, path::Path};
const ARM: u32 = 0x0100000c;
const INTEL: u32 = 0x01000007;
pub const HOST: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x86_64"
};
pub fn supports(declared: &str, host: &str) -> bool {
    matches!(host, "arm64" | "x86_64" | "universal")
        && (declared == host || declared == "universal")
}
fn be(d: &[u8]) -> u32 {
    u32::from_be_bytes(d[..4].try_into().unwrap())
}
fn le(d: &[u8]) -> u32 {
    u32::from_le_bytes(d[..4].try_into().unwrap())
}

fn slice(f: &File, start: u64, len: u64, cpu: u32) -> Option<u32> {
    let mut h = [0; 32];
    f.read_exact_at(&mut h, start).ok()?;
    if le(&h) != 0xfeedfacf || le(&h[4..]) != cpu || le(&h[12..]) != 2 {
        return None;
    }
    let bytes = le(&h[20..]) as usize;
    if bytes > 4 * 1024 * 1024 || bytes as u64 + 32 > len {
        return None;
    }
    let mut buf = vec![0; bytes];
    f.read_exact_at(&mut buf, start + 32).ok()?;
    let mut rest = &buf[..];
    for _ in 0..le(&h[16..]) {
        let cmd = le(rest.get(..4)?);
        let size = le(rest.get(4..8)?) as usize;
        if size < 8 || size > rest.len() {
            return None;
        }
        match cmd {
            0x32 if size >= 24 && le(&rest[8..]) == 1 => return Some(le(&rest[12..])),
            0x24 if size >= 16 => return Some(le(&rest[8..])),
            _ => rest = &rest[size..],
        }
    }
    None
}
fn required(f: &File, cpu: u32) -> Option<u32> {
    let len = f.metadata().ok()?.len();
    let mut h = [0; 8];
    f.read_exact_at(&mut h, 0).ok()?;
    let width = match be(&h) {
        0xcafebabe => 20,
        0xcafebabf => 32,
        _ => return slice(f, 0, len, cpu),
    };
    let count = be(&h[4..]);
    if count > 32 {
        return None;
    }
    for i in 0..count {
        let mut b = [0; 32];
        f.read_exact_at(&mut b[..width], 8 + (i as usize * width) as u64)
            .ok()?;
        if be(&b) != cpu {
            continue;
        }
        let (start, size) = if width == 20 {
            (be(&b[8..]) as u64, be(&b[12..]) as u64)
        } else {
            (
                u64::from_be_bytes(b[8..16].try_into().ok()?),
                u64::from_be_bytes(b[16..24].try_into().ok()?),
            )
        };
        if start.checked_add(size)? > len {
            return None;
        }
        return slice(f, start, size, cpu);
    }
    None
}
pub fn check(path: &Path, arch: &str, system: u32) -> Result<(), String> {
    if !supports(arch, HOST) {
        return Err(format!("Unsupported architecture {arch}"));
    }
    let f = File::open(path).map_err(|e| e.to_string())?;
    for (name, cpu) in [("arm64", ARM), ("x86_64", INTEL)] {
        if arch != "universal" && name != arch {
            continue;
        }
        let min = required(&f, cpu)
            .ok_or_else(|| format!("Missing or invalid {name} slice in {}", path.display()))?;
        if min > system {
            return Err(format!("{} requires a newer macOS", path.display()));
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_slice_is_required() {
        let exe = std::env::current_exe().unwrap();
        check(&exe, HOST, u32::MAX).unwrap();
        assert!(check(&exe, "universal", u32::MAX).is_err());
        assert!(check(&exe, HOST, 0).is_err());
        assert!(!supports("arm64", "x86_64"));
        assert!(supports("universal", "x86_64"));
    }
}
