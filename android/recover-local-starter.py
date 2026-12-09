#!/usr/bin/env python3
"""Recover known private starter files from a user-owned local APK only."""
import argparse
import os
from pathlib import Path
import shutil
import tempfile
import zipfile

REQUIRED = ("voice.nofs", "license.txt", "package-config")
OPTIONAL = ("profile.png", "background.png", "example.svp")

def recover(apk: Path, output: Path) -> None:
    if os.environ.get("GITHUB_ACTIONS", "").lower() == "true" or os.environ.get("CI", "").lower() == "true":
        raise ValueError("Private starter recovery is not allowed in CI")
    if output.exists() or output.is_symlink():
        raise ValueError("Output directory must not exist")
    output.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(apk) as archive:
        entries = archive.infolist()
        selected = {}
        for name in REQUIRED + OPTIONAL:
            path = "assets/starter/" + name
            matches = [entry for entry in entries if entry.filename == path]
            if not matches and name in OPTIONAL:
                continue
            if len(matches) != 1 or matches[0].is_dir() or matches[0].file_size <= 0:
                raise ValueError("Missing, empty or duplicate entry: " + path)
            selected[name] = matches[0]
        stage = Path(tempfile.mkdtemp(prefix=".starter-", dir=output.parent))
        try:
            starter = stage / "starter"
            starter.mkdir()
            for name, entry in selected.items():
                with archive.open(entry) as src, (starter / name).open("xb") as dst:
                    shutil.copyfileobj(src, dst)
            stage.rename(output)
        finally:
            if stage.exists():
                shutil.rmtree(stage)

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        recover(args.apk, args.output)
    except (OSError, ValueError, zipfile.BadZipFile) as error:
        parser.exit(1, str(error) + "\n")
