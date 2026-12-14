//! A single signed wire format. All installation decisions are bound to it.
#[cfg(feature = "offline-signing")]
pub mod offline;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use std::path::Path;

pub struct Record<'a> {
    pub version: &'a str,
    pub build: u32,
    pub arch: &'a str,
    pub minimum: &'a str,
    pub url: &'a str,
    pub sha256: &'a str,
    pub size: u64,
}
impl Record<'_> {
    pub fn payload(&self, prefix: &str) -> String {
        format!(
            "{prefix}\nversion={}\nbuild={}\narch={}\nmin_macos={}\nurl={}\nsha256={}\nsize={}\n",
            self.version.trim(),
            self.build,
            self.arch.trim(),
            self.minimum.trim(),
            self.url.trim(),
            self.sha256.trim().to_ascii_lowercase(),
            self.size
        )
    }
    pub fn verify(&self, prefix: &str, public: &str, sig: &str) -> Result<(), String> {
        let pk = VerifyingKey::from_bytes(&decode(public)?).map_err(|e| e.to_string())?;
        pk.verify_strict(
            self.payload(prefix).as_bytes(),
            &Signature::from_bytes(&decode(sig)?),
        )
        .map_err(|e| e.to_string())
    }
    pub fn archive(&self, bytes: &[u8]) -> Result<(), String> {
        self.check_digest(bytes.len() as u64, &format!("{:x}", Sha256::digest(bytes)))
    }
    pub(crate) fn check_digest(&self, size: u64, digest: &str) -> Result<(), String> {
        if size != self.size || digest != self.sha256 {
            return Err("Archive integrity check failed".into());
        }
        Ok(())
    }
    pub fn check_bundle(&self, path: &Path, id: &str) -> Result<(), String> {
        crate::bundle::verify(
            path,
            id,
            self.arch,
            self.version,
            Some(self.build),
            self.minimum,
        )
        .map(|_| ())
    }
}
pub(crate) fn decode<const N: usize>(s: &str) -> Result<[u8; N], String> {
    if s.len() != N * 2 || !s.is_ascii() {
        return Err("Invalid hex length".into());
    }
    let mut result = [0; N];
    for (i, b) in result.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|e| e.to_string())?
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use crate::updater::manifest::{UpdateManifest, bytes_to_hex};
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn minimum_os_and_cpu_are_bound_by_the_product_signature() {
        let mut doc = UpdateManifest {
            version: "1.2.3".into(),
            build: 1,
            arch: "universal".into(),
            min_macos: "13.0".into(),
            url: "https://example.org/archive".into(),
            sha256: "00".repeat(32),
            size: 10,
            ed25519_sig: String::new(),
            notes: String::new(),
        };
        let sk = SigningKey::from_bytes(&[1; 32]);
        let pk = bytes_to_hex(sk.verifying_key().as_bytes());
        let sig = bytes_to_hex(&sk.sign(doc.record().payload("test").as_bytes()).to_bytes());
        assert!(doc.record().verify("test", &pk, &sig).is_ok());
        assert!(doc.record().verify("other", &pk, &sig).is_err());
        doc.min_macos = "10.0".into();
        assert!(doc.record().verify("test", &pk, &sig).is_err());
        doc.min_macos = "13.0".into();
        doc.arch = "arm64".into();
        assert!(doc.record().verify("test", &pk, &sig).is_err());
    }
}
