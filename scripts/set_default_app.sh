#!/usr/bin/env bash
set -euo pipefail

MODE="${1:-all}"
APP_BUNDLE="/Applications/Velo.app"
VELO_ID="dev.velo.viewer"

if [[ "$MODE" != "all" && "$MODE" != "images" && "$MODE" != "restore" ]]; then
    echo "Usage: $0 [all|images|restore]"
    exit 1
fi

# Fallback Swift/Clang module cache when running in restricted sandboxes where $TMPDIR is unwritable
if [[ -z "${SWIFT_MODULECACHE_PATH:-}" ]]; then
    if ! mkdir -p "${TMPDIR:-/tmp}" 2>/dev/null || [[ ! -w "${TMPDIR:-/tmp}" ]]; then
        CACHE_DIR="${PWD}/.swift-modulecache"
        mkdir -p "$CACHE_DIR"
        export SWIFT_MODULECACHE_PATH="$CACHE_DIR"
        export CLANG_MODULE_CACHE_PATH="$CACHE_DIR"
    fi
fi

if [[ "$MODE" != "restore" ]]; then
    if [[ ! -d "$APP_BUNDLE" ]]; then
        echo "Error: $APP_BUNDLE not found. Install Velo.app to /Applications first."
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

func resolveCurrentHandler(for uti: String) -> (name: String, bundleID: String?, url: URL?) {
    let ws = NSWorkspace.shared
    let lsID = LSCopyDefaultRoleHandlerForContentType(uti as CFString, .all)?.takeRetainedValue() as String?
    let currentURL = UTType(uti).flatMap { ws.urlForApplication(toOpen: $0) }
    let name = currentURL?.deletingPathExtension().lastPathComponent ?? lsID ?? "unknown"
    return (name, lsID, currentURL)
}

func matchesTarget(uti: String, appURL: URL?, bundleID: String) -> Bool {
    let cur = resolveCurrentHandler(for: uti)
    if let lsID = cur.bundleID, lsID.caseInsensitiveCompare(bundleID) == .orderedSame {
        return true
    }
    if let expected = appURL?.standardizedFileURL, let actual = cur.url?.standardizedFileURL, actual == expected {
        return true
    }
    return false
}

func setDefault(utis: [String], appURL: URL?, bundleID: String) {
    let ws = NSWorkspace.shared
    let appExists = appURL.map { FileManager.default.fileExists(atPath: $0.path) } ?? false

    // Pass 1: apply all handlers first
    for uti in utis {
        // CoreServices .all works reliably even when restoring after an old app bundle was deleted
        _ = LSSetDefaultRoleHandlerForContentType(uti as CFString, .all, bundleID as CFString)

        if appExists, let appURL = appURL, let utType = UTType(uti) {
            let sem = DispatchSemaphore(value: 0)
            ws.setDefaultApplication(at: appURL, toOpen: utType) { _ in
                sem.signal()
            }
            _ = sem.wait(timeout: .now() + 2.0)
        }
    }

    // Pass 2: wait briefly for macOS LaunchServices cache propagation (avoids false [CHECK] warnings)
    let deadline = Date().addingTimeInterval(4.0)
    while Date() < deadline {
        if utis.allSatisfy({ matchesTarget(uti: $0, appURL: appURL, bundleID: bundleID) }) {
            break
        }
        Thread.sleep(forTimeInterval: 0.35)
    }

    // Pass 3: print verified results
    for uti in utis {
        let cur = resolveCurrentHandler(for: uti)
        let ok = matchesTarget(uti: uti, appURL: appURL, bundleID: bundleID)
        let mark = ok ? "OK" : "CHECK"
        print("  [\(mark)] \(uti) -> \(cur.name)")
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
