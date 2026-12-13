//! Deserialize one attachment at a time and keep only its pending transaction.
use super::*;
use serde::de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
use std::fmt;

pub(super) struct Archive {
    pub root: Value,
    pub assets: Assets,
    pub files: Vec<PendingAttachment>,
}

struct Import<'a> {
    archive: Archive,
    store: &'a BlobStore,
    cancel: &'a AtomicBool,
    decoded: usize,
}
impl Import<'_> {
    fn stage(&mut self, row: Value, thumb: bool) -> Result<(), String> {
        checkpoint(self.cancel)?;
        let hash = required(&row, "hash", Value::as_str)?;
        let key = if thumb {
            Attachment::thumbnail(required(&row, "image_hash", Value::as_str)?)
        } else {
            Attachment::blob(hash, required(&row, "ext", Value::as_str)?)
        }
        .map_err(ioerr)?;
        if self.archive.assets.contains_key(&key) {
            return Err("备份中有重复附件".into());
        }
        let b64 = required(&row, "b64", Value::as_str)?;
        if b64.len() / 4 * 3 > MAX_DECODED - self.decoded + 2 {
            return Err("附件合计超过 768 MiB".into());
        }
        let mut bytes = decode_canonical_base64(b64.as_bytes())?;
        self.decoded += bytes.len();
        if self.decoded > MAX_DECODED {
            return Err("附件合计超过 768 MiB".into());
        }
        if sha256_hex(&bytes) != hash {
            return Err(format!("备份附件校验失败：{key:?}"));
        }
        drop(row);
        validate_attachment_payload(&key, &bytes)?;
        let blobs = self.store;
        // Thumbnail names identify the original image, so a different JPEG encoding
        // generated on this Mac is a valid local rendition of the same cache key.
        if matches!(key, Attachment::Thumbnail(_)) {
            match key.read(blobs) {
                Ok(local) if local != bytes => {
                    validate_attachment_payload(&key, &local)?;
                    bytes = local;
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => (),
            }
        }
        let digest = match &key {
            Attachment::Blob(hash, _) => hash.clone(),
            Attachment::Thumbnail(_) => sha256_hex(&bytes),
        };

        let pending = PendingAttachment::stage(blobs, &key, &bytes, digest).map_err(ioerr)?;
        self.archive.files.push(pending);
        self.archive
            .assets
            .insert(key, compute_content_hash(ClipKind::Image, &bytes));
        Ok(())
    }
}

struct Rows<'a, 'b>(&'a mut Import<'b>, bool);
impl<'de> DeserializeSeed<'de> for Rows<'_, '_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Rows<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("attachment array")
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        while let Some(row) = seq.next_element::<Value>()? {
            self.0.stage(row, self.1).map_err(S::Error::custom)?;
        }
        Ok(())
    }
}
impl<'de> Visitor<'de> for Import<'_> {
    type Value = Archive;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Reko backup")
    }
    fn visit_map<M: MapAccess<'de>>(mut self, mut map: M) -> Result<Archive, M::Error> {
        let mut seen = HashSet::new();
        while let Some(field) = map.next_key::<String>()? {
            if !seen.insert(field.clone()) {
                return Err(M::Error::custom("Duplicate field"));
            }
            match field.as_str() {
                "blobs" | "thumbnails" => {
                    map.next_value_seed(Rows(&mut self, field == "thumbnails"))?
                }
                "items" | "pinboards" | "format" => {
                    self.archive.root[field] = map.next_value::<Value>()?
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        if !seen.contains("blobs") || self.archive.root["format"] != "reko-backup-v1" {
            return Err(M::Error::custom("Invalid backup format"));
        }
        Ok(self.archive)
    }
}
pub(super) fn read(
    reader: impl Read,
    store: &BlobStore,
    cancel: &AtomicBool,
) -> Result<Archive, String> {
    use serde::Deserializer;
    let mut parser = serde_json::Deserializer::from_reader(reader);
    let import = Import {
        archive: Archive {
            root: json!({}),
            assets: Assets::new(),
            files: vec![],
        },
        store,
        cancel,
        decoded: 0,
    };
    let archive = parser.deserialize_map(import).map_err(|e| e.to_string())?;
    parser.end().map_err(|e| e.to_string())?;
    Ok(archive)
}
