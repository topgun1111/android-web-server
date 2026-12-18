#!/usr/bin/env python3
"""Test-only Windows PHP 8.4 FastCGI feasibility probe (Python stdlib).

Runs against the portable PHP installation, not the desktop app. Never uses a
public interface, production config data, or real credentials. The protocol
client is deliberately test-only; production must use a maintained client.
"""
import argparse
import contextlib
import json
import math
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import time
import unittest

HOST = "127.0.0.1"
VERSION, REQUEST_ID = 1, 1
BEGIN, END, PARAMS, STDIN, STDOUT, STDERR = 1, 3, 4, 5, 6, 7
HEADER = struct.Struct("!BBHHBB")
MAX_RESPONSE = 1024 * 1024
MAX_RECORDS = 4096
TIMEOUT = 10


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def length(value):
    return struct.pack("!I", value | 0x80000000) if value >= 128 else bytes([value])


def param_bytes(params):
    result = bytearray()
    for key, value in params.items():
        key, value = key.encode("utf-8"), str(value).encode("utf-8")
        result += length(len(key)) + length(len(value)) + key + value
    return bytes(result)


def record(kind, content=b""):
    check(len(content) <= 65535, "FastCGI content too long")
    padding = (-len(content)) % 8
    return HEADER.pack(VERSION, kind, REQUEST_ID, len(content), padding, 0) + content + b"\0" * padding


def stream_records(kind, content):
    return b"".join(record(kind, content[i:i + 65535]) for i in range(0, len(content), 65535)) + record(kind)


def exact(sock, n):
    result = bytearray()
    while len(result) < n:
        part = sock.recv(n - len(result))
        check(bool(part), "FastCGI connection ended prematurely")
        result += part
    return bytes(result)


def read_response(sock):
    out, err = bytearray(), bytearray()
    for _ in range(MAX_RECORDS):
        version, kind, req, size, padding, reserved = HEADER.unpack(exact(sock, HEADER.size))
        check(version == VERSION and req == REQUEST_ID and reserved == 0, "unexpected FastCGI header")
        data = exact(sock, size)
        exact(sock, padding)
        if kind in (STDOUT, STDERR):
            (out if kind == STDOUT else err).extend(data)
            check(len(out) + len(err) <= MAX_RESPONSE, "FastCGI response exceeded bound")
        elif kind == END:
            check(len(data) == 8, "invalid END_REQUEST")
            app_status, protocol_status = struct.unpack("!IB3x", data)
            check((app_status, protocol_status) == (0, 0), "non-zero FastCGI exit status")
            check(not err, "PHP emitted FastCGI STDERR; fixture failed")
            return bytes(out)
        else:
            raise AssertionError(f"unexpected FastCGI record type {kind}")
    raise AssertionError("FastCGI response exceeded record count bound")


def exchange(port, params, body=b""):
    with socket.create_connection((HOST, port), timeout=TIMEOUT) as sock:
        sock.settimeout(TIMEOUT)
        payload = record(BEGIN, struct.pack("!HB5x", 1, 0))
        payload += stream_records(PARAMS, param_bytes(params))
        payload += stream_records(STDIN, body)
        sock.sendall(payload)
        return parse_cgi(read_response(sock))


def parse_cgi(data):
    headers, separator, body = data.partition(b"\r\n\r\n")
    check(bool(separator), "CGI response missing header delimiter")
    fields = []
    status = 200
    for line in headers.split(b"\r\n"):
        name, delim, value = line.partition(b":")
        check(bool(delim), "malformed CGI header")
        name, value = name.decode("ascii").lower(), value.strip().decode("latin-1")
        if name == "status":
            status = int(value.split(" ", 1)[0])
        else:
            fields.append((name, value))
    return status, fields, body


def header_values(headers, name):
    return [value for key, value in headers if key == name.lower()]


def new_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind((HOST, 0))
        return sock.getsockname()[1]


def owned_tcp_entries(pid, port):
    output = subprocess.check_output(["netstat", "-ano", "-p", "tcp"], text=True,
                                     errors="replace", timeout=15)
    entries = []
    for line in output.splitlines():
        parts = line.split()
        if (len(parts) >= 5 and parts[0].upper() == "TCP" and
                parts[-1] == str(pid) and parts[1].endswith(f":{port}")):
            entries.append(parts[1])
    return entries


def working_set(pid):
    command = f"(Get-Process -Id {pid} -ErrorAction Stop).WorkingSet64"
    value = subprocess.check_output(["powershell.exe", "-NoProfile", "-NonInteractive",
                                     "-Command", command], text=True, timeout=20)
    return int(value.strip())


FIXTURE = """<?php
session_name('P1PROBE');
session_start();
$_SESSION['counter'] = ($_SESSION['counter'] ?? 0) + 1;
$counter = $_SESSION['counter'];
session_write_close();
setcookie('p1_first', 'one', ['path' => '/']);
setcookie('p1_second', 'two', ['path' => '/', 'httponly' => true]);
header('Content-Type: application/json');
if (isset($_GET['redirect'])) {
    header('Location: /p1-next', true, 302);
}
$upload = $_FILES['fixture'] ?? null;
echo json_encode([
    'sapi' => PHP_SAPI,
    'version' => PHP_VERSION,
    'pid' => getmypid(),
    'method' => $_SERVER['REQUEST_METHOD'],
    'request_uri' => $_SERVER['REQUEST_URI'],
    'script_name' => $_SERVER['SCRIPT_NAME'],
    'script_filename' => $_SERVER['SCRIPT_FILENAME'],
    'query' => $_GET,
    'form' => $_POST,
    'header' => $_SERVER['HTTP_X_P1_FIXTURE'] ?? null,
    'counter' => $counter,
    'extensions' => [
        'curl', 'fileinfo', 'gd', 'mbstring', 'mysqli', 'openssl',
        'pdo_mysql', 'pdo_sqlite', 'sqlite3', 'zip'
    ],
    'extensions_ok' => array_reduce(
        ['curl','fileinfo','gd','mbstring','mysqli','openssl','pdo_mysql','pdo_sqlite','sqlite3','zip'],
        fn($ok, $name) => $ok && extension_loaded($name), true
    ),
    'upload' => $upload ? [
        'name' => $upload['name'], 'error' => $upload['error'],
        'content' => file_get_contents($upload['tmp_name'])
    ] : null,
    'sqlite' => class_exists('PDO') && in_array('sqlite', PDO::getAvailableDrivers(), true)
        ? (new PDO('sqlite::memory:'))->query('SELECT 42')->fetchColumn() : null
], JSON_THROW_ON_ERROR);
"""


class Worker:
    def __init__(self, php, root, site, sessions, uploads):
        self.port = new_port()
        self.php, self.site = php, site
        self.log = root / f"worker-{self.port}.log"
        env = os.environ.copy()
        # Windows workers are independent php-cgi processes, not forked children.
        for key in ("PHP_FCGI_CHILDREN", "PHP_CLI_SERVER_WORKERS", "PHPRC", "PHP_INI_SCAN_DIR"):
            env.pop(key, None)
        env["PHP_INI_SCAN_DIR"] = ""
        env["FCGI_WEB_SERVER_ADDRS"] = HOST
        env["PHP_FCGI_MAX_REQUESTS"] = "1000"
        args = [str(php), "-c", str(php.parent / "rust-web-server.ini"),
                "-d", f"extension_dir={php.parent / 'ext'}",
                "-d", "cgi.fix_pathinfo=0", "-d", "display_errors=Off",
                "-d", "log_errors=On", "-d", f"error_log={self.log}",
                "-d", "session.save_handler=files", "-d", f"session.save_path={sessions}",
                "-d", f"upload_tmp_dir={uploads}", "-b", f"{HOST}:{self.port}"]
        self.started_at = time.monotonic()
        with self.log.open("ab") as log:
            self.proc = subprocess.Popen(args, cwd=site, env=env, stdin=subprocess.DEVNULL,
                                         stdout=log, stderr=log)
        self.pid = self.proc.pid
        try:
            self.wait_ready()
        except BaseException:
            self.print_diagnostics()
            self.close()
            raise

    def wait_ready(self):
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            check(self.proc.poll() is None, f"php-cgi failed to start: exit {self.proc.returncode}")
            try:
                with socket.create_connection((HOST, self.port), timeout=0.25):
                    pass
                break
            except OSError:
                time.sleep(0.1)
        else:
            raise AssertionError("php-cgi loopback listener did not start")
        # Check the OS-reported PID, not just that someone answered this port.
        entries = owned_tcp_entries(self.proc.pid, self.port)
        check(entries and set(entries) == {f"{HOST}:{self.port}"},
              f"unexpected worker-owned listener addresses: {entries}")
        self.startup_ms = (time.monotonic() - self.started_at) * 1000

    def request(self, query="", body=b"", cookie="", content_type=""):
        # A synthetic reverse-proxy mapping from public route to file with spaces.
        script = self.site / "route target.php"
        route = "/api/p1-save"
        params = {
            "GATEWAY_INTERFACE": "CGI/1.1", "REDIRECT_STATUS": "200",
            "SERVER_PROTOCOL": "HTTP/1.1", "SERVER_SOFTWARE": "p1-probe",
            "SERVER_NAME": "localhost", "SERVER_ADDR": HOST, "SERVER_PORT": "8080",
            "REMOTE_ADDR": HOST, "REMOTE_PORT": "43210",
            "DOCUMENT_ROOT": self.site, "SCRIPT_FILENAME": script,
            "SCRIPT_NAME": "/route target.php", "REQUEST_METHOD": "POST" if body else "GET",
            "REQUEST_URI": route + ("?" + query if query else ""), "QUERY_STRING": query,
            "HTTP_X_P1_FIXTURE": "forwarded request header",
        }
        if cookie:
            params["HTTP_COOKIE"] = cookie
        if body:
            params["CONTENT_TYPE"] = content_type or "application/x-www-form-urlencoded"
            params["CONTENT_LENGTH"] = str(len(body))
        status, headers, data = exchange(self.port, params, body)
        check(header_values(headers, "content-type") == ["application/json"], "wrong response Content-Type")
        result = json.loads(data)
        check(result["sapi"] == "cgi-fcgi" and result["version"].startswith("8.4."),
              "expected PHP 8.4 cgi-fcgi SAPI")
        check(result["pid"] == self.proc.pid, "response PID differs from launched worker")
        check(result["extensions_ok"] is True and result["sqlite"] == 42,
              "portable PHP extensions or SQLite query failed")
        check(result["method"] == params["REQUEST_METHOD"], "CGI method mismatch")
        check(result["request_uri"] == params["REQUEST_URI"], "CGI request URI mismatch")
        check(result["script_name"] == params["SCRIPT_NAME"], "CGI script name mismatch")
        check(Path(result["script_filename"]) == script, "CGI script path with spaces mismatch")
        check(result["header"] == params["HTTP_X_P1_FIXTURE"], "CGI forwarded header mismatch")
        cookies = header_values(headers, "set-cookie")
        check(any(c.startswith("p1_first=one;") for c in cookies) and
              any(c.startswith("p1_second=two;") for c in cookies),
              "duplicate Set-Cookie response fields were lost")
        return status, headers, result

    def print_diagnostics(self):
        # Only test-owned worker logs, never read the application's data directory.
        if self.log.is_file():
            with self.log.open("rb") as log:
                log.seek(max(0, self.log.stat().st_size - 2048))
                print(f"Worker {self.pid} diagnostics: {log.read().decode('utf-8', 'replace')}", flush=True)

    def close(self):
        # Always reap the process tree on failure and success; no detached shell.
        taskkill_ok = True
        if self.proc.poll() is None:
            try:
                result = subprocess.run(["taskkill.exe", "/PID", str(self.proc.pid), "/T", "/F"],
                                        capture_output=True, timeout=20)
                taskkill_ok = result.returncode == 0
            finally:
                if self.proc.poll() is None:
                    self.proc.kill()
                self.proc.wait(timeout=10)
        self.proc.wait(timeout=10)
        check(not owned_tcp_entries(self.proc.pid, self.port), "worker still owns a TCP endpoint")
        try:
            with socket.create_connection((HOST, self.port), timeout=0.25):
                raise AssertionError("loopback port still accepts connections after worker stop")
        except OSError:
            pass
        check(taskkill_ok, "taskkill process-tree cleanup failed (direct worker kill attempted)")

    def __enter__(self):
        return self

    def __exit__(self, typ, value, trace):
        if typ is not None:
            self.print_diagnostics()
        self.close()


def session_cookie(headers):
    cookies = [value.split(";", 1)[0] for value in header_values(headers, "set-cookie")
               if value.startswith("P1PROBE=")]
    check(len(cookies) == 1, "expected a single new session cookie")
    return cookies[0]


def run_rust_probe(executable, worker):
    script = worker.site / "rust_probe.php"
    script.write_text("<?php header('Content-Type: text/plain'); echo 'rust-fastcgi-probe';",
                      encoding="utf-8")
    subprocess.run([str(executable.resolve(strict=True)), "--tcp", f"{HOST}:{worker.port}",
                    "--script", str(script), "--document-root", str(worker.site)],
                   check=True, timeout=60)
    print("Rust-to-Windows-PHP FastCGI probe PASS", flush=True)


def run_probe(php, rust_probe=None):
    check(os.name == "nt", "real probe requires Windows; use --self-test on other hosts")
    php = php.resolve(strict=True)
    check(php.name.lower() == "php-cgi.exe", "expected portable php-cgi.exe")
    check((php.parent / "rust-web-server.ini").is_file(), "missing portable PHP ini")
    check((php.parent / "ext").is_dir(), "missing portable PHP extension directory")
    with tempfile.TemporaryDirectory(prefix="P1 FastCGI spaces ") as temporary:
        root = Path(temporary).resolve()
        site, sessions, uploads = [root / part for part in ("site root", "session files", "upload files")]
        for path in (site, sessions, uploads):
            path.mkdir()
        (site / "route target.php").write_text(FIXTURE, encoding="utf-8")
        with Worker(php, root, site, sessions, uploads) as a:
            status, headers, obj = a.request("route=hello+world", b"name=alpha%2Bbeta")
            check(status == 200 and obj["query"] == {"route": "hello world"} and
                  obj["form"] == {"name": "alpha+beta"} and obj["counter"] == 1,
                  "query or POST decoding/session start failed")
            cookie = session_cookie(headers)
            if rust_probe is not None:
                run_rust_probe(rust_probe, a)
            with Worker(php, root, site, sessions, uploads) as b:
                check(a.proc.pid != b.proc.pid, "workers must be independent processes")
                status, headers, obj = b.request("redirect=1", cookie=cookie)
                check(status == 302 and header_values(headers, "location") == ["/p1-next"] and
                      obj["counter"] == 2, "redirect or cross-worker session failed")
                startup_b = b.startup_ms
                rss_a, rss_b = working_set(a.proc.pid), working_set(b.proc.pid)
            # Worker b is stopped, a remains running, new independent worker resumes the session.
            with Worker(php, root, site, sessions, uploads) as restarted:
                boundary = "p1-probe-boundary"
                upload_body = (f"--{boundary}\r\n"
                               'Content-Disposition: form-data; name="fixture"; filename="sample.txt"\r\n'
                               "Content-Type: text/plain\r\n\r\n"
                               f"synthetic upload\r\n--{boundary}--\r\n").encode("ascii")
                status, _, obj = restarted.request("upload=1", upload_body, cookie,
                                                   f"multipart/form-data; boundary={boundary}")
                check(status == 200 and obj["counter"] == 3 and
                      obj["upload"] == {"name": "sample.txt", "error": 0, "content": "synthetic upload"},
                      "session after worker replacement or multipart upload failed")
                latencies = []
                for i in range(20):
                    start = time.monotonic()
                    status, _, obj = (a if i % 2 == 0 else restarted).request("bench=1", cookie=cookie)
                    check(status == 200 and obj["counter"] == i + 4, "benchmark session persistence failed")
                    latencies.append((time.monotonic() - start) * 1000)
                status, other_headers, other_obj = a.request("independent_session=1")
                other_cookie = session_cookie(other_headers)
                check(status == 200 and other_obj["counter"] == 1 and other_cookie != cookie,
                      "independent session state was not isolated")
                status, _, old_obj = restarted.request("original_session=1", cookie=cookie)
                check(status == 200 and old_obj["counter"] == 24, "original session state was not retained")
                ordered = sorted(latencies)
                metrics = {
                    "windows_fastcgi_probe": "PASS",
                    "php_version": obj["version"],
                    "worker_start_and_listener_verification_ms": [round(v, 2) for v in
                        (a.startup_ms, startup_b, restarted.startup_ms)],
                    "warm_worker_working_set_bytes": [rss_a, rss_b],
                    "20_sequential_request_latency_p50_ms": round((ordered[9] + ordered[10]) / 2, 2),
                    "20_sequential_request_latency_p95_ms": round(ordered[math.ceil(.95 * len(ordered)) - 1], 2),
                    "php_cgi_exe_bytes": php.stat().st_size,
                    "portable_php_directory_bytes": sum(p.stat().st_size for p in php.parent.rglob("*") if p.is_file()),
                }
        # Both workers have exited; session data survived in test-owned files.
        check(sum(1 for path in sessions.iterdir() if path.is_file()) >= 2,
              "two independent shared on-disk PHP sessions missing")
    print(json.dumps(metrics, indent=2), flush=True)
    print("Windows FastCGI probe cleanup PASS")


class SelfTest(unittest.TestCase):
    def test_parameter_lengths(self):
        self.assertEqual(param_bytes({"A": "B"}), b"\x01\x01AB")
        self.assertEqual(param_bytes({"A": "x" * 128})[:6], b"\x01\x80\x00\x00\x80A")

    def test_chunking_and_padding(self):
        wire = stream_records(STDIN, b"x" * 65536)
        self.assertEqual(HEADER.unpack(wire[:8]), (1, STDIN, 1, 65535, 1, 0))
        self.assertEqual(HEADER.unpack(wire[65544:65552]), (1, STDIN, 1, 1, 7, 0))
        self.assertEqual(wire[-8:], record(STDIN))

    def test_response_and_duplicate_cookies(self):
        payload = (b"Status: 302 Found\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n"
                   b"Location: /next\r\n\r\nhello")
        with contextlib.ExitStack() as stack:
            sender, receiver = socket.socketpair()
            stack.enter_context(sender)
            stack.enter_context(receiver)
            sender.sendall(record(STDOUT, payload[:7]) + record(STDOUT, payload[7:]) +
                           record(STDOUT) + record(END, struct.pack("!IB3x", 0, 0)))
            result = parse_cgi(read_response(receiver))
        self.assertEqual(result[0], 302)
        self.assertEqual(header_values(result[1], "set-cookie"), ["a=1", "b=2"])
        self.assertEqual(result[2], b"hello")

    def test_truncated_record_rejected(self):
        with contextlib.ExitStack() as stack:
            sender, receiver = socket.socketpair()
            stack.enter_context(sender)
            stack.enter_context(receiver)
            sender.sendall(record(STDOUT, b"test")[:9])
            sender.shutdown(socket.SHUT_WR)
            with self.assertRaisesRegex(AssertionError, "prematurely"):
                read_response(receiver)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--php-cgi", type=Path, help="packaged PHP 8.4 php-cgi.exe (Windows)")
    group.add_argument("--self-test", action="store_true", help="portable client tests, not PHP validation")
    parser.add_argument("--rust-probe", type=Path, help="optional compiled Rust integration probe")
    args = parser.parse_args()
    if args.self_test:
        if args.rust_probe is not None:
            parser.error("--rust-probe needs --php-cgi")
        result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(SelfTest))
        raise SystemExit(not result.wasSuccessful())
    run_probe(args.php_cgi, args.rust_probe)


if __name__ == "__main__":
    main()
