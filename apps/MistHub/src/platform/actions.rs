use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use misthub::core::catalog::{AuditedScriptSpec, REGISTRY_AUDITED_SCRIPT_PREFIX};
use misthub::core::updater::sha256_hex;

use crate::platform::installer::fetch_url_bytes_blocking;

/// Registers a newly installed/updated `.app` bundle with macOS LaunchServices so Spotlight,
/// Finder, and Open With immediately pick up its latest metadata.
pub fn register_with_launch_services(app_path: &Path) {
    let lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
    if Path::new(lsregister).is_file() {
        let _ = Command::new(lsregister).arg("-f").arg(app_path).output();
    }
}

// ---------------------------------------------------------------------------
// Audited, SHA-256-Pinned Helper Script Verification & Execution
// ---------------------------------------------------------------------------

const MAX_AUDITED_SCRIPT_BYTES: usize = 32 * 1024;

/// Downloads an audited helper script from `MistRipple/misthub-registry` and verifies its exact SHA-256
/// before showing the full source code to the user for explicit risk confirmation.
pub fn fetch_and_verify_audited_script(script: &AuditedScriptSpec) -> Result<String, String> {
    if !script.raw_url.starts_with(REGISTRY_AUDITED_SCRIPT_PREFIX) {
        return Err("安全拦截：脚本来源不在受信任的 misthub-registry 审核目录内".to_string());
    }
    let bytes = fetch_url_bytes_blocking(&script.raw_url, 15.0, MAX_AUDITED_SCRIPT_BYTES)
        .map_err(|e| format!("拉取已审核脚本失败：{e}"))?;
    if bytes.is_empty() || bytes.len() > MAX_AUDITED_SCRIPT_BYTES {
        return Err("安全拦截：脚本体积超出 32 KB 安全上限".to_string());
    }
    let actual_sha = sha256_hex(&bytes);
    if !actual_sha.eq_ignore_ascii_case(&script.sha256) {
        return Err(format!(
            "安全拦截：脚本 SHA-256 校验不匹配（预期 {}，实际 {}），已拒绝执行！",
            &script.sha256[..12.min(script.sha256.len())],
            &actual_sha[..12.min(actual_sha.len())]
        ));
    }
    String::from_utf8(bytes).map_err(|_| "安全拦截：脚本不是合法的 UTF-8 文本".to_string())
}

/// Executes a SHA-256-verified helper script ONLY after explicit user confirmation.
pub fn execute_audited_script(
    script_source: &str,
    app_path: &Path,
    app_id: &str,
) -> Result<String, String> {
    let mut child = Command::new("/bin/sh")
        .arg("-e")
        .env("MISTHUB_APP_PATH", app_path)
        .env("MISTHUB_APP_ID", app_id)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 /bin/sh 失败：{e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script_source.as_bytes())
            .map_err(|e| format!("写入脚本内容失败：{e}"))?;
    }

    let out = child
        .wait_with_output()
        .map_err(|e| format!("等待脚本执行完成失败：{e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(if stdout.is_empty() {
            "脚本执行完成（退出码 0）".to_string()
        } else {
            stdout
        })
    } else {
        Err(format!(
            "脚本执行失败（退出码 {}）：{}",
            out.status.code().unwrap_or(-1),
            if !stderr.is_empty() { stderr } else { stdout }
        ))
    }
}
