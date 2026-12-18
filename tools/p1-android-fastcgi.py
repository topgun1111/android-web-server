"""P1.0 only: FastCGI feasibility against a disposable Advanced Android emulator.

Run after tools/smoke.py on the P1 debug-only x86_64 rootfs candidate. No release APK,
production routing/service, Stable/Legacy, user site, tunnel, or credentials are touched.
The Python client sends binary FastCGI through Android's native toybox nc -U (run-as
same Advanced uid) to an app-private Unix socket created inside the bundled PRoot.
"""
import argparse
import concurrent.futures
import json
import re
import secrets
import shlex
import struct
import subprocess
import tempfile
import time
from pathlib import Path, PurePosixPath

PACKAGE = "dev.localweb.server.rust.advanced"
SCRIPT = "/site/nested space/endpoint.php"
RUST_FIXTURE = "<?php header('Content-Type: text/plain'); echo 'rust-fastcgi-probe';"
FIXTURE = r"""<?php
header('Content-Type: application/json');
if (isset($_GET['ready'])) {
    echo json_encode(['ready' => true]);
    exit;
}
if (isset($_GET['work'])) {
    usleep(900000);
    echo json_encode(['pid' => getmypid(), 'work' => true]);
    exit;
}
if (isset($_GET['site'])) {
    session_save_path('/site/data/sessions');
}
session_start();
$_SESSION['counter'] = 1 + ($_SESSION['counter'] ?? 0);
$counter = $_SESSION['counter'];
session_write_close();
file_put_contents('/site/written.txt', 'written-through-guest-path');
echo json_encode([
    'sapi' => PHP_SAPI, 'script' => __FILE__, 'document_root' => $_SERVER['DOCUMENT_ROOT'],
    'counter' => $counter, 'session_path' => session_save_path(),
    'posted' => $_POST['value'] ?? null,
    'pid' => getmypid(),
]);
"""
SEED = r"""<?php
session_id($argv[1]);
session_start();
$_SESSION['counter'] = 40;
session_write_close();
echo 'seeded';
"""
FPM_CONFIG = """[global]
daemonize = no
; Inside PRoot, reopening /proc/self/fd/2 (an app-owned pipe) is denied on Android.
error_log = {error_log}
[probe]
; Fake guest root via the application's existing PRoot -0, not Android root.
user = root
group = root
listen = {socket}
listen.mode = 0600
listen.backlog = 8
pm = static
pm.max_children = 2
pm.max_requests = 30
request_terminate_timeout = 15s
catch_workers_output = yes
clear_env = yes
security.limit_extensions = .php
php_admin_flag[display_errors] = off
php_value[session.save_path] = /tmp/sessions
"""


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def adb(command, *, data=None, check=True, timeout=30):
    """No PTY: required for binary FastCGI records, no newline mangling."""
    result = subprocess.run(["adb", "shell", "-T", command], input=data, capture_output=True,
                            check=False, timeout=timeout)
    if check and result.returncode != 0:
        # Hata nedenini CI günlüğünde göster (yalnızca sentetik test verisi; sınırlı uzunluk).
        def tail(raw):
            return raw.decode("utf-8", errors="replace")[-2000:].strip() or "<empty>"
        print(f"adb command failed with exit {result.returncode}\n"
              f"stdout: {tail(result.stdout)}\nstderr: {tail(result.stderr)}", flush=True)
        result.check_returncode()
    return result


def run_as(*args, data=None, check=True, timeout=30):
    return adb(shlex.join(["run-as", PACKAGE, *args]), data=data, check=check, timeout=timeout)


def stdout(result):
    return result.stdout.decode("utf-8", errors="strict").strip()


def write(path, source):
    run_as("tee", path, data=source.encode())


def record(kind, data=b""):
    padding = (-len(data)) % 8
    return struct.pack("!BBHHBB", 1, kind, 1, len(data), padding, 0) + data + b"\0" * padding


def length(value):
    return bytes([value]) if value < 128 else struct.pack("!I", value | 0x80000000)


def request_records(params, body=b""):
    pairs = b"".join(length(len(k)) + length(len(v)) + k + v
                     for key, value in params.items() for k, v in [(key.encode(), value.encode())])
    # FCGI_RESPONDER, no keep-connection flag. No multiplexing across requests.
    return (record(1, struct.pack("!HB5x", 1, 0))
            + b"".join(record(4, pairs[i:i+65535]) for i in range(0, len(pairs), 65535)) + record(4)
            + b"".join(record(5, body[i:i+65535]) for i in range(0, len(body), 65535)) + record(5))


def parse_response(wire, *, allow_missing_script=False):
    output = bytearray()
    errors = bytearray()
    saw_end = False
    cursor = 0
    while cursor < len(wire):
        require(cursor + 8 <= len(wire), "Truncated FastCGI header")
        version, kind, req, size, padding, _ = struct.unpack_from("!BBHHBB", wire, cursor)
        cursor += 8
        require(version == 1 and req == 1, "Unexpected FastCGI header")
        require(not saw_end and cursor + size + padding <= len(wire), "Malformed FastCGI response")
        data = wire[cursor:cursor+size]
        cursor += size + padding
        if kind == 6:
            output.extend(data)
        elif kind == 7:
            errors.extend(data)
        elif kind == 3:
            require(size == 8 and struct.unpack("!IB3x", data) == (0, 0), "FastCGI request failed")
            saw_end = True
        else:
            raise AssertionError(f"Unexpected FastCGI record type {kind}")
    require(saw_end, "No FCGI_END_REQUEST")
    headers, sep, body = bytes(output).partition(b"\r\n\r\n")
    require(bool(sep), "Missing CGI response headers")
    status, fields = 200, {}
    for line in headers.split(b"\r\n"):
        key, sep, value = line.partition(b":")
        require(bool(sep), "Invalid CGI header")
        key, value = key.decode("ascii").lower(), value.decode("latin-1").strip()
        if key == "status":
            status = int(value.split()[0])
        else:
            fields[key] = value
    if errors:
        # FPM sends an expected diagnostic for a deliberately unmapped script.
        require(allow_missing_script and status == 404 and b"Primary script unknown" in errors,
                f"PHP FastCGI reported {len(errors)} error bytes")
    return status, fields, body


def ps_group(group):
    rows = []
    result = adb("ps -A -o PID,PGID,NAME")
    for line in stdout(result).splitlines()[1:]:
        items = line.split(maxsplit=2)
        if len(items) == 3 and items[0].isdigit() and items[1] == str(group):
            rows.append((int(items[0]), items[2]))
    return rows


def measure(group, label):
    """Total RSS counts shared pages repeatedly; useful for an upper-bound, not PSS."""
    rows = []
    result = adb("ps -A -o PID,PGID,RSS,TIME,NAME", check=False)
    require(result.returncode == 0, "Emulator cannot sample process RSS/CPU statistics")
    rss_kib = 0
    for line in stdout(result).splitlines()[1:]:
        fields = line.split(maxsplit=4)
        if len(fields) == 5 and fields[0].isdigit() and fields[1] == str(group):
            require(fields[2].isdigit(), "Missing numeric RSS sample")
            rss_kib += int(fields[2])
            rows.append((fields[4], int(fields[2]), fields[3]))
    require(bool(rows), "No processes found for memory/CPU sample")
    print(f"P1 {label}: {len(rows)} processes; summed RSS={rss_kib} KiB (shared pages counted repeatedly); "
          f"per process (name, RSS KiB, accumulated CPU time)={rows}", flush=True)


class Probe:
    def __init__(self):
        self.token = secrets.token_hex(5)
        # Use the debug app's real private root and installed native libraries.
        self.home = stdout(run_as("pwd"))
        require(self.home in {f"/data/data/{PACKAGE}", f"/data/user/0/{PACKAGE}"}, "Unexpected Advanced app home")
        self.root = self.home + "/files/runtime-1"
        self.site = self.home + "/files/p1-site-" + self.token
        self.guest_work = "/tmp/p1-" + self.token
        self.work = self.root + self.guest_work
        self.guest_socket = self.guest_work + "/f.sock"
        self.sock = self.root + self.guest_socket
        require(len(self.sock.encode()) < 108, "Unix socket pathname is too long")
        self.session_dir = self.work + "/sessions"
        self.seed_id = "p1seed" + secrets.token_hex(10)
        package_path = stdout(adb(shlex.join(["pm", "path", PACKAGE]))).splitlines()[0]
        require(package_path.startswith("package:/data/app/") and package_path.endswith("/base.apk"),
                "Unexpected Advanced APK path")
        self.libs = str(PurePosixPath(package_path.removeprefix("package:")).parent / "lib/x86_64")
        require(stdout(adb("getprop ro.product.cpu.abi")) == "x86_64", "P1 candidate requires x86_64 emulator")
        require(stdout(adb("getprop ro.kernel.qemu")) == "1" or stdout(adb("getprop ro.boot.qemu")) == "1",
                "Refusing to run on a non-emulator Android device")
        for path in ("libproot.so", "libproot-loader.so", "libwebserver_runner.so"):
            run_as("test", "-x", self.libs + "/" + path)
        run_as("test", "-f", self.root + "/.ready")
        run_as("test", "-x", self.root + "/usr/sbin/php-fpm84")
        run_as("test", "-x", self.root + "/usr/bin/php84")
        self.env = ["env", "PROOT_LOADER=" + self.libs + "/libproot-loader.so",
                    "PROOT_TMP_DIR=" + self.home + "/cache", "PROOT_NO_SECCOMP=1"]
        self.proot = [self.libs + "/libproot.so", "-0", "--kill-on-exit", "-r", self.root, "-w", "/site",
                      "-b", "/dev", "-b", "/proc", "-b", self.site + ":/site",
                      "-b", self.session_dir + ":/tmp/sessions"]
        self.proc = None
        self.log = None
        self.group = None

    def measure_cli_baseline(self):
        # smoke.py leaves the Advanced CLI server running. Identify only our
        # own UID; Android ps may abbreviate argv[0] or use a different alias
        # for nativeLibraryDir. Sampling is diagnostic, not FPM readiness.
        uid = stdout(run_as("id", "-u"))
        result = adb("ps -A -o PID,PGID,UID,NAME", check=False)
        groups = set()
        if result.returncode == 0:
            for line in stdout(result).splitlines()[1:]:
                fields = line.split(maxsplit=3)
                if len(fields) != 4 or fields[2] != uid or not fields[1].isdigit():
                    continue
                # Linux task names are often truncated to 15 bytes.
                name = PurePosixPath(fields[3]).name
                if name in {"libwebserver_runner.so", "libwebserver_ru"}:
                    groups.add(int(fields[1]))
        if len(groups) == 1:
            measure(groups.pop(), "existing idle Advanced CLI baseline")
        else:
            # Do not prevent the actual FPM test solely because ps formatting
            # differs. Explicitly report missing baseline, not a zero sample.
            print(f"P1 CLI baseline RSS unavailable: found {len(groups)} uniquely owned runner groups; "
                  "FPM RSS/CPU sample and functional tests continue", flush=True)

    def prepare(self):
        # Distinct random directories; do not use the real site or session directory.
        run_as("mkdir", "-p", self.site + "/nested space", self.site + "/data/sessions", self.session_dir)
        run_as("chmod", "700", self.work, self.site, self.session_dir, self.site + "/data/sessions")
        write(self.site + "/nested space/endpoint.php", FIXTURE)
        write(self.site + "/seed.php", SEED)
        write(self.site + "/rust_probe.php", RUST_FIXTURE)
        write(self.work + "/fpm.conf", FPM_CONFIG.format(socket=self.guest_socket, error_log=self.guest_work + "/fpm-error.log"))
        # nativeLibraryDir can contain "==" (e.g. /data/app/~~abc==/...); toybox env
        # would read such a path as NAME=VALUE. Exec it through sh like production does.
        result = run_as(*self.env, "/system/bin/sh", "-c", 'exec "$@"', "p1-seed", *self.proot, "/usr/bin/php84", "-d", "display_errors=0", "-d",
                        "session.save_path=/tmp/sessions", "/site/seed.php", self.seed_id)
        require(stdout(result) == "seeded", "Existing PHP CLI runtime did not seed synthetic session")
        run_as("test", "-f", self.session_dir + "/sess_" + self.seed_id)
        print("P1 PHP CLI seeded an existing-session fixture through the production guest path", flush=True)

    def request(self, *, filename=SCRIPT, query="", cookie=None, body=b"", allow_missing_script=False):
        params = {"GATEWAY_INTERFACE": "CGI/1.1", "SERVER_PROTOCOL": "HTTP/1.1", "SERVER_SOFTWARE": "p1-probe",
                  "REQUEST_METHOD": "POST" if body else "GET", "SCRIPT_FILENAME": filename,
                  "SCRIPT_NAME": "/nested%20space/endpoint.php", "DOCUMENT_ROOT": "/site",
                  "REQUEST_URI": "/nested%20space/endpoint.php" + ("?" + query if query else ""),
                  "QUERY_STRING": query, "SERVER_NAME": "localhost", "SERVER_ADDR": "127.0.0.1",
                  "SERVER_PORT": "8090", "REMOTE_ADDR": "127.0.0.1", "REDIRECT_STATUS": "200"}
        if cookie:
            params["HTTP_COOKIE"] = cookie
        if body:
            params["CONTENT_TYPE"] = "application/x-www-form-urlencoded"
            params["CONTENT_LENGTH"] = str(len(body))
        r = run_as("/system/bin/toybox", "nc", "-w", "3", "-W", "10", "-U", self.sock,
                   data=request_records(params, body), check=False, timeout=18)
        require(r.returncode == 0, f"Native Unix socket client failed (exit {r.returncode}): "
                + r.stderr.decode("utf-8", errors="replace")[-200:])
        return parse_response(r.stdout, allow_missing_script=allow_missing_script)

    def read_group(self):
        if self.log is not None and self.group is None:
            match = re.search(rb"(?m)^P1_GROUP=([0-9]+)\r?$", Path(self.log.name).read_bytes())
            if match:
                self.group = int(match.group(1))
                require(self.group > 1, "Invalid process group marker")
        return self.group

    def start(self):
        require(self.proc is None, "Previous FPM launch still active")
        self.log = tempfile.NamedTemporaryFile()
        command = [*self.env, "/system/bin/toybox", "setsid", "/system/bin/sh", "-c",
                   "printf 'P1_GROUP=%s\\n' \"$$\"; exec \"$@\"", "p1-fpm", self.libs + "/libwebserver_runner.so",
                   *self.proot, "/usr/sbin/php-fpm84", "-F", "-R", "-y", self.guest_work + "/fpm.conf"]
        start = time.monotonic()
        self.proc = subprocess.Popen(["adb", "shell", "-T", shlex.join(["run-as", PACKAGE, *command])],
                                     stdin=subprocess.DEVNULL, stdout=self.log, stderr=subprocess.STDOUT)
        deadline = start + 35
        last_error = "socket not ready"
        while time.monotonic() < deadline:
            self.read_group()
            if self.proc.poll() is not None:
                raise AssertionError("PHP-FPM process exited before readiness")
            if self.group and run_as("test", "-S", self.sock, check=False).returncode == 0:
                # Probe via actual FastCGI, not socket-file presence or log message alone.
                try:
                    status, _, body = self.request(query="ready=1")
                    if status == 200 and json.loads(body)["ready"] is True:
                        break
                except (AssertionError, OSError, ValueError, subprocess.TimeoutExpired) as error:
                    last_error = str(error)
            time.sleep(0.2)
        else:
            raise AssertionError(f"PHP-FPM did not become FastCGI-ready within 35s: {last_error}")
        require(b"AWS_RUST_RUNNER=started" in Path(self.log.name).read_bytes(), "Bundled Rust process runner was not used")
        require(stdout(run_as("stat", "-c", "%a", self.sock)) == "600", "Private socket mode is not 0600")
        uid = stdout(run_as("id", "-u"))
        require(uid != "0" and stdout(run_as("stat", "-c", "%u", self.sock)) == uid,
                "Unix socket not owned by non-root Advanced app uid")
        require(adb(shlex.join(["test", "-S", self.sock]), check=False).returncode != 0,
                "Socket accessible from ordinary adb shell uid")
        print(f"P1 PHP-FPM ready via app-private Unix socket in {(time.monotonic() - start)*1000:.0f} ms", flush=True)
        measure(self.group, "idle PHP-FPM pool")

    def stop(self):
        if self.proc is None:
            return
        try:
            self.read_group()
            if self.group is not None:
                # Same kill-the-group lifecycle as current WebService. Never kill by name or package.
                if ps_group(self.group):
                    run_as("/system/bin/toybox", "kill", "-KILL", "--", "-" + str(self.group), check=False)
                deadline = time.monotonic() + 10
                while ps_group(self.group) and time.monotonic() < deadline:
                    time.sleep(0.2)
                require(not ps_group(self.group), "Owned P1 process group leaked after shutdown")
                print("P1 owned Rust runner/PRoot/FPM group fully stopped", flush=True)
            else:
                require(self.proc.poll() is not None, "FPM launcher alive without verifiable group marker")
        finally:
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
            tail = Path(self.log.name).read_bytes().decode("utf-8", errors="replace")[-2000:]
            print("P1 FPM launcher diagnostics (synthetic fixture):\n" + tail, flush=True)
            fpm_log = run_as("tail", "-c", "2000", self.work + "/fpm-error.log", check=False)
            if fpm_log.returncode == 0 and fpm_log.stdout.strip():
                print("P1 PHP-FPM error log (synthetic fixture):\n" + fpm_log.stdout.decode("utf-8", errors="replace"),
                      flush=True)
            self.log.close()
            self.group = self.proc = self.log = None
        # SIGKILL can leave a socket inode; remove only this private probe inode after verifying no live process.
        run_as("rm", "-f", self.sock)
        require(run_as("test", "-e", self.sock, check=False).returncode != 0, "P1 stale socket was not cleaned")

    def cleanup(self):
        self.stop()
        run_as("rm", "-rf", self.site, self.work)

    def check_rust(self, name):
        name = PurePosixPath(name).name
        require(re.fullmatch(r"libp1_[A-Za-z0-9_]+\.so", name) is not None, "Unexpected P1 Rust probe library name")
        path = self.libs + "/" + name
        run_as("test", "-x", path)
        result = run_as(path, "--unix", self.sock, "--script", "/site/rust_probe.php", "--document-root", "/site")
        require(b"rust-fastcgi-probe" in result.stdout, "Native Rust probe did not receive expected fixture")
        print("P1 native Android Rust FastCGI client returned the expected fixture", flush=True)


def check_json(response):
    status, _, body = response
    require(status == 200, f"Synthetic fixture returned unexpected CGI status {status}")
    data = json.loads(body)
    require(data.get("sapi") == "fpm-fcgi" and data.get("script") == SCRIPT and data.get("document_root") == "/site",
            "Incorrect guest script/document-root mapping")
    return data


def check_session(probe, counter, cookie, **kwargs):
    data = check_json(probe.request(cookie=cookie, **kwargs))
    require(data["counter"] == counter, "Persisted session counter mismatch")
    return data


def self_test():
    require(length(127) == b"\x7f" and length(128) == b"\x80\x00\x00\x80", "FastCGI length encoding")
    wire = request_records({"SCRIPT_FILENAME": "/site/a.php"})
    require(wire.startswith(record(1, struct.pack("!HB5x", 1, 0))) and wire.endswith(record(5)), "Request framing")
    response = record(6, b"Status: 201 Created\r\nContent-Type: text/plain\r\n\r\nabc") + record(6) + record(3, b"\0" * 8)
    require(parse_response(response) == (201, {"content-type": "text/plain"}, b"abc"), "Response parsing")
    for invalid in (response[:-1], response + record(6), record(6, b"abc")):
        try:
            parse_response(invalid)
        except AssertionError:
            pass
        else:
            raise AssertionError("Malformed response accepted")
    print("P1 FastCGI protocol helper self-test passed (no Android proof)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--self-test", action="store_true")
    modes.add_argument("--after-smoke", action="store_true", help="Run ONLY on discarded Advanced debug emulator")
    parser.add_argument("--rust-probe", help="Optional native probe filename packaged in x86_64 JNI libs")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    print("P1 Android FPM isolated debug-emulator probe starting", flush=True)
    probe = Probe()
    try:
        probe.measure_cli_baseline()
        probe.prepare()
        probe.start()
        if args.rust_probe:
            probe.check_rust(args.rust_probe)
        default_cookie = "PHPSESSID=" + probe.seed_id
        require(check_session(probe, 41, default_cookie)["session_path"] == "/tmp/sessions",
                "Current CLI default session path did not carry across to FPM")
        posted = check_session(probe, 42, default_cookie, body=b"value=hello%2Bworld")
        require(posted["posted"] == "hello+world", "POST content did not arrive via FastCGI STDIN")
        require(stdout(run_as("cat", probe.site + "/written.txt")) == "written-through-guest-path", "Guest site write not mapped to host")
        # A host path must not be mistaken for a guest filename. Never send a real user-site path.
        status, _, _ = probe.request(filename=probe.site + "/nested space/endpoint.php", allow_missing_script=True)
        require(status == 404, "Host absolute script path unexpectedly executed inside PRoot")
        status, headers, body = probe.request(query="site=1")
        require(status == 200 and json.loads(body)["counter"] == 1, "Site-specific session did not start")
        site_cookie = headers["set-cookie"].split(";", 1)[0]
        require(site_cookie.startswith("PHPSESSID="), "Expected synthetic site session cookie")
        require(check_session(probe, 2, site_cookie, query="site=1")["session_path"] == "/site/data/sessions",
                "Site-specific session path did not override default")
        start = time.monotonic()
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            results = [future.result() for future in [pool.submit(probe.request, query="work=1") for _ in range(4)]]
        elapsed = time.monotonic() - start
        workers = {json.loads(body)["pid"] for status, _, body in results if status == 200}
        require(all(status == 200 for status, _, _ in results) and len(workers) == 2,
                "Four overlapping requests were not handled by the configured two FPM workers")
        print(f"P1 four overlapping PHP requests served by two workers in {elapsed*1000:.0f} ms", flush=True)
        measure(probe.group, "after concurrent load")
        probe.stop()
        probe.start()
        check_session(probe, 43, default_cookie)
        check_session(probe, 3, site_cookie, query="site=1")
        print("P1 PHP-FPM passed path mapping, POST, prior CLI session, site session, bounded concurrency and restart", flush=True)
    finally:
        probe.cleanup()
    print("P1 Android FastCGI feasibility probe passed", flush=True)


if __name__ == "__main__":
    main()
