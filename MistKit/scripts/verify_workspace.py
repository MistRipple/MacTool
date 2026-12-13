#!/usr/bin/env python3
"""Run native tests and disposable Universal 2 builds, locally or on GitHub."""
import argparse
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from workspace import ROOT, inventory, test_package


def main():
    apps, _ = inventory()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", choices=["all", *sorted(apps)], nargs="?", default="all")
    selected = parser.parse_args().app
    os.chdir(ROOT)
    os.environ["MACOSX_DEPLOYMENT_TARGET"] = "13.0"
    os.environ["CODESIGN_IDENTITY"] = "-"
    os.environ.pop("MIST_NOTARY_PROFILE", None)
    subprocess.run(["cargo", "fmt", "--all", "--check"], check=True)
    subprocess.run([sys.executable, "MistKit/scripts/test_workspace.py"], check=True)
    test_package("mistkit")
    for app in apps.values() if selected == "all" else [apps[selected]]:
        print(f"Testing {app.name} {app.version}", flush=True)
        test_package(app.slug)
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run([app.path / "scripts/bundle_app.sh"], check=True,
                           env=dict(os.environ, MIST_DIST_DIR=str(Path(tmp).resolve())))
        print(f"PASS {app.name} {app.version}", flush=True)


if __name__ == "__main__":
    main()
