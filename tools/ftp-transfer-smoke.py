import hashlib
import json
import subprocess
import tempfile
import threading
import zipfile
from pathlib import Path

from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler
from pyftpdlib.servers import FTPServer


def key(values):
    encoded = json.dumps(values, separators=(",", ":")).replace("/", r"\/")
    return hashlib.sha256(encoded.encode()).hexdigest()


with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    remote = root / "remote"
    htdocs = remote / "htdocs"
    (htdocs / "nested").mkdir(parents=True)
    sample = bytes(range(256)) * 512
    (htdocs / "index.php").write_bytes(sample)
    (htdocs / ".htaccess").write_text("DirectoryIndex index.php")
    (htdocs / "nested" / "hello world.txt").write_text("hello")
    auth = DummyAuthorizer()
    auth.add_user("test", "fixture", str(remote), perm="elr")
    offsets = []

    class Handler(FTPHandler):
        authorizer = auth

        def ftp_REST(self, position):
            offsets.append(int(position))
            return super().ftp_REST(position)

    server = FTPServer(("127.0.0.1", 0), Handler)
    port = server.socket.getsockname()[1]
    worker = threading.Thread(target=server.serve_forever, kwargs={"handle_exit": False}, daemon=True)
    worker.start()
    ftp_host = "ftp-fixture.invalid"
    config = dict(host=ftp_host, resolved=["127.0.0.1"], port=port, user="test", password="fixture", tls=False,
                  folder="/", work=str(root / "work"), selected=["htdocs"])

    def run(mode, **overrides):
        settings = config | dict(mode=mode) | overrides
        result = subprocess.run(
            ["php", "app/src/main/assets/ftp-transfer.php"],
            input=json.dumps(settings) + "\n", text=True, capture_output=True, timeout=60,
        )
        assert result.returncode == 0, (result.stdout, result.stderr)
        return json.loads(result.stdout.splitlines()[-1])

    try:
        assert run("list")["items"][0]["name"] == "htdocs"
        index = next(item for item in run("list", folder="/htdocs")["items"] if item["name"] == "index.php")
        spool = root / "work" / key([ftp_host, port, "test", False, "/", ["htdocs"]])
        spool.mkdir(parents=True)
        prefix = 8192
        (spool / (key(["/htdocs/index.php", index["size"], index["modified"]]) + ".part")).write_bytes(sample[:prefix])
        archive = root / "website.zip"
        pause = root / "pause"
        pause.touch()
        assert run("zip", target=str(archive), pause=str(pause))["paused"]
        assert not archive.exists()
        assert any(spool.glob("*.part"))
        pause.unlink()
        assert run("zip", target=str(archive), pause=str(pause))["ok"]
        assert prefix in offsets, offsets
        with zipfile.ZipFile(archive) as saved:
            assert saved.testzip() is None
            assert saved.read("htdocs/index.php") == sample
            assert saved.read("htdocs/.htaccess") == b"DirectoryIndex index.php"
            assert saved.read("htdocs/nested/hello world.txt") == b"hello"
        site = root / "site"
        backup = root / "site.ftp-recovery"
        backup.mkdir()
        (backup / "keep.txt").write_text("keep")
        assert run("copy", target=str(site))["ok"]
        assert (site / "keep.txt").read_text() == "keep"
        assert (site / "index.php").read_bytes() == sample
        assert not backup.exists()
        (site / "index.php").write_bytes(b"local")
        conflicts = run("copy", target=str(site))
        assert conflicts == {"conflicts": 3, "identical": 2}, conflicts
        assert (site / "index.php").read_bytes() == b"local"
        assert run("copy", target=str(site), conflict="skip")["ok"]
        assert (site / "index.php").read_bytes() == b"local"
        assert run("copy", target=str(site), conflict="both")["ok"]
        assert (site / "index (FTP 1).php").read_bytes() == sample
        assert (site / "index.php").read_bytes() == b"local"
        assert run("copy", target=str(site), conflict="replace")["ok"]
        assert (site / "index.php").read_bytes() == sample
    finally:
        server.close_all()
