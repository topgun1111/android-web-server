"""Build an APK delta from identical compressed ZIP payloads in consecutive releases."""
import argparse
import gzip
import hashlib
import io
import json
import struct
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


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("new", type=Path)
    parser.add_argument("version_code", type=int)
    parser.add_argument("--base", type=Path)
    args = parser.parse_args()
    new = args.new.read_bytes()
    info = {"versionCode": args.version_code, "sha256": hashlib.sha256(new).hexdigest(), "size": len(new)}
    if args.base and args.base.is_file():
        old = args.base.read_bytes()
        delta = patch(old, new)
        if len(delta) < len(new):
            Path("update.delta.gz").write_bytes(delta)
            info["patch"] = {"baseSha256": hashlib.sha256(old).hexdigest()}
    Path("update.json").write_text(json.dumps(info)+"\n")


if __name__ == "__main__":
    main()
