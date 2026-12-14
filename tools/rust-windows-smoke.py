"""Run a disposable PHP site through the Rust Windows launcher."""

import http.cookiejar
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import HTTPCookieProcessor, Request, build_opener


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
        with subprocess.Popen(command, stdin=subprocess.PIPE) as server:
            try:
                deadline = time.monotonic() + 10
                while True:
                    if server.poll() is not None:
                        raise RuntimeError(f"Launcher exited early with code {server.returncode}")
                    try:
                        with browser.open(address, timeout=1) as response:
                            assert response.read() == b"sign-in"
                        break
                    except HTTPError:
                        raise
                    except URLError:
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
            finally:
                if server.poll() is None:
                    server.communicate(b"\n", timeout=10)
            assert server.returncode == 0
        with socket.socket() as probe:
            probe.settimeout(1)
            assert probe.connect_ex(("127.0.0.1", port)) != 0


if __name__ == "__main__":
    main()
