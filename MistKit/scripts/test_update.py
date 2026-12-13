"""Exercise the actual update worker using a disposable, windowless macOS app."""
import os
import plistlib
import shutil
import subprocess
import tempfile
import time
import uuid
from pathlib import Path


def run(*args):
    subprocess.run(args, check=True, timeout=90)


def make_app(root, bundle_id, binary, version, scenario=None):
    app = root / "Fixture.app"
    exe = app / "Contents/MacOS/fixture"
    exe.parent.mkdir(parents=True)
    shutil.copy2(binary, exe)
    data = dict(CFBundleExecutable="fixture", CFBundleIdentifier=bundle_id, CFBundleName="Fixture",
                CFBundleShortVersionString=f"{version}.0.0", CFBundleVersion=str(version),
                CFBundlePackageType="APPL", LSMinimumSystemVersion="13.0", LSUIElement=True)
    if scenario == "wrong-build":
        data["CFBundleVersion"] = "3"
    if scenario == "wrong-minimum":
        data["LSMinimumSystemVersion"] = "14.0"
    if scenario == "thin-main":
        run("lipo", binary, "-thin", "arm64", "-output", exe)
    if scenario == "thin-extension":
        ext = app / "Contents/PlugIns/Probe.appex"
        ext_exe = ext / "Contents/MacOS/probe"
        ext_exe.parent.mkdir(parents=True)
        run("lipo", binary, "-thin", "arm64", "-output", ext_exe)
        ext_plist = dict(data, CFBundleExecutable="probe", CFBundleName="Probe",
                         CFBundleIdentifier=bundle_id + ".probe", CFBundlePackageType="XPC!")
        (ext / "Contents/Info.plist").write_bytes(plistlib.dumps(ext_plist))
        run("codesign", "--force", "--sign", "-", ext)
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(data))
    run("codesign", "--force", "--sign", "-", "--identifier", bundle_id, app)
    return exe


def exercise(binary, scenario):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        ident = "dev.mistripple.fixture." + uuid.uuid4().hex
        exe = make_app(root, ident, binary, 1)
        make_app(root / "incoming", ident, binary, 2, scenario)
        run("codesign", "--verify", "--strict", "--deep", "--all-architectures",
            root / "incoming/Fixture.app")
        run("ditto", "-c", "-k", "--keepParent", root / "incoming/Fixture.app", root / "update.zip")
        if scenario == "rollback":
            (root / "abort").touch()
        mode = scenario if scenario in ("cancel", "veto") else "install"
        if scenario.startswith(("wrong-", "thin-")):
            mode = "reject"
        run(exe, mode)
        deadline = time.monotonic() + 25
        while any(root.glob(".mist-*")) and time.monotonic() < deadline:
            time.sleep(0.1)
        if any(root.glob(".mist-*")):
            raise RuntimeError(f"{scenario} left an unfinished transaction")
        info = plistlib.loads((root / "Fixture.app/Contents/Info.plist").read_bytes())
        observed = int(info["CFBundleVersion"])
        expect = 2 if scenario == "install" else 1
        if observed != expect:
            raise RuntimeError(f"{scenario} left version {observed}, expected {expect}")
        if (root / "launch-2").exists() != (mode == "install"):
            raise RuntimeError(f"Unexpected launch behavior for {scenario}")
        run("codesign", "--verify", "--strict", "--all-architectures", root / "Fixture.app")
        if scenario == "install":
            time.sleep(4)
        print(f"PASS {scenario}, build {observed}", flush=True)


if __name__ == "__main__":
    os.chdir(Path(__file__).resolve().parents[1])
    import json
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--no-deps", "--locked"], text=True))
    target = Path(os.environ.get("CARGO_TARGET_DIR", meta["target_directory"])).resolve()
    os.environ["MACOSX_DEPLOYMENT_TARGET"] = "13.0"
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp) / "fixture"
        parts = []
        for cpu in ("aarch64", "x86_64"):
            triple = cpu + "-apple-darwin"
            run("cargo", "build", "--locked", "-p", "mistkit", "--features", "widgets",
                "--example", "update_fixture", "--target", triple)
            parts.append(target / triple / "debug/examples/update_fixture")
        run("lipo", "-create", *parts, "-output", binary)
        for scenario in ("wrong-build", "wrong-minimum", "thin-main", "thin-extension",
                         "cancel", "veto", "rollback", "install"):
            exercise(binary, scenario)
