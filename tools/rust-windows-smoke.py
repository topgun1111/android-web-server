"""Run a disposable PHP site through the Rust Windows launcher."""

import http.cookiejar
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import HTTPCookieProcessor, Request, build_opener


def main():
    executable = Path("target/debug/web-server-windows.exe").resolve()
    php = shutil.which("php")
    if php is None:
        raise RuntimeError("PHP must be on PATH")

    with tempfile.TemporaryDirectory(prefix="rust web server ") as temp:
        root = Path(temp)
        router = root / "router.php"
        router.write_text(
            "<?php\n"
            "session_save_path(__DIR__);\n"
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
        with subprocess.Popen(
            [str(executable), php, str(root), str(router), str(port)],
            stdin=subprocess.PIPE,
        ) as server:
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
                with browser.open(Request(address, data=b"fixture=1"), timeout=2) as response:
                    assert response.read() == b"signed-in"
                with browser.open(address, timeout=2) as response:
                    assert response.read() == b"signed-in"
                with build_opener().open(address, timeout=2) as response:
                    assert response.read() == b"sign-in"
            finally:
                if server.poll() is None:
                    server.communicate(b"\n", timeout=10)
            assert server.returncode == 0
        with socket.socket() as probe:
            probe.settimeout(1)
            assert probe.connect_ex(("127.0.0.1", port)) != 0


if __name__ == "__main__":
    main()
