"""Compare server builds on a copy of a real PHP site (local loopback, synthetic login session).

Usage: site_speedtest.py --site DIR --router router.php --php /usr/bin/php \
         --variant name=path-to-runner[:--legacy] ... [--pages a.php,b.php] [--count 30]

The site is copied to a temp dir first; the original is never touched. A fake logged-in
session file is written into the copy (no real password is used). Only sizes and timings
are printed, never page contents. Loopback only: not an internet or Wi-Fi measurement.
"""
import argparse, gzip, http.client, json, shutil, socket, statistics, subprocess, tempfile, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

SESSION_ID = "speedtestsession0000000000000001"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def get(port, path, cookie=True, encodings="gzip, br"):
    headers = {"Accept-Encoding": encodings}
    if cookie:
        headers["Cookie"] = f"PHPSESSID={SESSION_ID}"
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    t0 = time.perf_counter()
    try:
        conn.request("GET", "/" + path, headers=headers)
        r = conn.getresponse()
        ttfb = (time.perf_counter() - t0) * 1000
        body = r.read()
        total = (time.perf_counter() - t0) * 1000
        return r.status, r.getheader("content-encoding") or "identity", len(body), ttfb, total, r.getheader("location")
    finally:
        conn.close()


def raw_body(port, path):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    try:
        conn.request("GET", "/" + path, headers={"Accept-Encoding": "identity", "Cookie": f"PHPSESSID={SESSION_ID}"})
        return conn.getresponse().read()
    finally:
        conn.close()


def pct(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, round(p / 100 * (len(v) - 1)))]


def measure(port, pages, count, conc):
    out = {}
    for page in pages:
        first = get(port, page)
        if first[0] != 200:
            out[page] = {"status": first[0], "skipped": True}
            continue
        for _ in range(5):
            get(port, page)
        with ThreadPoolExecutor(conc) as pool:
            rows = list(pool.map(lambda _: get(port, page), range(count)))
        ok = [r for r in rows if r[0] == 200]
        out[page] = {
            "status": 200, "errors": len(rows) - len(ok), "encoding": ok[0][1], "wire": ok[0][2],
            "ttfb_p50": statistics.median(r[3] for r in ok), "ttfb_p95": pct([r[3] for r in ok], 95),
            "total_p50": statistics.median(r[4] for r in ok), "total_p95": pct([r[4] for r in ok], 95),
        }
    return out


def run_variant(name, runner, flags, php, site, router, pages, count):
    port = free_port()
    cmd = [str(runner), php, str(site), str(router), str(port)] + flags
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as srv:
        try:
            deadline = time.monotonic() + 30
            while True:
                if srv.poll() is not None:
                    raise RuntimeError(f"{name}: exited {srv.returncode}")
                try:
                    get(port, "portal.php", cookie=False)
                    break
                except OSError:
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(.1)
            res = {c: measure(port, pages, count, c) for c in (1, 4)}
            # identity size too, so "page size improvement" is measured against the same page
            res["identity"] = {p: get(port, p, encodings="identity")[2] for p in pages if res[1][p].get("status") == 200}
            res["gzip6_if_allowed"] = {p: len(gzip.compress(raw_body(port, p), 6)) for p in res["identity"]}
            return res
        finally:
            if srv.poll() is None:
                try:
                    srv.communicate(b"\n", timeout=10)
                except subprocess.TimeoutExpired:
                    srv.kill()


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--site", type=Path, required=True)
    a.add_argument("--router", type=Path, required=True)
    a.add_argument("--php", required=True)
    a.add_argument("--variant", action="append", required=True)
    a.add_argument("--pages", default="portal.php,index.php,homework.php,dosyalar.php,galeri.php,disiplin.php,coloring.php,panel.php,ev_dosyalari.php,shell.php,scoreboard.php,olcek.php,sozlu_notlari.php")
    a.add_argument("--count", type=int, default=30)
    a.add_argument("--json", type=Path)
    a.add_argument("--inject-optin", action="store_true",
                   help="Kopyadaki PHP dosyalarının başına X-Compress: ok başlığı ekler (yalnızca kopya; ölçüm içindir)")
    args = a.parse_args()
    pages = args.pages.split(",")
    with tempfile.TemporaryDirectory(prefix="sitebench ") as tmp:
        site = Path(tmp) / "site"
        shutil.copytree(args.site, site, ignore=shutil.ignore_patterns(".git"))
        if args.inject_optin:
            for f in site.glob("*.php"):
                text = f.read_text(encoding="utf-8", errors="surrogateescape")
                if text.startswith("<?php") and "declare(strict_types" not in text[:200]:
                    f.write_text("<?php header('X-Compress: ok'); " + text[5:], encoding="utf-8", errors="surrogateescape")
        sessions = site / "data" / "sessions"
        sessions.mkdir(parents=True, exist_ok=True)
        (sessions / f"sess_{SESSION_ID}").write_text("hw_dashboard_auth|b:1;")
        results = {}
        for spec in args.variant:
            name, _, target = spec.partition("=")
            runner, *flags = target.split(":")
            results[name] = run_variant(name, runner, flags, args.php, site, args.router.resolve(), pages, args.count)
    if args.json:
        args.json.write_text(json.dumps(results, indent=1))
    names = list(results)
    for conc in (1, 4):
        print(f"\n== concurrency {conc}: total ms p50/p95, wire bytes ==")
        print(f"{'page':22}" + "".join(f"{n:>30}" for n in names))
        for p in pages:
            cells = []
            for n in names:
                r = results[n][conc].get(p, {})
                cells.append("skip(HTTP %s)" % r.get("status") if r.get("skipped") else
                             f"{r['total_p50']:.1f}/{r['total_p95']:.1f}ms {r['wire']}B {r['encoding'][:4]}")
            print(f"{p:22}" + "".join(f"{c:>30}" for c in cells))


    print("\n== page size: sent now vs. what gzip level 6 would send, and time at 20 Mbit/s upload ==")
    last = results[names[-1]]
    tot_a = tot_b = 0
    for p, raw in last["identity"].items():
        gz = last["gzip6_if_allowed"][p]
        tot_a += raw; tot_b += gz
        print(f"{p:22}{raw:>10}B -> {gz:>8}B ({100 - 100 * gz / max(raw, 1):.0f}% smaller)  {raw * 8 / 20e6 * 1000:.0f} -> {gz * 8 / 20e6 * 1000:.0f} ms")
    print(f"{'ALL':22}{tot_a:>10}B -> {tot_b:>8}B ({100 - 100 * tot_b / max(tot_a, 1):.0f}% smaller)")


if __name__ == "__main__":
    main()
