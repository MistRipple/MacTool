#!/usr/bin/env python3
"""Build once. Publish only an independently verified, immutable release directory."""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import plistlib
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from string import Template

from workspace import (LOCAL_SIGNER, ROOT, SOURCE, check_origin, check_signing,
                       inventory, test_package)


def run(*args, capture=False):
    proc = subprocess.run(args, check=True, stdout=subprocess.PIPE if capture else None)
    return proc.stdout if capture else None


def output(*args):
    return run(*args, capture=True).decode().strip()


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def hash_item(h, base, part, root):
    item = base / part
    files = sorted(item.rglob("*")) if item.is_dir() else [item]
    for source in files:
        if (source.is_file() and source.name != ".DS_Store"
                and "__pycache__" not in source.parts):
            h.update(str(source.relative_to(root)).encode() + b"\0")
            h.update(bytes.fromhex(digest(source)))


def source_digest():
    """Bind local release products to the exact inputs used for the build."""
    h = hashlib.sha256()
    for part in ("Cargo.toml", "Cargo.lock", ".cargo"):
        hash_item(h, workspace_root, part, workspace_root)
    for part in ("Cargo.toml", "build.rs", "src", "scripts/distribute.py", "scripts/workspace.py"):
        hash_item(h, kit_dir, part, workspace_root)
    for part in ("Cargo.toml", "build.rs", "src", "assets", "extension",
                 "scripts/bundle_app.sh", "scripts/package_release.sh", f"scripts/{product}.rb.in"):
        hash_item(h, Path.cwd(), part, workspace_root)
    return h.hexdigest() + "\n"


def info(path):
    return plistlib.loads(path.read_bytes())


def bundle_info(path):
    return info(path / "Contents/Info.plist")


def notarize(path):
    profile = os.environ["MIST_NOTARY_PROFILE"]
    run("xcrun", "notarytool", "submit", path, "--keychain-profile", profile, "--wait")


def sign(path, identifier=None, entitlements=None):
    flags = ["--force", "--sign", identity]
    if identity.startswith("Developer ID Application:"):
        flags += ["--options", "runtime"]
    flags += ["--timestamp" if official else "--timestamp=none"]
    if identifier:
        flags += ["--identifier", identifier]
    if entitlements:
        flags += ["--entitlements", entitlements]
    run("/usr/bin/codesign", *flags, path)


def check_signer(path):
    details = subprocess.check_output(
        ["/usr/bin/codesign", "-dv", "--verbose=4", path], stderr=subprocess.STDOUT, text=True)
    leaf = next((s[10:] for s in details.splitlines() if s.startswith("Authority=")), "")
    check_signing(name, "verify", leaf, False)


def check_bundle(app):
    run("/usr/bin/codesign", "--verify", "--all-architectures", "--deep", "--strict", app)
    bundles = [app, *sorted((app / "Contents/PlugIns").glob("*.appex"))]
    require(len(bundles) == 1 + extension, "Unexpected extension count")
    for index, bundle in enumerate(bundles):
        meta = bundle_info(bundle)
        expected = info(Path("assets/Extension-Info.plist")) if index else plist
        for k in ("CFBundleIdentifier", "CFBundleShortVersionString", "CFBundleVersion",
                  "CFBundleExecutable", "LSMinimumSystemVersion"):
            require(meta[k] == expected[k], f"{k} mismatch in {bundle}")
        for k in ("CFBundleShortVersionString", "CFBundleVersion", "LSMinimumSystemVersion"):
            require(meta[k] == plist[k], f"Inconsistent {k} in {bundle}")
        signature = subprocess.check_output(
            ["/usr/bin/codesign", "-d", "-r-", bundle], stderr=subprocess.STDOUT, text=True)
        if args.action != "bundle":
            check_signer(bundle)
            expected_id = meta["CFBundleIdentifier"]
            require(f'identifier "{expected_id}"' in signature and
                    ("certificate" in signature or "anchor apple" in signature),
                    f"Missing stable designated requirement in {bundle}")
        binary = bundle / "Contents/MacOS" / meta["CFBundleExecutable"]
        require(set(output("lipo", "-archs", binary).split()) == set(targets), f"Bad slices in {binary}")
        for arch in targets:
            for line in output("otool", "-arch", arch, "-L", binary).splitlines()[1:]:
                library = line.strip().split(" (", 1)[0]
                require(library.startswith(("/System/Library/", "/usr/lib/")),
                        f"Non-system dependency in {binary} {arch}: {library}")
            report = output("xcrun", "vtool", "-arch", arch, "-show-build", binary)
            require(re.search(r"minos\s+13\.0(?:\.0)?\s", report), f"Bad deployment target {binary} {arch}")
        print(f"Verified {binary.name} arm64 + x86_64 macOS 13.0", flush=True)


def build_bundle(dest, work):
    parts = []
    ext_parts = []
    for arch, triple in targets.items():
        run("cargo", "build", "--locked", "--release", "-p", product, "--target", triple,
            "--bin", product, *(["--lib"] if extension else []))
        release = target / triple / "release"
        parts.append(release / product)
        if extension:
            ext_parts.append(work / f"{name}FinderSync-{arch}")
            run("clang", "-arch", arch, "-O2", "-fobjc-arc", "-fapplication-extension",
                "-mmacosx-version-min=13.0", "-Iextension", f"extension/{name}FinderSync.m",
                release / f"lib{product}.a", "-framework", "Foundation", "-framework", "AppKit",
                "-framework", "FinderSync", "-Wl,-dead_strip",
                *(["-lc++"] if product == "zipo" else ["-framework", "UniformTypeIdentifiers"]),
                "-o", ext_parts[-1])
            run("strip", "-x", ext_parts[-1])
    app = dest / app_name
    (app / "Contents/Resources").mkdir(parents=True)
    shutil.copyfile("assets/AppIcon.icns", app / "Contents/Resources/AppIcon.icns")
    components = [(app, parts, "assets/Info.plist", None)]
    if extension:
        components.insert(0, (app / f"Contents/PlugIns/{name}FinderSync.appex", ext_parts,
                              "assets/Extension-Info.plist", "assets/Extension.entitlements"))
    for bundle, objects, source, rights in components:
        binary_dir = bundle / "Contents/MacOS"
        binary_dir.mkdir(parents=True)
        shutil.copyfile(source, bundle / "Contents/Info.plist")
        meta = bundle_info(bundle)
        binary = binary_dir / meta["CFBundleExecutable"]
        run("lipo", "-create", *objects, "-output", binary)
        binary.chmod(0o755)
        sign(binary, meta["CFBundleIdentifier"], rights)
        sign(bundle, meta["CFBundleIdentifier"], rights)
    check_bundle(app)
    return app


def signer(*args):
    run("cargo", "run", "--locked", "--quiet", "-p", product, "--bin", product + "-sign", "--", *args)


def cask(archive):
    return Template(Path(f"scripts/{product}.rb.in").read_text()).substitute(
        VERSION=version, DIST_REPO=repo, ZIP_SHA=digest(archive))


def checksums(dest):
    return "".join(f"{digest(dest / n)}  {n}\n" for n in (zip_name, dmg_name, "latest.json"))


def pack(dest, work):
    (dest / "SOURCE.sha256").write_text(source_digest())
    run("cargo", "fmt", "-p", "mistkit", "-p", product, "--check")
    test_package("mistkit")
    test_package(product)
    key = Path(os.environ.get(product.upper() + "_UPDATE_KEY",
                              Path.home() / ".config" / product / "update_signing.key"))
    signer("check-key", "--key", key)
    app = build_bundle(dest, work)
    archive, dmg = dest / zip_name, dest / dmg_name
    if official:
        submission = work / "submission.zip"
        run("ditto", "-c", "-k", "--keepParent", app, submission)
        notarize(submission)
        run("xcrun", "stapler", "staple", app)
    run("ditto", "-c", "-k", "--keepParent", app, archive)
    image = work / "volume"
    image.mkdir()
    run("ditto", app, image / app_name)
    (image / "Applications").symlink_to("/Applications")
    run("hdiutil", "create", "-quiet", "-volname", name, "-srcfolder", image, "-format", "UDZO", dmg)
    sign(dmg)
    if official:
        notarize(dmg)
        run("xcrun", "stapler", "staple", dmg)
    signer("sign", "--key", key, "--version", version, "--build", str(plist["CFBundleVersion"]),
           "--arch", "universal", "--min-macos", "13.0", "--url", url, "--zip", archive,
           "--notes", os.environ.get("RELEASE_NOTES", ""), "--out", dest / "latest.json")
    (dest / "SHA256SUMS.txt").write_text(checksums(dest))
    (dest / rb).write_text(cask(archive))
    verify(dest)


def verify(dest):
    require((dest / "SOURCE.sha256").read_text() == source_digest(),
            "Release inputs changed since packaging")
    app, archive, dmg = dest / app_name, dest / zip_name, dest / dmg_name
    require((dest / "SHA256SUMS.txt").read_text() == checksums(dest), "Asset digest mismatch")
    require((dest / rb).read_text() == cask(archive), "Cask mismatch")
    run("/usr/bin/ruby", "-c", dest / rb)
    doc = json.loads((dest / "latest.json").read_bytes())
    require(doc["arch"] == "universal" and doc["min_macos"] == plist["LSMinimumSystemVersion"]
            and doc["url"] == url and doc["version"] == version and
            str(doc["build"]) == str(plist["CFBundleVersion"]), "Unexpected release")
    signer("verify", dest / "latest.json", archive)
    check_bundle(app)
    run("/usr/bin/codesign", "--verify", "--strict", dmg)
    check_signer(dmg)
    run("hdiutil", "verify", "-quiet", dmg)
    with tempfile.TemporaryDirectory() as temp:
        mount, unpacked = Path(temp) / "mount", Path(temp) / "zip"
        run("ditto", "-x", "-k", archive, unpacked)
        run("diff", "-qr", app, unpacked / app_name)
        run("hdiutil", "attach", "-quiet", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
        try:
            check_bundle(mount / app_name)
            run("diff", "-qr", app, mount / app_name)
        finally:
            run("hdiutil", "detach", "-quiet", mount)


def publish(dest):
    verify(dest)
    if name == "MistHub":
        for item in (app_name, dmg_name):
            run("xcrun", "stapler", "validate", dest / item)
    dirty_paths = [str(Path.cwd()), str(kit_dir), str(workspace_root / "Cargo.toml"),
                   str(workspace_root / "Cargo.lock")]
    if (workspace_root / ".cargo").exists():
        dirty_paths.append(str(workspace_root / ".cargo"))
    require(not output("git", "status", "--porcelain", "--", *dirty_paths),
            "Commit source before publication")
    files = [zip_name, dmg_name, "SHA256SUMS.txt", "latest.json"]
    check_origin(output("git", "remote", "get-url", "--all", "origin"),
                 output("git", "remote", "get-url", "--push", "--all", "origin"))
    origin = SOURCE
    require(output("gh", "api", f"repos/{origin}", "--jq",
                   '.private and (.archived | not)') == "true", "Expected active private MacTool")
    source_tag = app.source_tag
    endpoint = f"repos/MistRipple/homebrew-tap/contents/Casks/{rb}"
    previous = output("gh", "api", endpoint, "--jq", ".sha")
    head = output("git", "rev-parse", "HEAD")
    require(output("git", "ls-remote", "--refs", "origin", "refs/heads/main")
            == head + "\trefs/heads/main", "Push the verified commit to origin/main first")
    require(not output("git", "ls-remote", "--tags", "origin", "refs/tags/" + source_tag),
            "Remote release tag exists")
    notes = json.loads((dest / "latest.json").read_bytes())["notes"]
    for remote, rtag in ((repo, tag), (origin, source_tag)):
        require(rtag not in output("gh", "api", "--paginate", f"repos/{remote}/releases",
                                   "--jq", ".[].tag_name").splitlines(), f"{remote} release exists")
    run("git", "push", "origin", head + ":refs/tags/" + source_tag)
    for remote, rtag in ((origin, source_tag), (repo, tag)):
        run("gh", "release", "create", rtag, *(dest / n for n in files), "--repo", remote,
            "--title", f"{name} {tag}", "--notes", notes)
        with tempfile.TemporaryDirectory() as tmp:
            run("gh", "release", "download", rtag, "--repo", remote, "--dir", tmp)
            for asset in files:
                require(digest(Path(tmp) / asset) == digest(dest / asset), "Upload mismatch")
    run("gh", "api", "--method", "PUT", endpoint, "-f", "sha=" + previous, "-f",
        f"message={name} {tag}", "-f", "content=" + base64.b64encode((dest / rb).read_bytes()).decode())


parser = argparse.ArgumentParser()
parser.add_argument("action", choices=["bundle", "package", "verify", "release"])
apps, target = inventory()
parser.add_argument("name", choices=sorted(apps))
parser.add_argument("version", nargs="?")
args = parser.parse_args()
app = apps[args.name]
name, product, plist, version = app.name, app.slug, app.plist, app.version
workspace_root, kit_dir = ROOT, ROOT / "MistKit"
os.chdir(app.path)
require(args.version == version or (args.version is None and args.action in ("bundle", "verify")),
        f"Expected version {version}")
os.environ["MACOSX_DEPLOYMENT_TARGET"] = "13.0"
targets = {"arm64": "aarch64-apple-darwin", "x86_64": "x86_64-apple-darwin"}
extension = Path("assets/Extension-Info.plist").exists()
tag, repo, rb = app.public_tag, app.public_repo, product + ".rb"
app_name = name + ".app"
zip_name, dmg_name = [f"{name}-{tag}-universal.{ext}" for ext in ("zip", "dmg")]
url = f"https://github.com/{repo}/releases/download/{tag}/{zip_name}"
dest = Path(os.environ.get("MIST_DIST_DIR", "dist")).resolve() / tag
official = bool(os.environ.get("MIST_NOTARY_PROFILE"))
if args.action in ("bundle", "package"):
    identity = os.environ.get("CODESIGN_IDENTITY") or ("-" if args.action == "bundle" else None)
    if not identity:
        if name == "MistHub":
            ids = output("security", "find-identity", "-v", "-p", "codesigning")
            candidates = re.findall(r'"(Developer ID Application:[^"]+)"', ids)
            require(len(candidates) == 1, "Specify a Developer ID using CODESIGN_IDENTITY")
            identity = candidates[0]
        else:
            identity = LOCAL_SIGNER
    check_signing(name, args.action, identity, official)
    if args.action == "bundle":
        dest = dest.parent / "build" / tag
    dest.parent.mkdir(parents=True, exist_ok=True)
    require(not os.path.lexists(dest), f"Output already exists: {dest}")
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        folder = Path(tmp) / "result"
        folder.mkdir()
        (pack if args.action == "package" else build_bundle)(folder, Path(tmp))
        folder.rename(dest)
    print(dest)
elif args.action == "verify":
    verify(dest)
else:
    publish(dest)
