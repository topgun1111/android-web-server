"""Run a disposable PHP site through the Rust Windows launcher."""

import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


def main():
    executable = Path("target/debug/web-server-windows.exe").resolve()
    php = shutil.which("php")
    if php is None:
        raise RuntimeError("PHP must be on PATH")

    with tempfile.TemporaryDirectory(prefix="rust web server ") as temp:
        root = Path(temp)
        router = root / "router.php"
        router.write_text("<?php echo 'rust-engine-smoke';", encoding="utf-8")
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]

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
                        with urlopen(f"http://127.0.0.1:{port}/", timeout=1) as response:
                            assert response.read() == b"rust-engine-smoke"
                        break
                    except URLError:
                        if time.monotonic() >= deadline:
                            raise
                        time.sleep(0.1)
            finally:
                if server.poll() is None:
                    server.communicate(b"\n", timeout=10)
            assert server.returncode == 0
        with socket.socket() as probe:
            probe.settimeout(1)
            assert probe.connect_ex(("127.0.0.1", port)) != 0


if __name__ == "__main__":
    main()
