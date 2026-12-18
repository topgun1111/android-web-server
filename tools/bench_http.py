"""Synthetic HTTP performance/correctness probe (stdlib only, loopback only).

Use against a disposable benchmark site, not production data. CI provisions
fixtures on Android and Windows. Reports time to response headers, time to
complete body, payload bytes, p50/p95/p99, and estimated 20 Mbps data-only time.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import gzip
import http.client
import json
import math
from pathlib import Path
import statistics
import time
from urllib.parse import urlsplit

CSS = ("/* Rust Web Server synthetic asset */\n"
       ".tile{display:flex;padding:16px;color:#123456;background:#fafafa;}\n") * 900
CSS_BYTES = CSS.encode()
PHP_BODY = b"php-stream-fixture\n" * 12000
PUBLIC_BODY = b"public-text-fixture\n" * 3000
PUBLIC_PHP = "<?php header('Cache-Control: public, max-age=60'); header('Content-Type: text/plain'); for ($i=0;$i<3000;$i++) echo \"public-text-fixture\\n\";"
PHP = "<?php header('Content-Type: text/plain'); for ($i=0;$i<12000;$i++) echo \"php-stream-fixture\\n\";"
MEDIA = bytes(range(251)) * 2048


def provision(root):
    root = Path(root)
    (root / "bench.css").write_bytes(CSS_BYTES)
    (root / "bench.php").write_text(PHP, encoding="utf-8")
    (root / "bench-public.php").write_text(PUBLIC_PHP, encoding="utf-8")
    (root / "bench.pdf").write_bytes(MEDIA)


def request(base, path, headers=None, method="GET"):
    url = urlsplit(base)
    if url.scheme != "http" or url.hostname not in ("127.0.0.1", "localhost", "::1") or url.username:
        raise ValueError("Only disposable local HTTP fixture servers are supported")
    conn = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=20)
    start = time.perf_counter()
    try:
        conn.request(method, "/" + path.lstrip("/"), headers=headers or {})
        resp = conn.getresponse()
        head_ms = (time.perf_counter() - start) * 1000
        data = resp.read()
        total_ms = (time.perf_counter() - start) * 1000
        return resp.status, dict((k.lower(), v) for k, v in resp.getheaders()), data, head_ms, total_ms
    finally:
        conn.close()


def verify(base):
    st, headers, original, *_ = request(base, "bench.css", {"Accept-Encoding": "identity"})
    assert st == 200 and original == CSS_BYTES
    assert "public" not in headers.get("cache-control", "").lower()
    etag = headers.get("etag")
    assert etag, "Static response omitted validator"
    st, _, data, *_ = request(base, "bench.css", {"If-None-Match": etag})
    assert st == 304 and not data, "Repeat asset was not revalidated"
    st, gz_headers, zipped, *_ = request(base, "bench.css", {"Accept-Encoding": "gzip"})
    assert st == 200 and gz_headers.get("content-encoding") == "gzip"
    assert gzip.decompress(zipped) == original and len(zipped) < len(original)
    assert "accept-encoding" in gz_headers.get("vary", "").lower()
    st, h, data, *_ = request(base, "bench.pdf", {"Range": "bytes=10-99", "Accept-Encoding": "gzip"})
    assert st == 206 and data == MEDIA[10:100] and h["content-range"] == f"bytes 10-99/{len(MEDIA)}"
    assert not h.get("content-encoding")
    st, h, _, *_ = request(base, "bench.pdf", {"Range": f"bytes={len(MEDIA)}-"})
    assert st == 416 and h["content-range"] == f"bytes */{len(MEDIA)}"
    st, h, body, *_ = request(base, "bench.css", {"Accept-Encoding": "identity"}, "HEAD")
    assert st == 200 and not body and int(h["content-length"]) == len(CSS_BYTES)
    st, ph, body, *_ = request(base, "bench.php")
    assert st == 200 and body == PHP_BODY and "public" not in ph.get("cache-control", "").lower()
    st, priv, body, *_ = request(base, "bench.php", {"Accept-Encoding": "gzip"})
    assert st == 200 and not priv.get("content-encoding") and body == PHP_BODY
    st, pub, zipped_php, *_ = request(base, "bench-public.php", {"Accept-Encoding": "gzip"})
    assert st == 200 and pub.get("content-encoding") == "gzip" and gzip.decompress(zipped_php) == PUBLIC_BODY
    st, pub, body, *_ = request(base, "bench-public.php", {"Accept-Encoding": "gzip", "Cookie": "fixture=1"})
    assert st == 200 and not pub.get("content-encoding") and body == PUBLIC_BODY
    return {"public_php_identity_bytes": len(PUBLIC_BODY), "public_php_gzip_bytes": len(zipped_php), "identity_bytes": len(original), "gzip_bytes": len(zipped),
            "saved_percent": round(100 * (1 - len(zipped) / len(original)), 2),
            "identity_20mbps_ms": round(len(original) * 8 / 20000, 2),
            "gzip_20mbps_ms": round(len(zipped) * 8 / 20000, 2)}



def verify_baseline(base):
    """Same fixture integrity checks without requiring new HTTP features."""
    st, h, original, *_ = request(base, "bench.css", {"Accept-Encoding": "identity"})
    assert st == 200 and original == CSS_BYTES
    st, h, css_wire, *_ = request(base, "bench.css", {"Accept-Encoding": "gzip"})
    assert st == 200
    assert (gzip.decompress(css_wire) if h.get("content-encoding") == "gzip" else css_wire) == CSS_BYTES
    st, h, php_wire, *_ = request(base, "bench-public.php", {"Accept-Encoding": "gzip"})
    assert st == 200
    assert (gzip.decompress(php_wire) if h.get("content-encoding") == "gzip" else php_wire) == PUBLIC_BODY
    st, _, body, *_ = request(base, "bench.php")
    assert st == 200 and body == PHP_BODY
    st, h, body, *_ = request(base, "bench.pdf", {"Range": "bytes=10-99"})
    assert st in (200, 206) and body == (MEDIA if st == 200 else MEDIA[10:100])
    return {"public_php_identity_bytes": len(PUBLIC_BODY), "public_php_gzip_bytes": len(php_wire),
            "identity_bytes": len(original), "gzip_bytes": len(css_wire),
            "range_status": st, "saved_percent": round(100 * (1 - len(css_wire) / len(original)), 2),
            "identity_20mbps_ms": round(len(original) * 8 / 20000, 2),
            "gzip_20mbps_ms": round(len(css_wire) * 8 / 20000, 2)}

def percentile(values, p):
    return sorted(values)[max(0, math.ceil(len(values) * p) - 1)]


def benchmark(base, count=24, concurrencies=(1, 4, 16), baseline=False):
    report = {"static_compression": verify_baseline(base) if baseline else verify(base), "workloads": []}
    for concurrency in concurrencies:
        # Concurrent mixture of PHP, cached/compressed text and range requests.
        jobs = [("bench.php", {}, PHP_BODY), ("bench.css", {"Accept-Encoding": "gzip"}, CSS_BYTES),
                ("bench.pdf", {"Range": "bytes=0-65535"}, MEDIA[:65536])]
        def run(index):
            path, hdr, expected = jobs[index % len(jobs)]
            status, headers, body, head, total = request(base, path, hdr)
            decoded = gzip.decompress(body) if headers.get("content-encoding") == "gzip" else body
            if baseline and path.endswith(".pdf") and status == 200:
                assert decoded == MEDIA
            else:
                assert status == (206 if path.endswith(".pdf") else 200) and decoded == expected
            return head, total, len(body)
        start = time.perf_counter()
        with ThreadPoolExecutor(max_workers=concurrency) as executor:
            values = list(executor.map(run, range(count)))
        elapsed = time.perf_counter() - start
        heads, totals, sizes = zip(*values)
        report["workloads"].append({"concurrency": concurrency, "requests": count,
            "head_p50_ms": round(statistics.median(heads), 2),
            "head_p95_ms": round(percentile(heads, .95), 2),
            "head_p99_ms": round(percentile(heads, .99), 2),
            "total_p50_ms": round(statistics.median(totals), 2),
            "total_p95_ms": round(percentile(totals, .95), 2),
            "total_p99_ms": round(percentile(totals, .99), 2),
            "response_bytes": sum(sizes), "requests_per_second": round(count / elapsed, 2)})
    print("PERFORMANCE " + json.dumps(report, sort_keys=True), flush=True)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="http://127.0.0.1:8090")
    parser.add_argument("--provision", type=Path)
    parser.add_argument("--count", type=int, default=24)
    parser.add_argument("--baseline", action="store_true", help="Accept old engine without new HTTP features")
    args = parser.parse_args()
    if args.provision:
        provision(args.provision)
    else:
        if not 3 <= args.count <= 1000:
            parser.error("count must be 3..1000")
        benchmark(args.base, args.count, baseline=args.baseline)
