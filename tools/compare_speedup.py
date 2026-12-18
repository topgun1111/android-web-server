"""Compare two Windows launcher builds on one host and disposable fixtures.

Uses the same packaged PHP distribution, but each build's own runtime ini.
Measures sequential loopback workloads, not an actual internet or Wi-Fi link.
No production data, credentials, network endpoint or installed runtime modified.
"""
import argparse
import json
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time

from bench_http import benchmark, provision, request, PHP_BODY


def run(exe, php, router, root, count, baseline):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    command = [str(exe), str(php), str(root), str(router), str(port)]
    with subprocess.Popen(command, stdin=subprocess.PIPE) as server:
        try:
            deadline = time.monotonic() + 25
            while True:
                if server.poll() is not None:
                    raise RuntimeError(f"Launcher exited: {server.returncode}")
                try:
                    status, _, body, *_ = request(base, "bench.php")
                except (OSError, TimeoutError):
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(.1)
                    continue
                if status == 200 and body == PHP_BODY:
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError(f"PHP warmup failed: HTTP {status}")
                time.sleep(.1)
            # Warm the PHP workers and static path before measuring both builds.
            for _ in range(8):
                status, _, body, *_ = request(base, "bench.php")
                assert status == 200 and body == PHP_BODY
            return benchmark(base, count, baseline=baseline)
        finally:
            if server.poll() is None:
                try:
                    server.communicate(b"\n", timeout=10)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=10)
                    raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-exe", required=True, type=Path)
    parser.add_argument("--candidate-exe", required=True, type=Path)
    parser.add_argument("--baseline-ini", required=True, type=Path)
    parser.add_argument("--php", required=True, type=Path)
    parser.add_argument("--router", required=True, type=Path)
    parser.add_argument("--count", default=48, type=int)
    args = parser.parse_args()
    if not 3 <= args.count <= 1000:
        parser.error("count must be 3..1000")
    # Clone the packaged PHP runtime once in a temporary directory only.
    # Both executables get the same location, binary, fixtures and port policy.
    with tempfile.TemporaryDirectory(prefix="aws-speedup-") as temp:
        temp = Path(temp)
        php_dir = temp / "php"
        shutil.copytree(args.php.resolve().parent, php_dir)
        php = php_dir / args.php.name
        ini = php_dir / "rust-web-server.ini"
        candidate_ini = ini.read_bytes()
        root = temp / "site"
        root.mkdir()
        provision(root)
        ini.write_bytes(args.baseline_ini.read_bytes())
        old = run(args.baseline_exe.resolve(), php, args.router.resolve(), root, args.count, True)
        ini.write_bytes(candidate_ini)
        new = run(args.candidate_exe.resolve(), php, args.router.resolve(), root, args.count, False)
        summary = []
        for before, after in zip(old["workloads"], new["workloads"]):
            assert before["concurrency"] == after["concurrency"]
            summary.append({"concurrency": before["concurrency"],
                "before_p95_ms": before["total_p95_ms"], "after_p95_ms": after["total_p95_ms"],
                "before_bytes": before["response_bytes"], "after_bytes": after["response_bytes"],
                "bytes_saved_percent": round(100 * (1 - after["response_bytes"] / before["response_bytes"]), 2)})
        print("PERFORMANCE COMPARISON " + json.dumps({"baseline": old, "candidate": new,
              "summary": summary}, sort_keys=True), flush=True)


if __name__ == "__main__":
    main()
