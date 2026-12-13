//! Explicit developer action. Only the named file types are changed.
use crate::workspace::Product;
use anyhow::{Context, Result, bail, ensure};
use block2::RcBlock;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSDate, NSError, NSRunLoop, NSString};
use objc2_uniform_type_identifiers::UTType;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

fn assign(identifier: &str, uti: &str) -> Result<()> {
    let workspace = NSWorkspace::sharedWorkspace();
    let url = workspace
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(identifier))
        .with_context(|| format!("install {identifier} before changing associations"))?;
    let kind = UTType::typeWithIdentifier(&NSString::from_str(uti))
        .with_context(|| format!("unknown UTI {uti}"))?;
    let matches = || {
        workspace
            .URLForApplicationToOpenContentType(&kind)
            .is_some_and(|current| current.path() == url.path())
    };
    if !matches() {
        let (send, recv) = mpsc::channel();
        let complete = RcBlock::new(move |error: *mut NSError| {
            // AppKit guarantees the NSError is valid for the duration of the callback.
            let message = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            let _ = send.send(message);
        });
        workspace.setDefaultApplicationAtURL_toOpenContentType_completionHandler(
            &url,
            &kind,
            Some(&complete),
        );
        let now = Instant::now();
        let mut done = false;
        while !done || !matches() {
            ensure!(
                now.elapsed() < Duration::from_secs(60),
                "macOS did not confirm {uti}"
            );
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.1));
            if let Ok(error) = recv.try_recv() {
                if let Some(message) = error {
                    bail!("{uti}: {message}");
                }
                done = true;
            }
        }
    }
    println!("PASS {uti} → {identifier}");
    Ok(())
}

pub fn run(app: &Product, mode: &str) -> Result<()> {
    ensure!(
        matches!(
            (app.slug.as_str(), mode),
            ("velo", "all" | "images" | "restore") | ("zipo", "all" | "restore")
        ),
        "expected velo all|images|restore or zipo all|restore"
    );
    for group in app.info["CFBundleDocumentTypes"]
        .as_array()
        .context("document types")?
    {
        let (handler, extra): (&str, &[&str]) = match group["CFBundleTypeName"].as_str() {
            Some("Image") => (
                "com.apple.Preview",
                &[
                    "public.jpeg-2000",
                    "com.adobe.raw-image",
                    "com.canon.cr2-raw-image",
                    "com.canon.cr3-raw-image",
                    "com.nikon.raw-image",
                    "com.sony.arw-raw-image",
                    "com.fuji.raw-image",
                ],
            ),
            Some("Video") if mode != "images" => ("com.apple.QuickTimePlayerX", &[]),
            Some("Archive File") => ("com.apple.archiveutility", &[]),
            _ => continue,
        };
        let types = group["LSItemContentTypes"].as_array().context("UTIs")?;
        for uti in types
            .iter()
            .filter_map(|v| v.as_str())
            .filter(|v| !matches!(*v, "public.image" | "com.adobe.photoshop-image"))
            .chain(extra.iter().copied())
        {
            assign(if mode == "restore" { handler } else { app.id() }, uti)?;
        }
    }
    Ok(())
}
