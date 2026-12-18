#!/usr/bin/env python3
"""Reuse exact bytes of an equivalent runtime from a digest-verified release APK.

Always run after runtime.sh has freshly installed the current Alpine packages.
Reuse is conditional on ordered archive members, content and metadata matching.
The only content we normalize is the wall-clock timestamp in apk's build log,
which does not change installed packages. Other file changes force fresh bytes.
"""
import argparse
import gzip
import hashlib
import io
import os
from pathlib import Path
import re
import shutil
import tarfile
import tempfile
import zipfile

from canonical_rootfs import (
    MAX_APK_LOG_SIZE,
    TRANSIENT_PAX_HEADERS,
    is_apk_log,
    normalize_apk_log,
)

ABIS = ("arm64-v8a", "x86_64")
MAX_ROOTFS_SIZE = 250_000_000


def digest_stream(stream):
    sha = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        sha.update(chunk)
    return sha.hexdigest()


def verify_apk(apk, expected_sha256):
    if not re.fullmatch(r"[0-9a-fA-F]{64}", expected_sha256):
        raise ValueError("Invalid APK SHA-256")
    with apk.open("rb") as source:
        actual = digest_stream(source)
    if actual != expected_sha256.lower():
        raise ValueError("APK digest mismatch; refusing runtime reuse")


def signature(path):
    # Preserve order as well as the full metadata: duplicate names and ordered
    # hard links can affect extraction semantics. Reject duplicates entirely.
    result = {}
    with tarfile.open(path, mode="r:gz") as archive:
        for entry in archive:
            if entry.name in result:
                raise ValueError("Duplicate runtime archive member")
            metadata = (
                entry.type, entry.mode, entry.uid, entry.gid, entry.uname, entry.gname,
                entry.size, entry.linkname, entry.devmajor, entry.devminor,
                sorted((key, val) for key, val in entry.pax_headers.items()
                       if key not in TRANSIENT_PAX_HEADERS),
                entry.sparse,
            )
            content = None
            if entry.isfile():
                with archive.extractfile(entry) as source:
                    if is_apk_log(entry) and entry.size <= MAX_APK_LOG_SIZE:
                        content = hashlib.sha256(normalize_apk_log(source.read())).hexdigest()
                    else:
                        content = digest_stream(source)
            result[entry.name] = (metadata, content)
    if not result:
        raise ValueError("Empty runtime archive")
    return result


def compare(fresh, previous):
    a = signature(fresh)
    b = signature(previous)
    differences = sorted(name for name in a.keys() | b.keys() if a.get(name) != b.get(name))
    same_order = list(a) == list(b)
    return same_order and not differences, differences, same_order


def reuse(assets, apk, abi):
    """The caller must verify apk's full-file digest before invoking this."""
    filename = f"runtime-{abi}.rootfs"
    fresh = assets / filename
    if not fresh.is_file():
        raise ValueError(f"Fresh runtime missing: {filename}")
    with zipfile.ZipFile(apk) as previous_apk:
        entries = [info for info in previous_apk.infolist()
                   if info.filename == f"assets/{filename}"]
        if len(entries) != 1 or not 0 < entries[0].file_size <= MAX_ROOTFS_SIZE:
            print(f"{filename}: compatible prior archive unavailable; keeping freshly built runtime")
            return False
        with tempfile.TemporaryDirectory(prefix="runtime-reuse-", dir=assets) as work:
            previous = Path(work) / filename
            with previous_apk.open(entries[0]) as source, previous.open("wb") as out:
                shutil.copyfileobj(source, out)
            with fresh.open("rb") as source:
                fresh_sha = digest_stream(source)
            with previous.open("rb") as source:
                previous_sha = digest_stream(source)
            print(f"{filename}: fresh {fresh.stat().st_size:,} bytes sha256={fresh_sha}; "
                  f"previous {previous.stat().st_size:,} bytes sha256={previous_sha}")
            if fresh_sha == previous_sha:
                print(f"{filename}: already byte-identical")
                return True
            same, differences, same_order = compare(fresh, previous)
            if not same:
                print(f"{filename}: runtime changed ({len(differences)} members differ; "
                      f"same order={same_order}); keeping freshly built runtime")
                if differences:
                    print("Differing members:", ", ".join(repr(name) for name in differences[:20]))
                return False
            # Preserve the old compressed bytes exactly; the unchanged-entry
            # updater can then copy this payload from the user's old APK.
            os.replace(previous, fresh)
            print(f"{filename}: equivalent runtime; reused verified exact bytes "
                  "(all content equal except apk log command timestamps)")
            return True


def self_test():
    from canonical_rootfs import normalize

    def tar_sample(log_date, php=b"PHP security patch A", mode=0o755, version=b"8.4"):
        entries = [
            ("usr/bin/php", php, mode),
            ("var/log/apk.log",
             b"\nRunning `apk add php84` at " + log_date + b"\nInstalling php84 (" + version + b")\n",
             0o644),
        ]
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode="w") as archive:
            for name, content, entry_mode in entries:
                member = tarfile.TarInfo(name)
                member.mode = entry_mode
                member.size = len(content)
                archive.addfile(member, io.BytesIO(content))
        return data.getvalue()

    old_tar = tar_sample(b"2026-12-17 10:00:00")
    new_tar = tar_sample(b"2026-12-18 13:00:00")
    # Simulate an archive from the existing release, prior to log normalization.
    original = gzip.compress(old_tar, mtime=0)
    with tempfile.TemporaryDirectory() as root:
        root = Path(root)
        old_apk = root / "old.apk"
        with zipfile.ZipFile(old_apk, "w") as apk:
            apk.writestr("assets/runtime-arm64-v8a.rootfs", original)
        verify_apk(old_apk, hashlib.sha256(old_apk.read_bytes()).hexdigest())
        try:
            verify_apk(old_apk, "0" * 64)
        except ValueError:
            pass
        else:
            raise AssertionError("invalid digest accepted")

        fresh = root / "runtime-arm64-v8a.rootfs"
        with fresh.open("wb") as target:
            normalize(io.BytesIO(new_tar), target)
        assert fresh.read_bytes() != original
        assert reuse(root, old_apk, "arm64-v8a")
        assert fresh.read_bytes() == original

        for changed in [
            tar_sample(b"2026-12-18 13:00:00", php=b"PHP security patch B"),
            tar_sample(b"2026-12-18 13:00:00", mode=0o644),
            tar_sample(b"2026-12-18 13:00:00", version=b"8.5"),
        ]:
            with fresh.open("wb") as target:
                normalize(io.BytesIO(changed), target)
            fresh_bytes = fresh.read_bytes()
            assert not reuse(root, old_apk, "arm64-v8a")
            assert fresh.read_bytes() == fresh_bytes

        one, two = io.BytesIO(), io.BytesIO()
        normalize(io.BytesIO(old_tar), one)
        normalize(io.BytesIO(new_tar), two)
        assert one.getvalue() == two.getvalue()
    print("Runtime reuse tests passed (same-content, changed PHP, mode, package version, invalid digest)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--assets", type=Path)
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--sha256")
    parser.add_argument("--abi", choices=ABIS)
    args = parser.parse_args()
    if args.self_test:
        self_test()
    else:
        if not all((args.assets, args.apk, args.sha256, args.abi)):
            parser.error("--assets, --apk, --sha256 and --abi are required")
        verify_apk(args.apk, args.sha256)
        reuse(args.assets, args.apk, args.abi)
