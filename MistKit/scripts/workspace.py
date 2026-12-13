"""Workspace inventory and native test policy shared by CI and packaging."""
from __future__ import annotations

import json
import plistlib
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = "MistRipple/MacTool"
LOCAL_SIGNER = "MistRipple Code Signing"


@dataclass(frozen=True)
class Product:
    name: str
    version: str
    plist: dict

    @property
    def slug(self):
        return self.name.lower()

    @property
    def path(self):
        return ROOT / self.name

    @property
    def public_repo(self):
        return f"MistRipple/{self.slug}-releases"

    @property
    def public_tag(self):
        return f"v{self.version}"

    @property
    def source_tag(self):
        return f"{self.slug}-{self.public_tag}"


def inventory():
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"], cwd=ROOT))
    if Path(meta["workspace_root"]) != ROOT:
        raise SystemExit("Unexpected workspace")
    apps = {}
    ids, keys = set(), set()
    for package in meta["packages"]:
        path = Path(package["manifest_path"]).parent
        if path == ROOT / "MistKit":
            continue
        name = path.name
        slug = package["name"]
        if (path.parent != ROOT or not re.fullmatch(r"[A-Z][a-zA-Z0-9]*", name)
                or name.lower() != slug or path.is_symlink()):
            raise SystemExit(f"Invalid application member: {path}")
        binaries = {t["name"] for t in package["targets"] if "bin" in t["kind"]}
        if not {slug, slug + "-sign"} <= binaries:
            raise SystemExit(f"Missing application or signer target: {name}")
        plist = plistlib.loads((path / "assets/Info.plist").read_bytes())
        key = (path / "assets/update-public-key.hex").read_text().strip().lower()
        bundle = plist["CFBundleIdentifier"]
        if (plist["CFBundleShortVersionString"] != package["version"]
                or plist["LSMinimumSystemVersion"] != "13.0"
                or not re.fullmatch(r"[0-9a-f]{64}", key)
                or not bundle or bundle in ids or key in keys):
            raise SystemExit(f"Invalid version, platform or duplicate product identity: {name}")
        ids.add(bundle)
        keys.add(key)
        apps[name] = Product(name, package["version"], plist)
    if not apps:
        raise SystemExit("No application members")
    return apps, Path(meta["target_directory"])


def test_package(package):
    flags = ["--locked", "-p", package]
    if package == "mistkit":
        flags.append("--all-features")
    subprocess.run(["cargo", "clippy", *flags, "--all-targets", "--", "-D", "warnings"],
                   cwd=ROOT, check=True)
    subprocess.run(["cargo", "test", *flags], cwd=ROOT, check=True)


def check_signing(name, action, identity, notarize):
    if notarize and (action != "package" or name != "MistHub"):
        raise SystemExit("MIST_NOTARY_PROFILE is only allowed when packaging MistHub")
    if identity == "-" and action == "bundle":
        return
    if name == "MistHub":
        if not identity.startswith("Developer ID Application: "):
            raise SystemExit("MistHub requires Developer ID Application")
    elif identity != LOCAL_SIGNER:
        raise SystemExit(f"{name} requires {LOCAL_SIGNER}")


def check_origin(fetch, push):
    accepted = {f"{prefix}{SOURCE}{suffix}" for prefix in
                ("https://github.com/", "git@github.com:", "ssh://git@github.com/")
                for suffix in ("", ".git")}
    if fetch not in accepted or push not in accepted:
        raise SystemExit(f"Both origin URLs must identify {SOURCE}")
