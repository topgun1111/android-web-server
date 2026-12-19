"""Run a disposable PHP site through the Rust Windows launcher."""

import http.cookiejar
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from bench_http import provision, benchmark
from urllib.error import HTTPError, URLError
from urllib.request import HTTPCookieProcessor, Request, build_opener


def child_processes(pid):
    """(pid, name) of the runner's direct children (Windows, via CIM)."""
    command = (f"Get-CimInstance Win32_Process -Filter 'ParentProcessId={pid}' | "
               "ForEach-Object { \"$($_.ProcessId) $($_.Name)\" }")
    output = subprocess.check_output(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
                                     text=True, timeout=30)
    return [(int(pid), name) for pid, name in (line.split(" ", 1) for line in output.split("\n") if line.strip())]


def wait_gone(pids, seconds=10):
    """True when none of the given processes is still running."""
    deadline = time.monotonic() + seconds
    while True:
        command = "Get-Process -Id {} -ErrorAction SilentlyContinue | ForEach-Object Id".format(
            ",".join(str(p) for p in pids))
        alive = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
                               capture_output=True, text=True, timeout=30).stdout.split()
        if not alive:
            return True
        if time.monotonic() >= deadline:
            print("Still running:", alive, flush=True)
            return False
        time.sleep(0.5)


def check_observability(executable, state_dir):
    """P3: telemetry.json yenilenir, günlük komutu satır döndürür ve yol/sorgu/çerez sızmaz."""
    deadline = time.monotonic() + 15
    while True:
        try:
            data = json.loads((state_dir / "telemetry.json").read_text(encoding="utf-8"))
            if data["running"] and data["stats"]["requests_finished"] >= 6:
                break
        except (OSError, ValueError, KeyError):
            pass
        assert time.monotonic() < deadline, "telemetry.json did not report the requests"
        time.sleep(0.3)
    assert data["state"] == "READY", data
    assert data["stats"]["status"]["4xx"] >= 1 and data["stats"]["kind"]["php"] >= 1, data
    time.sleep(1)
    out = subprocess.check_output([str(executable), "--logs", str(state_dir), "tail", "access", "--limit", "50"], text=True)
    lines = [line for line in out.splitlines() if line]
    assert len(lines) >= 6, out
    for line in lines:
        assert len(line.split("\t")) == 8, line
    for secret in ("private.txt", "style.css", "homework", "127.0.0.1", "PHPSESSID"):
        assert secret not in out, f"{secret} leaked into the access log"
    service = subprocess.check_output([str(executable), "--logs", str(state_dir), "tail", "service"], text=True)
    assert "READY" in service, service


def main():
    executable = Path(os.environ.get("SERVER_EXE", "target/debug/web-server-windows.exe")).resolve()
    php = os.environ.get("SERVER_PHP") or shutil.which("php")
    if php is None:
        raise RuntimeError("PHP must be on PATH")

    with tempfile.TemporaryDirectory(prefix="rust web server ") as temp:
        root = Path(temp)
        router = Path(os.environ.get("SERVER_ROUTER", "app/src/main/assets/router.php")).resolve()
        (root / "data").mkdir()
        (root / "data" / "private.txt").write_text("private", encoding="utf-8")
        (root / "homework.php").write_text("<?php echo 'homework';", encoding="utf-8")
        (root / "save.php").write_text("<?php echo 'save';", encoding="utf-8")
        (root / "style.css").write_text("body {}", encoding="utf-8")
        provision(root)
        (root / "bench-opcache.php").write_text(
            "<?php $s = function_exists('opcache_get_status') ? opcache_get_status(false) : false; "
            "echo ($s && $s['opcache_enabled']) ? 'enabled' : 'unavailable';",
            encoding="utf-8")
        (root / "index.php").write_text(
            "<?php\n"
            "if (!extension_loaded('mbstring') || !extension_loaded('mysqli') || !extension_loaded('zip')) { http_response_code(500); exit; }\n"
            "$db = new PDO('sqlite::memory:');\n"
            "if ($db->query('SELECT 1')->fetchColumn() != 1) { http_response_code(500); exit; }\n"
            "session_save_path(__DIR__ . '/data');\n"
            "session_start();\n"
            "if ($_SERVER['REQUEST_METHOD'] === 'POST') {\n"
            "    session_regenerate_id(true);\n"
            "    $_SESSION['signed_in'] = true;\n"
            "}\n"
            "echo empty($_SESSION['signed_in']) ? 'sign-in' : 'signed-in';\n",
            encoding="utf-8",
        )
        browser = build_opener(HTTPCookieProcessor(http.cookiejar.CookieJar()))
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]

        address = f"http://127.0.0.1:{port}/"
        command = [str(executable), php, str(root), str(router), str(port)]
        lan = os.environ.get("SERVER_LAN") == "1"
        if lan:
            command.append("--lan")
        # Default: Rust engine + php-cgi.exe workers. SERVER_LEGACY=1 checks the old php -S fallback.
        legacy = os.environ.get("SERVER_LEGACY") == "1"
        if legacy:
            command.append("--legacy")
        expected_child = "php.exe" if legacy else "php-cgi.exe"
        # P3: günlük + telemetri klasörü (site klasörünün dışında).
        state_dir = Path(tempfile.mkdtemp(prefix="rws state "))
        env = {**os.environ, "RWS_STATE_DIR": str(state_dir)}
        with subprocess.Popen(command, stdin=subprocess.PIPE, env=env) as server:
            try:
                deadline = time.monotonic() + 20
                while True:
                    if server.poll() is not None:
                        raise RuntimeError(f"Launcher exited early with code {server.returncode}")
                    try:
                        with browser.open(address, timeout=1) as response:
                            assert response.read() == b"sign-in"
                        break
                    except HTTPError:
                        raise
                    except (URLError, TimeoutError):
                        if time.monotonic() >= deadline:
                            raise
                        time.sleep(0.1)
                bind = '0.0.0.0' if lan else '127.0.0.1'
                listeners = subprocess.check_output(['netstat', '-ano', '-p', 'tcp'], text=True).splitlines()
                assert any(line.split()[1:2] == [f'{bind}:{port}'] and 'LISTENING' in line for line in listeners), bind
                with browser.open(Request(address, data=b"fixture=1"), timeout=2) as response:
                    assert response.read() == b"signed-in"
                with browser.open(address, timeout=2) as response:
                    assert response.read() == b"signed-in"
                with build_opener().open(address, timeout=2) as response:
                    assert response.read() == b"sign-in"
                with browser.open(address + "_android_server_check", timeout=2) as response:
                    assert response.headers.get("X-Android-Web-Server"), "missing readiness header"
                if not legacy and not lan:
                    with build_opener().open(address + "bench-opcache.php", timeout=5) as response:
                        assert response.read() == b"enabled", "Windows CGI OPcache unavailable"
                    benchmark(address)
                children = child_processes(server.pid)
                workers = [pid for pid, name in children if name.lower() == expected_child]
                assert workers, children
                if not legacy:
                    assert len(workers) == 4, children
                for route, expected in (
                    ("3a/hmwrk/AbCdEf0123456789", b"homework"),
                    ("api/save", b"save"),
                    ("style.css", b"body {}"),
                ):
                    with browser.open(address + route, timeout=2) as response:
                        assert response.read() == expected, route
                try:
                    browser.open(address + "data/private.txt", timeout=2).close()
                except HTTPError as error:
                    assert error.code == 404
                else:
                    raise AssertionError("Private fixture was served")
                if not legacy:
                    check_observability(executable, state_dir)
            finally:
                if server.poll() is None:
                    server.communicate(b"\n", timeout=10)
            assert server.returncode == 0
        if not legacy:
            final = json.loads((state_dir / "telemetry.json").read_text(encoding="utf-8"))
            assert final["running"] is False, "telemetry must mark the stop"
        assert wait_gone(workers), "PHP workers survived an orderly stop"
        with socket.socket() as probe:
            probe.settimeout(1)
            assert probe.connect_ex(("127.0.0.1", port)) != 0

        # Job Object: a killed runner (Task Manager, crash) must not leave PHP workers behind.
        with subprocess.Popen(command, stdin=subprocess.PIPE) as server:
            try:
                deadline = time.monotonic() + 20
                while True:
                    if server.poll() is not None:
                        raise RuntimeError(f"Launcher exited early with code {server.returncode}")
                    try:
                        build_opener().open(address + "_android_server_check", timeout=1).close()
                        break
                    except (URLError, TimeoutError):
                        if time.monotonic() >= deadline:
                            raise
                        time.sleep(0.1)
                workers = [pid for pid, name in child_processes(server.pid) if name.lower() == expected_child]
                assert workers, "no PHP worker found"
            finally:
                server.kill()
                server.wait(timeout=10)
        assert wait_gone(workers), "PHP workers survived a killed runner"

        # P2.QA soak: 0.2.5 failed on the third start (php-cgi 0xc0000005). Ten orderly start/stop
        # cycles must each reach READY, serve a PHP page, exit 0 and leave no worker or listener behind.
        if not legacy and not lan:
            for cycle in range(1, 11):
                with subprocess.Popen(command, stdin=subprocess.PIPE) as server:
                    try:
                        deadline = time.monotonic() + 30
                        while True:
                            if server.poll() is not None:
                                raise RuntimeError(f"Soak cycle {cycle}: launcher exited early with code {server.returncode}")
                            try:
                                with build_opener().open(address, timeout=2) as response:
                                    assert response.read() == b"sign-in", f"cycle {cycle}"
                                break
                            except (URLError, TimeoutError):
                                if time.monotonic() >= deadline:
                                    raise
                                time.sleep(0.1)
                        workers = [pid for pid, name in child_processes(server.pid) if name.lower() == expected_child]
                        assert len(workers) == 4, f"cycle {cycle}: {workers}"
                    finally:
                        if server.poll() is None:
                            server.communicate(b"\n", timeout=15)
                    assert server.returncode == 0, f"cycle {cycle}: exit {server.returncode}"
                assert wait_gone(workers), f"cycle {cycle}: PHP workers survived"
                with socket.socket() as probe:
                    probe.settimeout(1)
                    assert probe.connect_ex(("127.0.0.1", port)) != 0, f"cycle {cycle}: port still open"
            print("Soak: 10 start/stop cycles clean", flush=True)


if __name__ == "__main__":
    main()
