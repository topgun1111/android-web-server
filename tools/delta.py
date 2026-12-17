"""Build an APK delta from identical compressed ZIP payloads in recent releases."""
import argparse
import gzip
import hashlib
import io
import json
import struct
import os
from pathlib import Path
from zipfile import ZipFile


def payloads(data):
    with ZipFile(io.BytesIO(data)) as archive:
        for info in archive.infolist():
            names, extras = struct.unpack_from("<HH", data, info.header_offset + 26)
            start = info.header_offset + 30 + names + extras
            end = start + info.compress_size
            if end > start:
                yield info.filename, start, end


def patch(old, new):
    previous = {name: (start, end) for name, start, end in payloads(old)}
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", mtime=0) as out:
        out.write(struct.pack(">IQ", 0x41575331, len(new)))
        cursor = 0
        for name, start, end in sorted(payloads(new), key=lambda item: item[1]):
            if name not in previous:
                continue
            p, q = previous[name]
            if new[start:end] != old[p:q]:
                continue
            if start > cursor:
                out.write(struct.pack(">BI", 0, start - cursor))
                out.write(new[cursor:start])
            out.write(struct.pack(">BIQ", 1, end-start, p))
            cursor = end
        if cursor < len(new):
            out.write(struct.pack(">BI", 0, len(new)-cursor))
            out.write(new[cursor:])
    return buffer.getvalue()


def reconstruct(old, delta, expected_size):
    """Verify AWS1 patches with an independent decoder before publication."""
    with gzip.GzipFile(fileobj=io.BytesIO(delta)) as inp:
        magic, size = struct.unpack(">IQ", inp.read(12))
        if magic != 0x41575331 or size != expected_size or not 0 < size <= 250_000_000:
            raise ValueError("invalid delta header")
        result = bytearray()
        while len(result) < size:
            opcode, count = struct.unpack(">BI", inp.read(5))
            if not 0 < count <= size - len(result):
                raise ValueError("invalid delta length")
            if opcode == 0:
                chunk = inp.read(count)
            elif opcode == 1:
                offset, = struct.unpack(">Q", inp.read(8))
                if offset + count > len(old):
                    raise ValueError("invalid copy offset")
                chunk = old[offset:offset + count]
            else:
                raise ValueError("invalid opcode")
            if len(chunk) != count:
                raise ValueError("truncated delta")
            result.extend(chunk)
        if inp.read(1):
            raise ValueError("trailing delta")
        return bytes(result)


def self_test():
    def apk(code, reverse=False):
        buffer = io.BytesIO()
        with ZipFile(buffer, "w") as archive:
            entries = [("assets/runtime-arm64-v8a.rootfs", shared), ("classes.dex", code)]
            for name, data in (reversed(entries) if reverse else entries):
                archive.writestr(name, data)
        return buffer.getvalue()
    shared = os.urandom(256 * 1024)
    old, new = apk(b"old"), apk(b"new code", True)
    delta = patch(old, new)
    assert reconstruct(old, delta, len(new)) == new
    assert len(delta) < len(new) * 0.01
    try:
        reconstruct(old, delta[:20], len(new))
    except (EOFError, ValueError, OSError, struct.error):
        pass
    else:
        raise AssertionError("truncated delta accepted")
    print("AWS1 delta round-trip and truncation tests passed")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("new", type=Path, nargs="?")
    parser.add_argument("version_code", type=int, nargs="?")
    parser.add_argument("--base", type=Path, action="append", default=[])
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    if args.new is None or args.version_code is None:
        parser.error("new APK and version code required")
    Path("update.delta.gz").unlink(missing_ok=True)
    new = args.new.read_bytes()
    info = {"versionCode": args.version_code, "sha256": hashlib.sha256(new).hexdigest(), "size": len(new)}
    info["patches"] = []
    seen = set()
    for base in args.base:
        old = base.read_bytes()
        base_hash = hashlib.sha256(old).hexdigest()
        if base_hash in seen or base_hash == info["sha256"]:
            continue
        seen.add(base_hash)
        delta = patch(old, new)
        if reconstruct(old, delta, len(new)) != new:
            raise RuntimeError("APK delta round-trip failed")
        print(f"{base.name}: {len(delta):,} / {len(new):,} bytes ({len(delta)/len(new):.1%})")
        # LanShare policy: do not publish patches saving less than 15%.
        if len(delta) >= len(new) * 0.85:
            continue
        name = f"update-{base_hash}-{info['sha256']}.delta.gz"
        Path(name).write_bytes(delta)
        info["patches"].append({"baseSha256": base_hash, "name": name,
                                "sha256": hashlib.sha256(delta).hexdigest(), "size": len(delta)})
        # Retain the legacy updater contract for the first suitable base.
        if "patch" not in info:
            Path("update.delta.gz").write_bytes(delta)
            info["patch"] = {"baseSha256": base_hash}
    Path("update.json").write_text(json.dumps(info)+"\n")


if __name__ == "__main__":
    main()
