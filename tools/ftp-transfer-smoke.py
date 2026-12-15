import hashlib
import os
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
    downloads = []

    class Handler(FTPHandler):
        authorizer = auth

        def ftp_RETR(self, file):
            downloads.append(Path(file).name)
            return super().ftp_RETR(file)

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
        downloads.clear()
        unchanged = run("copy", target=str(site), changes=True)
        assert unchanged["unchanged"] == 3 and unchanged["files"] == 0, unchanged
        assert downloads == [], downloads

        remote_index = htdocs / "index.php"
        old_time = remote_index.stat().st_mtime
        replacement = b"x" * len(sample)
        remote_index.write_bytes(replacement)
        os.utime(remote_index, (old_time + 120, old_time + 120))
        preview = run("copy", target=str(site), changes=True, sync=True, scan=True, selected=[])
        assert preview["changed"] == 1 and "/htdocs/index.php" in preview["summary"], preview
        assert "İçeriği doğrulanacak dosya" in preview["summary"] and "bayt" in preview["summary"], preview
        assert str(site / "index.php").replace("\\", "/") in preview["summary"], preview
        assert downloads == [], downloads
        assert (site / "index.php").read_bytes() == sample
        receipt = run("copy", target=str(site), changes=True, conflict="replace",
                      review=preview["review"], sync=True, selected=[])
        assert receipt["unchanged"] == 2 and receipt["files"] == 1, receipt
        assert receipt["remoteFiles"] == 3 and receipt["localFiles"] > receipt["remoteFiles"], receipt
        assert downloads == ["index.php"], downloads
        assert (site / "index.php").read_bytes() == replacement
        # A site copied outside the app has no FTP comparison record yet.
        import shutil
        external = root / "external"
        shutil.copytree(htdocs, external)
        original_timestamp = (external / "index.php").stat().st_mtime_ns
        downloads.clear()
        first = run("copy", target=str(external), changes=True, sync=True, scan=True, selected=[])
        assert first["changed"] == 3 and "3 içerik doğrulaması" in first["summary"], first
        assert downloads == [], downloads
        checked = run("copy", target=str(external), changes=True, sync=True, conflict="replace",
                      selected=[], review=first["review"])
        assert checked["files"] == 0 and checked["unchanged"] == 3, checked
        assert (external / "index.php").stat().st_mtime_ns == original_timestamp
        downloads.clear()
        repeated = run("copy", target=str(external), changes=True, sync=True, selected=[])
        assert repeated["files"] == 0 and downloads == [], repeated
        no_changes = run("copy", target=str(external), changes=True, sync=True, selected=[], scan=True)
        assert "Uzak kaynakta taranan dosya: 3" in no_changes["summary"], no_changes
        assert "Yerel site klasöründeki dosya: 3" in no_changes["summary"], no_changes
    finally:
        server.close_all()

tree_test = r'''
require 'app/src/main/assets/ftp-transfer.php';
$sha = str_repeat('a', 40);
[$files, $skipped] = githubTreeEntries(['tree' => [
    ['type' => 'blob', 'mode' => '100644', 'path' => 'index.php', 'sha' => $sha, 'size' => 12],
    ['type' => 'blob', 'mode' => '120000', 'path' => 'linked.php', 'sha' => $sha, 'size' => 8],
    ['type' => 'commit', 'mode' => '160000', 'path' => 'vendor/pkg', 'sha' => $sha],
]]);
if (array_keys($files) !== ['index.php'] || array_values($skipped) !== ['linked.php', 'vendor/pkg']) exit(1);
'''
subprocess.run(["php", "-r", tree_test], check=True, timeout=15)
