//! Common preflight for the offline signing tool and the in-app updater.

use crate::core::updater::{EXPECTED_BUNDLE_ID, UpdateManifest, parse_macos_version};
use objc2_foundation::{
    NSBundle, NSBundleExecutableArchitectureARM64, NSBundleExecutableArchitectureX86_64, NSURL,
};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

/// Inspect an authenticated release archive in a private, disposable directory.
pub fn verify_bundle_in_archive(archive: &[u8], manifest: &UpdateManifest) -> Result<(), String> {
    crate::core::updater::verify_release_manifest(manifest)?;
    crate::core::updater::verify_archive_bytes(archive, manifest)?;
    let parent = fs::canonicalize(std::env::temp_dir()).map_err(|e| e.to_string())?;
    UpdateStage::create(&parent)?
        .unpack(archive, manifest)
        .map(|_| ())
}

pub(crate) struct UpdateStage {
    pub(crate) dir: PathBuf,
    pub(crate) keep_backup: bool,
}

impl UpdateStage {
    pub(crate) fn create(parent: &Path) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let dir = parent.join(format!(
            ".Capo.app.update-{}-{nonce}-{seq}",
            std::process::id()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("创建独占更新目录失败：{e}"))?;
        Ok(Self {
            dir,
            keep_backup: false,
        })
    }

    pub(crate) fn unpack(
        &self,
        archive: &[u8],
        manifest: &UpdateManifest,
    ) -> Result<PathBuf, String> {
        let zip = self.dir.join("update.zip");
        fs::write(&zip, archive).map_err(|e| e.to_string())?;
        let unpacked = self.dir.join("payload");
        fs::create_dir(&unpacked).map_err(|e| e.to_string())?;
        let ok = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&zip)
            .arg(&unpacked)
            .status();
        if !ok.is_ok_and(|s| s.success()) {
            return Err("无法解压更新包".into());
        }
        let app = unpacked.join("Capo.app");
        for path in [
            &app,
            &app.join("Contents/Info.plist"),
            &app.join("Contents/MacOS/capo"),
        ] {
            if fs::canonicalize(path).ok().as_ref() != Some(path) {
                return Err("更新包布局无效".into());
            }
        }
        let info = bundle_metadata(&app)?;
        if info["CFBundleShortVersionString"].as_str() != Some(manifest.version.as_str())
            || info["CFBundleVersion"]
                .as_str()
                .and_then(|v| v.parse::<u32>().ok())
                != Some(manifest.build)
            || info["LSMinimumSystemVersion"]
                .as_str()
                .and_then(parse_macos_version)
                != parse_macos_version(&manifest.min_macos)
        {
            return Err("应用版本、构建号或最低系统版本与签名清单不一致".into());
        }
        let valid_signature = Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .status();
        if !valid_signature.is_ok_and(|s| s.success()) {
            return Err("更新包代码签名校验失败".into());
        }
        let arch = match manifest.arch.as_str() {
            "arm64" => NSBundleExecutableArchitectureARM64,
            "x86_64" => NSBundleExecutableArchitectureX86_64,
            _ => return Err("不支持的更新架构".into()),
        };
        let slices = NSURL::from_directory_path(&app)
            .and_then(|url| NSBundle::bundleWithURL(&url))
            .and_then(|bundle| bundle.executableArchitectures());
        if !slices.is_some_and(|s| s.iter().any(|cpu| cpu.unsignedIntValue() == arch)) {
            return Err("可执行文件的架构不兼容".into());
        }
        Ok(app)
    }
}

impl Drop for UpdateStage {
    fn drop(&mut self) {
        if !self.keep_backup {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

pub(crate) fn bundle_metadata(app: &Path) -> Result<serde_json::Value, String> {
    let plist = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .map_err(|e| e.to_string())?;
    if !plist.status.success() {
        return Err("无法读取应用 Info.plist".into());
    }
    let info: serde_json::Value =
        serde_json::from_slice(&plist.stdout).map_err(|e| e.to_string())?;
    if info["CFBundleIdentifier"] != EXPECTED_BUNDLE_ID
        || info["CFBundleExecutable"] != "capo"
        || info["CFBundlePackageType"] != "APPL"
    {
        return Err("应用包标识或可执行文件名称不匹配".into());
    }
    Ok(info)
}
