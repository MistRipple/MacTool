#!/usr/bin/env bash
set -euo pipefail

MODE="${1:-all}"
APP_BUNDLE="/Applications/Velo.app"
VELO_ID="dev.velo.viewer"

if [[ "$MODE" != "all" && "$MODE" != "images" && "$MODE" != "restore" ]]; then
    echo "Usage: $0 [all|images|restore]"
    exit 1
fi

if [[ "$MODE" != "restore" ]]; then
    if [[ ! -d "$APP_BUNDLE" ]]; then
        echo "Error: $APP_BUNDLE not found. Run ./scripts/bundle_app.sh and copy to /Applications first."
        exit 1
    fi
    LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
    if [[ -x "$LSREGISTER" ]]; then
        "$LSREGISTER" -f "$APP_BUNDLE"
    fi
fi

swift - "$MODE" "$APP_BUNDLE" "$VELO_ID" << 'SWIFT'
import AppKit
import CoreServices
import Foundation
import UniformTypeIdentifiers

let mode = CommandLine.arguments[1]
let veloAppURL = URL(fileURLWithPath: CommandLine.arguments[2])
let veloID = CommandLine.arguments[3]

let imageUTIs: [String] = [
    "public.jpeg",
    "public.png",
    "public.heic",
    "public.heif",
    "org.webmproject.webp",
    "com.compuserve.gif",
    "public.tiff",
    "com.microsoft.bmp",
    "public.avif",
    "public.jpeg-2000",
    "com.microsoft.ico",
    "com.adobe.raw-image",
    "public.camera-raw-image",
    "com.canon.cr2-raw-image",
    "com.canon.cr3-raw-image",
    "com.nikon.raw-image",
    "com.sony.arw-raw-image",
    "com.fuji.raw-image",
]

let videoUTIs: [String] = [
    "public.mpeg-4",
    "com.apple.quicktime-movie",
    "com.apple.m4v-video",
]

func setDefault(utis: [String], appURL: URL?, bundleID: String) {
    let ws = NSWorkspace.shared
    for uti in utis {
        // 1. Set via CoreServices .all role (matches Finder "Change All...")
        _ = LSSetDefaultRoleHandlerForContentType(uti as CFString, .all, bundleID as CFString)

        // 2. Also set via modern NSWorkspace API when available
        if let appURL = appURL, let utType = UTType(uti) {
            let sem = DispatchSemaphore(value: 0)
            ws.setDefaultApplication(at: appURL, toOpen: utType) { _ in
                sem.signal()
            }
            _ = sem.wait(timeout: .now() + 2.0)
        }

        let currentURL = UTType(uti).flatMap { ws.urlForApplication(toOpen: $0) }
        let currentName = currentURL?.deletingPathExtension().lastPathComponent
            ?? (LSCopyDefaultRoleHandlerForContentType(uti as CFString, .all)?.takeRetainedValue() as String? ?? "unknown")
        let matched = currentURL?.standardizedFileURL == appURL?.standardizedFileURL
            || (LSCopyDefaultRoleHandlerForContentType(uti as CFString, .all)?.takeRetainedValue() as String?) == bundleID
        let mark = matched ? "OK" : "CHECK"
        print("  [\(mark)] \(uti) -> \(currentName)")
    }
}

let previewURL = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.Preview")
let qtURL = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.QuickTimePlayerX")

switch mode {
case "all":
    print("Setting default app for images -> Velo:")
    setDefault(utis: imageUTIs, appURL: veloAppURL, bundleID: veloID)
    print("Setting default app for videos -> Velo:")
    setDefault(utis: videoUTIs, appURL: veloAppURL, bundleID: veloID)
case "images":
    print("Setting default app for images -> Velo:")
    setDefault(utis: imageUTIs, appURL: veloAppURL, bundleID: veloID)
case "restore":
    print("Restoring default app for images -> Preview:")
    setDefault(utis: imageUTIs, appURL: previewURL, bundleID: "com.apple.Preview")
    print("Restoring default app for videos -> QuickTime Player:")
    setDefault(utis: videoUTIs, appURL: qtURL, bundleID: "com.apple.QuickTimePlayerX")
default:
    break
}
SWIFT
