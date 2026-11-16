#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build and verify the deterministic HACS release archive."""

import argparse
import json
import os
import pathlib
import re
import subprocess
import tempfile
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
INTEGRATION = pathlib.PurePosixPath("custom_components/njorun")
ARCHIVE_NAME = "njorun.zip"
VERSION = re.compile(
    r"^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
    r"(?:-beta\.(?:0|[1-9][0-9]*))?$"
)
ZIP_TIMESTAMP = (1980, 1, 1, 0, 0, 0)


class HacsError(SystemExit):
    """A release archive violates its public contract."""

    def __init__(self, message):
        super().__init__(f"error: {message}")


def tracked_integration_files(root=ROOT):
    """Return only tracked regular files below the one HACS integration."""
    output = subprocess.run(
        ["git", "ls-files", "-z", "--", str(INTEGRATION)],
        cwd=root,
        check=True,
        capture_output=True,
    ).stdout
    files = []
    prefix = f"{INTEGRATION}/"
    for raw in output.split(b"\0"):
        if not raw:
            continue
        relative = raw.decode()
        if not relative.startswith(prefix):
            raise HacsError(f"unexpected integration path: {relative}")
        path = pathlib.Path(root, relative)
        if path.is_symlink() or not path.is_file():
            raise HacsError(f"integration release input is not a regular file: {relative}")
        files.append((path, relative.removeprefix(prefix)))
    if not files:
        raise HacsError("the integration contains no tracked files")
    return sorted(files, key=lambda item: item[1])


def manifest_for_release(data, version):
    """Return the source manifest with the immutable release version injected."""
    try:
        manifest = json.loads(data)
    except json.JSONDecodeError as error:
        raise HacsError(f"manifest.json is invalid: {error}") from error
    manifest["version"] = version
    return (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode()


def archive_entry(name, data):
    """Create a platform-independent ZIP entry with fixed metadata."""
    info = zipfile.ZipInfo(name, ZIP_TIMESTAMP)
    info.compress_type = zipfile.ZIP_DEFLATED
    info.create_system = 3
    info.external_attr = 0o100644 << 16
    return info, data


def build_archive(version, output, root=ROOT):
    """Build njorun.zip atomically and verify it before returning."""
    if not VERSION.fullmatch(version):
        raise HacsError("version must be MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-beta.N")
    output = pathlib.Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        prefix=f".{output.name}.", suffix=".tmp", dir=output.parent, delete=False
    ) as handle:
        temporary = pathlib.Path(handle.name)
    try:
        with zipfile.ZipFile(temporary, "w", strict_timestamps=True) as archive:
            for path, name in tracked_integration_files(root):
                data = path.read_bytes()
                if name == "manifest.json":
                    data = manifest_for_release(data, version)
                info, data = archive_entry(name, data)
                archive.writestr(info, data, compresslevel=9)
        verify_archive(temporary, version, root)
        os.replace(temporary, output)
    finally:
        temporary.unlink(missing_ok=True)
    return output


def verify_archive(archive_path, version, root=ROOT):
    """Reject missing, extra, unsafe, generated or incorrectly versioned files."""
    expected = [name for _, name in tracked_integration_files(root)]
    try:
        with zipfile.ZipFile(archive_path) as archive:
            names = archive.namelist()
            if names != expected:
                raise HacsError("archive contents differ from tracked integration files")
            if archive.testzip() is not None:
                raise HacsError("archive contains a corrupt file")
            for info in archive.infolist():
                path = pathlib.PurePosixPath(info.filename)
                if path.is_absolute() or ".." in path.parts:
                    raise HacsError(f"unsafe archive path: {info.filename}")
                if "__pycache__" in path.parts or path.suffix in {".pyc", ".pyo"}:
                    raise HacsError(f"generated Python output in archive: {info.filename}")
            manifest = json.loads(archive.read("manifest.json"))
    except (OSError, zipfile.BadZipFile, KeyError, json.JSONDecodeError) as error:
        raise HacsError(f"invalid HACS archive: {error}") from error
    if manifest.get("domain") != "njorun":
        raise HacsError("archive manifest domain is not njorun")
    if manifest.get("version") != version:
        raise HacsError("archive manifest version does not match the release")
    return manifest


def parser():
    top = argparse.ArgumentParser(description=__doc__)
    sub = top.add_subparsers(dest="command", required=True)

    build = sub.add_parser("build", help="build and verify njorun.zip")
    build.add_argument("--version", required=True)
    build.add_argument("--out", type=pathlib.Path, required=True)

    verify = sub.add_parser("verify", help="verify an existing njorun.zip")
    verify.add_argument("--version", required=True)
    verify.add_argument("--archive", type=pathlib.Path, required=True)
    return top


def main(argv=None):
    args = parser().parse_args(argv)
    if args.command == "build":
        path = build_archive(args.version, args.out)
        print(f"wrote verified HACS archive to {path}")
    else:
        verify_archive(args.archive, args.version)
        print(f"ok: {args.archive} contains Njörun {args.version}")


if __name__ == "__main__":
    main()
