#!/usr/bin/env python3
"""Fail closed if a public Android APK contains private starter data."""
import argparse
import pathlib
import zipfile

VOICE_SUFFIXES = {".nofs", ".dnni", ".sfpk", ".svpk", ".svp", ".rvp"}

def audit(path):
    with zipfile.ZipFile(path) as apk:
        bad = []
        for entry in apk.infolist():
            name = entry.filename.replace("\\", "/").lower()
            parts = pathlib.PurePosixPath(name).parts
            if (parts and parts[0] == "assets") or pathlib.PurePosixPath(name).suffix in VOICE_SUFFIXES:
                bad.append(entry.filename)
        if bad:
            raise ValueError("Public APK contains forbidden bundled assets or voicebank/project entries")
        if "AndroidManifest.xml" not in apk.namelist() or "lib/arm64-v8a/librynthv.so" not in apk.namelist():
            raise ValueError("APK missing expected manifest or ARM64 native library")
    return True

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=pathlib.Path)
    args = parser.parse_args()
    try:
        audit(args.apk)
    except (OSError, zipfile.BadZipFile, ValueError) as exc:
        parser.exit(1, f"{exc}\n")
    print("Public APK asset audit passed")

if __name__ == "__main__":
    main()
