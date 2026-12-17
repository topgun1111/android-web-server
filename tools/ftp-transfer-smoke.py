import hashlib
import os
import json
import subprocess
import shutil
import tempfile
import threading
import zipfile
from pathlib import Path

from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler, TLS_FTPHandler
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
    listings = []
    faults = {"list": 0, "retrieve": 0, "legacy": False, "touch_dir": False}

    class Handler(FTPHandler):
        authorizer = auth

        def ftp_MLSD(self, path):
            listings.append(("MLSD", Path(path).name))
            if faults["list"]:
                faults["list"] -= 1
                self.respond("421 Temporary control connection failure.")
                self.close_when_done()
                return
            if faults["legacy"]:
                self.respond("500 MLSD not understood.")
                return
            return super().ftp_MLSD(path)

        def ftp_LIST(self, path):
            listings.append(("LIST", Path(path).name))
            return super().ftp_LIST(path)

        def ftp_RETR(self, file):
            downloads.append(Path(file).name)
            if faults["retrieve"]:
                faults["retrieve"] -= 1
                self.respond("426 Temporary data connection failure.")
                return
            if faults["touch_dir"]:
                faults["touch_dir"] = False
                directory_time = (htdocs / "nested").stat().st_mtime + 120
                os.utime(htdocs / "nested", (directory_time, directory_time))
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

    activity = []

    def run(mode, **overrides):
        settings = config | dict(mode=mode) | overrides
        result = subprocess.run(
            ["php", "app/src/main/assets/ftp-transfer.php"],
            input=json.dumps(settings) + "\n", text=True, capture_output=True, timeout=60,
        )
        assert result.returncode == 0, (result.stdout, result.stderr)
        messages = [json.loads(line) for line in result.stdout.splitlines()]
        activity[:] = [message["status"] for message in messages[:-1] if "status" in message]
        assert all(set(message) == {"status"} for message in messages[:-1]), messages
        assert "fixture" not in "\n".join(activity), "Credentials must not appear in the activity log."
        return messages[-1]

    try:
        faults["list"] = 1
        assert run("list")["items"][0]["name"] == "htdocs"
        assert faults["list"] == 0
        assert len([item for item in listings if item[0] == "MLSD"]) >= 2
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
        faults["retrieve"] = 1
        faults["touch_dir"] = True
        assert run("zip", target=str(archive), pause=str(pause))["ok"]
        assert faults["retrieve"] == 0 and not faults["touch_dir"]
        assert prefix in offsets, offsets
        assert any("DEVAM:" in line and "index.php" in line and "8192" in line for line in activity), activity
        assert any("TEKRAR:" in line for line in activity), activity
        for filename in ["/htdocs/index.php", "/htdocs/.htaccess", "/htdocs/nested/hello world.txt"]:
            for action in ["BULUNDU:", "İNDİRİLİYOR:", "İNDİRİLDİ:"]:
                assert any(action in line and filename in line for line in activity), (action, filename, activity)
        assert any("ZIP EKLENİYOR:" in line and "index.php" in line for line in activity), activity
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
        assert sum("ATLANDI (aynı):" in line for line in activity) == 3, activity
        assert not any("İNDİRİLİYOR:" in line for line in activity), activity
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
        preserved_time = 1700000000
        os.utime(site / "keep.txt", (preserved_time, preserved_time))
        # Directory metadata can change even when all remote file contents are identical.
        directory_time = (htdocs / "nested").stat().st_mtime + 120
        os.utime(htdocs / "nested", (directory_time, directory_time))
        receipt = run("copy", target=str(site), changes=True, conflict="replace",
                      review=preview["review"], sync=True, selected=[])
        assert receipt["unchanged"] == 2 and receipt["files"] == 1, receipt
        assert receipt["remoteFiles"] == 3 and receipt["localFiles"] > receipt["remoteFiles"], receipt
        assert downloads == ["index.php"], downloads
        assert any("KOPYALANIYOR:" in line and "index.php" in line for line in activity), activity
        assert any("KORUNUYOR:" in line and "keep.txt" in line for line in activity), activity
        assert any("Yerel site etkinleştirildi." in line for line in activity), activity
        assert (site / "index.php").read_bytes() == replacement
        assert (site / "keep.txt").read_text() == "keep"
        assert (site / "keep.txt").stat().st_mtime == preserved_time
        # A site copied outside the app has no FTP comparison record yet.
        external = root / "external"
        shutil.copytree(htdocs, external)
        original_timestamp = (external / "index.php").stat().st_mtime_ns
        downloads.clear()
        first = run("copy", target=str(external), changes=True, sync=True, scan=True, selected=[])
        assert first["changed"] == 3 and "3 içerik doğrulaması" in first["summary"], first
        assert any("Karşılaştırma raporu hazırlanıyor" in line for line in activity), activity
        assert any("ONAY İÇİN DOĞRULAMA [1/" in line for line in activity), activity
        assert any("ONAY İÇİN DOĞRULAMA [3/" in line for line in activity), activity
        assert any("Onay doğrulama kaydı oluşturuluyor" in line for line in activity), activity
        assert activity[-1] == "Tarama tamamlandı; karşılaştırma sonucu açılıyor…", activity
        assert downloads == [], downloads
        checked = run("copy", target=str(external), changes=True, sync=True, conflict="replace",
                      selected=[], review=first["review"])
        assert checked["files"] == 0 and checked["unchanged"] == 3, checked
        assert (external / "index.php").stat().st_mtime_ns == original_timestamp
        downloads.clear()
        listings.clear()
        repeated = run("copy", target=str(external), changes=True, sync=True, selected=[])
        assert repeated["files"] == 0 and downloads == [], repeated
        assert listings == [("MLSD", "remote"), ("MLSD", "htdocs"), ("MLSD", "nested")], listings
        no_changes = run("copy", target=str(external), changes=True, sync=True, selected=[], scan=True)
        assert "Uzak kaynakta taranan dosya: 3" in no_changes["summary"], no_changes
        assert "Yerel site klasöründeki dosya: 3" in no_changes["summary"], no_changes

        # A genuine remote revision must produce a fresh review, not retry the stale token.
        pending = run("copy", target=str(external), changes=True, sync=True, scan=True, selected=[])
        new_file = htdocs / "new.txt"
        new_file.write_text("new remote content")
        downloads.clear()
        refreshed = run("copy", target=str(external), changes=True, sync=True, selected=[],
                        conflict="replace", review=pending["review"])
        assert refreshed["refreshed"] and refreshed["review"] != pending["review"], refreshed
        assert downloads == [] and not (external / "new.txt").exists(), downloads
        applied = run("copy", target=str(external), changes=True, sync=True, selected=[],
                      conflict="replace", review=refreshed["review"])
        assert applied["files"] == 1 and (external / "new.txt").read_text() == "new remote content", applied
        new_file.unlink()
        (external / "new.txt").unlink()

        # A pending local file edited in place (same length) also invalidates approval.
        local_index = external / "index.php"
        local_index.write_bytes(b"a" * len(sample))
        local_pending = run("copy", target=str(external), changes=True, sync=True, scan=True, selected=[])
        local_index.write_bytes(b"b" * len(sample))
        downloads.clear()
        local_review = run("copy", target=str(external), changes=True, sync=True, selected=[],
                           conflict="replace", review=local_pending["review"])
        assert local_review["refreshed"] and downloads == [], local_review
        assert local_index.read_bytes() == b"b" * len(sample)
        local_result = run("copy", target=str(external), changes=True, sync=True, selected=[],
                           conflict="replace", review=local_review["review"])
        assert local_result["files"] == 1 and local_index.read_bytes() == replacement, local_result

        # An empty remote folder is a valid no-op, not an error or a request
        # to erase local-only files.
        (remote / "empty").mkdir()
        empty = run("copy", folder="/empty", target=str(external), changes=True, sync=True, selected=[])
        assert empty["files"] == 0 and empty["remoteFiles"] == 0 and empty["localFiles"] == 3, empty

        # Legacy servers may reject MLSD; do not retry the unsupported command
        # for every single directory in the same inventory.
        listings.clear()
        faults["legacy"] = True
        legacy = run("copy", target=str(root / "legacy"), changes=True, sync=True, scan=True, selected=[])
        assert legacy["changed"] >= 3, legacy
        assert sum(method == "MLSD" for method, _ in listings) == 1, listings
        assert sum(method == "LIST" for method, _ in listings) >= 3, listings
    finally:
        server.close_all()
        worker.join(timeout=2)

# A real explicit FTPS fixture requires valid control and data TLS. A certificate
# issued for a different hostname must still be rejected.
with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    remote = root / "remote"
    remote.mkdir()
    (remote / "index.php").write_bytes(b"<?php echo 'FTPS';")
    script = root / "ftp-transfer.php"
    shutil.copyfile("app/src/main/assets/ftp-transfer.php", script)
    cert, private_key = root / "ftp-ca.pem", root / "key.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=ftp-fixture.invalid", "-addext", "subjectAltName=DNS:ftp-fixture.invalid",
                    "-keyout", str(private_key), "-out", str(cert)], check=True, capture_output=True)
    auth = DummyAuthorizer()
    auth.add_user("test", "fixture", str(remote), perm="elr")

    class SecureHandler(TLS_FTPHandler):
        authorizer = auth
        certfile = str(cert)
        keyfile = str(private_key)
        tls_control_required = True
        tls_data_required = True

    server = FTPServer(("127.0.0.1", 0), SecureHandler)
    port = server.socket.getsockname()[1]
    worker = threading.Thread(target=server.serve_forever, kwargs={"handle_exit": False}, daemon=True)
    worker.start()
    try:
        config = dict(host="ftp-fixture.invalid", resolved=["127.0.0.1"], port=port, user="test",
                      password="fixture", tls=True, folder="/", work=str(root / "work"),
                      mode="copy", selected=["index.php"], target=str(root / "site"), conflict="replace")
        def secure_run(settings):
            result = subprocess.run(["php", str(script)], input=json.dumps(settings) + "\n",
                                    text=True, capture_output=True, timeout=60)
            return result.returncode, json.loads(result.stdout.splitlines()[-1])
        code, receipt = secure_run(config)
        assert code == 0 and receipt["ok"], receipt
        assert (root / "site" / "index.php").read_bytes() == (remote / "index.php").read_bytes()
        code, receipt = secure_run(config | {"host": "wrong-host.invalid", "target": str(root / "wrong")})
        assert code != 0 and "error" in receipt, receipt
        assert not (root / "wrong").exists()
    finally:
        server.close_all()
        worker.join(timeout=2)

tree_test = r'''
require 'app/src/main/assets/ftp-transfer.php';
$sha = str_repeat('a', 40);
[$files, $skipped] = githubTreeEntries(['tree' => [
    ['type' => 'blob', 'mode' => '100644', 'path' => 'index.php', 'sha' => $sha, 'size' => 12],
    ['type' => 'blob', 'mode' => '120000', 'path' => 'linked.php', 'sha' => $sha, 'size' => 8],
    ['type' => 'commit', 'mode' => '160000', 'path' => 'vendor/pkg', 'sha' => $sha],
]]);
if (array_keys($files) !== ['index.php'] || array_values($skipped) !== ['linked.php', 'vendor/pkg']) exit(1);
$file = tempnam(sys_get_temp_dir(), 'ftp-hash-');
$marker = $file . '.pause';
try {
    file_put_contents($file, str_repeat('abcdefgh', 300000));
    if (ftpHashWithProgress($file, 'fixture') !== hash_file('sha256', $file)) exit(2);
    touch($marker);
    $GLOBALS['pauseMarker'] = $marker;
    $paused = false;
    try { ftpHashWithProgress($file, 'fixture'); } catch (TransferPaused $error) { $paused = true; }
    if (!$paused || ftpHashWithProgress($file, 'fixture', false) !== hash_file('sha256', $file)) exit(3);
} finally { unlink($file); if (is_file($marker)) unlink($marker); }
'''
subprocess.run(["php", "-r", tree_test], check=True, timeout=15)

