"""Build backward-compatible AWS1 APK deltas from recent signed releases.

Prefer identical ZIP payloads; for changed payloads, use sparse content anchors
to recover byte-exact ranges even after insertions and deletions. Both candidates
use the existing COPY/LITERAL operations, so installed versions need no updater
migration. The smaller gzip stream wins.
"""
import argparse
import gzip
import hashlib
import io
import json
import struct
import random
import re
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


# Expected spacing for high-entropy data (compressed assets) is about 4 KiB.
# Scan with the native regex engine instead of running a Python rolling hash at
# each byte of an 80 MB APK. Limit density even for adversarial/repetitive input.
ANCHOR = re.compile(rb"[\x13\x37\xa9\xf1][\x00-\x0f][\x00-\x3f]")
ANCHOR_BYTES = 64
ANCHOR_SPACING = 256
MAX_CANDIDATES = 4
MIN_COPY = 256
MATCH_CHUNK = 65536


def equal_forward(old, new, p, q, limit):
    """Length of the common prefix, with bounded temporary byte slices."""
    matched = 0
    while matched < limit:
        count = min(limit - matched, MATCH_CHUNK)
        a, b = p + matched, q + matched
        if old[a:a + count] == new[b:b + count]:
            matched += count
            continue
        # Equality of prefixes is monotonic, even with repeated bytes.
        low, high = 0, count
        while high - low > 1:
            mid = (low + high) // 2
            if old[a:a + mid] == new[b:b + mid]:
                low = mid
            else:
                high = mid
        return matched + low
    return matched


def equal_backward(old, new, p, q, limit):
    """Length of the common suffix ending just before p and q."""
    matched = 0
    while matched < limit:
        count = min(limit - matched, MATCH_CHUNK)
        a, b = p - matched, q - matched
        if old[a - count:a] == new[b - count:b]:
            matched += count
            continue
        low, high = 0, count
        while high - low > 1:
            mid = (low + high) // 2
            if old[a - mid:a] == new[b - mid:b]:
                low = mid
            else:
                high = mid
        return matched + low
    return matched


def anchor_positions(data, start, end):
    while start + ANCHOR_BYTES <= end:
        match = ANCHOR.search(data, start, end - ANCHOR_BYTES + 3)
        if match is None:
            break
        yield match.start()
        start = match.start() + ANCHOR_SPACING


def granular_matches(old, new, p, old_end, q, new_end):
    """Return ascending, nonoverlapping (new offset, old offset, length) copies.

    Anchors are hints only: all copied bytes are confirmed by exact equality.
    Each input position is scanned at most once, anchors have a minimum spacing,
    and candidate fan-out is bounded; no all-pairs comparison of APK bytes.
    """
    common = min(old_end - p, new_end - q)
    if common < MIN_COPY:
        return []
    copies = []
    prefix = equal_forward(old, new, p, q, common)
    if prefix >= MIN_COPY:
        copies.append((q, p, prefix))
        p += prefix
        q += prefix
        common -= prefix

    suffix = equal_backward(old, new, old_end, new_end, common)
    if suffix >= MIN_COPY:
        suffix_copy = (new_end - suffix, old_end - suffix, suffix)
        old_end -= suffix
        new_end -= suffix
    else:
        suffix_copy = None

    if min(old_end - p, new_end - q) >= MIN_COPY:
        index = {}
        for offset in anchor_positions(old, p, old_end):
            key = old[offset:offset + ANCHOR_BYTES]
            offsets = index.setdefault(key, [])
            if len(offsets) < MAX_CANDIDATES:
                offsets.append(offset)
        cursor = q
        search = q
        while search + ANCHOR_BYTES <= new_end:
            match = ANCHOR.search(new, search, new_end - ANCHOR_BYTES + 3)
            if match is None:
                break
            offset = match.start()
            search = offset + ANCHOR_SPACING
            best = None
            for previous in index.get(new[offset:offset + ANCHOR_BYTES], ()):
                left = equal_backward(old, new, previous, offset,
                                      min(previous - p, offset - cursor))
                right = equal_forward(old, new, previous + ANCHOR_BYTES,
                                      offset + ANCHOR_BYTES,
                                      min(old_end - previous,
                                          new_end - offset) - ANCHOR_BYTES)
                length = left + ANCHOR_BYTES + right
                if length >= MIN_COPY and (best is None or length > best[2]):
                    best = (offset - left, previous - left, length)
                    if best[0] == cursor and best[0] + length == new_end:
                        break
            if best is not None:
                copies.append(best)
                cursor = best[0] + best[2]
                search = max(search, cursor)
    if suffix_copy is not None:
        copies.append(suffix_copy)
    return copies


def encode(new, copies):
    """Encode the unchanged AWS1 header and COPY/LITERAL operation stream."""
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", mtime=0) as out:
        out.write(struct.pack(">IQ", 0x41575331, len(new)))
        cursor = 0
        # Merge adjacent copies that are contiguous in both APKs.
        merged = []
        for start, offset, size in copies:
            if merged:
                prev_start, prev_offset, prev_size = merged[-1]
                if prev_start + prev_size == start and prev_offset + prev_size == offset:
                    merged[-1] = (prev_start, prev_offset, prev_size + size)
                    continue
            merged.append((start, offset, size))
        for start, offset, size in merged:
            if start < cursor:
                raise ValueError("overlapping delta copies")
            if start > cursor:
                out.write(struct.pack(">BI", 0, start - cursor))
                out.write(new[cursor:start])
            out.write(struct.pack(">BIQ", 1, size, offset))
            cursor = start + size
        if cursor < len(new):
            out.write(struct.pack(">BI", 0, len(new) - cursor))
            out.write(new[cursor:])
    return buffer.getvalue()


def patch(old, new, report=False):
    previous = {name: (start, end) for name, start, end in payloads(old)}
    exact, granular, entries = [], [], []
    for name, start, end in sorted(payloads(new), key=lambda item: item[1]):
        size = end - start
        unchanged = recovered = 0
        if name in previous:
            p, q = previous[name]
            if size == q - p and new[start:end] == old[p:q]:
                match = (start, p, size)
                exact.append(match)
                granular.append(match)
                unchanged = recovered = size
            else:
                matches = granular_matches(old, new, p, q, start, end)
                granular.extend(matches)
                recovered = sum(count for _, _, count in matches)
        entries.append((name, size, unchanged, recovered))

    baseline = encode(new, exact)
    candidate = encode(new, granular) if granular != exact else baseline
    use_granular = len(candidate) < len(baseline)
    if report:
        print(f"  Exact-entry gzip: {len(baseline):,}; granular gzip: "
              f"{len(candidate):,}; selected: {'granular' if use_granular else 'exact-entry'}")
        print("  ZIP payload reuse (raw APK bytes, excluding headers/signing block):")
        for name, size, unchanged, recovered in sorted(
                entries, key=lambda row: row[1], reverse=True)[:12]:
            reused = recovered if use_granular else unchanged
            status = "unchanged" if unchanged else "changed/new"
            print(f"    {name}: {size:,} bytes, {status}, {reused:,} reused "
                  f"(extra candidate reuse: {recovered - unchanged:,})")
        exact_bytes = sum(count for _, _, count in exact)
        granular_bytes = sum(count for _, _, count in granular)
        print(f"  Total payload reuse: exact {exact_bytes:,}; "
              f"granular {granular_bytes:,} / {len(new):,} APK bytes")
    return candidate if use_granular else baseline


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
    def apk(entries, reverse=False, compression=0):
        buffer = io.BytesIO()
        with ZipFile(buffer, "w", compression=compression) as archive:
            for name, data in (reversed(entries) if reverse else entries):
                archive.writestr(name, data)
        return buffer.getvalue()

    rand = random.Random(72961)
    shared = rand.randbytes(256 * 1024)
    old = apk([("assets/runtime-arm64-v8a.rootfs", shared), ("classes.dex", b"old")])
    new = apk([("assets/runtime-arm64-v8a.rootfs", shared), ("classes.dex", b"new code")],
              reverse=True)
    delta = patch(old, new)
    assert reconstruct(old, delta, len(new)) == new
    assert len(delta) < len(new) * 0.01

    # A large changed asset with insertions, deletions and independent edits.
    # Every unchanged range is shifted by a different, non-block-aligned offset.
    big = rand.randbytes(2 * 1024 * 1024)
    edited = (b"inserted!" + big[:300000] + b"new content" + big[300070:900000]
              + rand.randbytes(900) + big[900000:1500000] + big[1500037:] + b"tail")
    old = apk([("large", big), ("same", shared)])
    new = apk([("large", edited), ("same", shared)], reverse=True)
    delta = patch(old, new)
    assert reconstruct(old, delta, len(new)) == new
    assert len(delta) < len(edited) * 0.02, len(delta)
    print(f"Shifted-asset test: {len(delta):,} / {len(new):,} bytes")

    # Make sure compressible and entirely changed data never inflate the patch.
    old = apk([("repetitive", b"\x13\x00\x00" * 100000), ("same", shared)])
    new = apk([("repetitive", b"\x13\x00\x00" * 50000 + b"edit"
               + b"\x13\x00\x00" * 50000), ("same", shared)], reverse=True)
    delta = patch(old, new)
    assert reconstruct(old, delta, len(new)) == new
    exact = [(start, p, end - start)
             for name, start, end in payloads(new)
             for prev, p, q in payloads(old)
             if name == prev and new[start:end] == old[p:q]]
    assert len(delta) <= len(encode(new, sorted(exact)))

    # Deflated ZIP entries, dropped and new paths, empty entries.
    old = apk([("same", shared), ("replace", big), ("remove", b"gone")], compression=8)
    new = apk([("same", shared), ("replace", rand.randbytes(len(big))),
               ("add", b"new"), ("empty", b"")], reverse=True, compression=8)
    delta = patch(old, new)
    assert reconstruct(old, delta, len(new)) == new

    corrupted = [
        delta[:20],
        gzip.compress(struct.pack(">IQBIQ", 0x41575331, len(new), 1, len(new), len(old))),
        gzip.compress(struct.pack(">IQBI", 0x41575331, len(new), 2, len(new))),
        gzip.compress(struct.pack(">IQBI", 0x41575331, len(new), 0, len(new))
                      + new + b"trailing data"),
    ]
    for candidate in corrupted:
        try:
            reconstruct(old, candidate, len(new))
        except (EOFError, ValueError, OSError, struct.error):
            pass
        else:
            raise AssertionError("malformed delta accepted")
    print("AWS1 exact/granular, reordered/changed ZIP, malformed and truncation tests passed")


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
        delta = patch(old, new, report=True)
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
