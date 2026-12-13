#!/usr/bin/env python3
"""Validate the complete local release set. Never publish, install or modify a checkout."""
import json
import os
import plistlib
import subprocess
import sys
from pathlib import Path


WORKSPACE = Path(__file__).resolve().parents[2]
APPS = ("MistHub", "Zipo", "Capo", "Reko", "Meno", "Pano", "Velo", "Tido")


def check(condition, detail):
    if not condition:
        raise SystemExit(detail)


def load(path):
    return json.loads(path.read_bytes())


def verify(name, index):
    repo = WORKSPACE / name
    product = name.lower()
    info = plistlib.loads((repo / "assets/Info.plist").read_bytes())
    version = info["CFBundleShortVersionString"]
    package = repo / "dist" / ("v" + version)
    subprocess.run(["./scripts/verify_local.sh"], cwd=repo, check=True)
    subprocess.run(["shasum", "-a", "256", "-c", "SHA256SUMS.txt"], cwd=package, check=True)
    doc = load(package / "latest.json")
    cask = (package / (product + ".rb")).read_text()
    check('sha256 "' + doc["sha256"] + '"' in cask and
          'url "' + doc["url"] + '"' in cask.replace("#{version}", version) and
          "depends_on arch:" not in cask and "depends_on macos: :ventura" in cask,
          f"Cask asset or platform mismatch for {name}")
    if name != "MistHub":
        entry = index[product]
        source = load(WORKSPACE / "misthub-registry/apps" / (product + ".json"))
        channel = entry["install"]
        public = (repo / "assets/update-public-key.hex").read_text().strip()
        origin = f"https://github.com/MistRipple/{product}-releases/releases/"
        for key in ("id", "name", "bundleId", "appBundleName", "arch", "minMacOS",
                    "caskName", "fallbackVersion", "fallbackSizeLabel", "install"):
            check(entry[key] == source[key], f"Regenerate registry for {name} ({key})")
        check(entry["bundleId"] == info["CFBundleIdentifier"] and
              entry["appBundleName"] == name + ".app" and entry["caskName"] == product and
              entry["arch"] == doc["arch"] == "universal" and
              entry["minMacOS"] == doc["min_macos"] == "13.0" and
              entry["fallbackVersion"] == doc["version"] == version,
              f"Release identity mismatch for {name}")
        check(channel["mode"] == "ed25519-manifest" and
              channel["manifestUrl"] == origin + "latest/download/latest.json" and
              channel["signingPrefix"] == product + "-update-v1" and
              channel["ed25519PublicKey"] == public and
              channel["allowedDownloadPrefixes"] == [origin + "download/"] and
              doc["url"].startswith(origin + "download/"),
              f"Release channel mismatch for {name}")
    print(f"PASS {name} {version} ({doc['build']})", flush=True)


def main():
    os.environ.pop("MIST_DIST_DIR", None)
    os.environ["CARGO_NET_OFFLINE"] = "true"
    registry = WORKSPACE / "misthub-registry"
    subprocess.run([sys.executable, "scripts/build_registry.py", "--check"],
                   cwd=registry, check=True)
    index = {app["id"]: app for app in load(registry / "registry.json")["apps"]}
    for name in APPS:
        verify(name, index)


if __name__ == "__main__":
    main()
