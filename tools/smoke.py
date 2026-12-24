"""Smoke-test the PHP runtime in a disposable Android emulator."""
import http.cookiejar
import json
import os
import re
import subprocess
import time
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET
from bench_http import CSS, PHP, PUBLIC_PHP, MEDIA, benchmark

PACKAGE = "dev.localweb.server.rust.advanced"
STABLE_PACKAGE = "dev.localweb.server.rust"
ADVANCED_PORT = 8090
STABLE_PORT = 8080
LEGACY_PACKAGE = "dev.localweb.server"
MAIN_ACTIVITY = "dev.localweb.server.MainActivity"
FIXTURE = """<?php
session_save_path(__DIR__ . '/data/sessions');
session_start();
if ($_SERVER['REQUEST_METHOD'] === 'POST') {
    if (password_verify($_POST['password'] ?? '', trim(file_get_contents(__DIR__ . '/data/password.hash')))) {
        session_regenerate_id(true);
        $_SESSION['signed_in'] = true;
        session_write_close();
        header('Location: portal.php');
        exit;
    }
    http_response_code(401);
}
if (isset($_GET['logout'])) {
    session_destroy();
    header('Location: portal.php');
    exit;
}
echo empty($_SESSION['signed_in']) ? 'Sign in' : 'Signed in';
"""
STATIC_CSS = "body{color:#123}\n"


def adb(*args):
    return subprocess.check_output(["adb", *args], text=True, timeout=60)


apk = "app/build/outputs/apk/debug/app-debug.apk"
legacy_apk = os.environ.get("LEGACY_APK")
stable_apk = os.environ.get("STABLE_APK")
digest = subprocess.check_output(
    ["php", "-r", 'echo password_hash("fixture-only", PASSWORD_BCRYPT, ["cost"=>12]);'], text=True
)


def prepare_site(package, homepage):
    adb("shell", "run-as", package, "mkdir", "-p", "files/site/data/sessions", "files/site/assets")
    for path, contents in (
        ("index.php", homepage), ("data/private.txt", "fixture"),
        ("portal.php", FIXTURE), ("data/password.hash", digest), ("assets/site.css", STATIC_CSS),
    ):
        subprocess.run(["adb", "shell", "-T", f"run-as {package} tee files/site/{path} >/dev/null"],
                       input=contents, text=True, check=True)


def open_app(package):
    adb("shell", "am", "start", "-W", "-n", f"{package}/{MAIN_ACTIVITY}")


if legacy_apk:
    adb("install", "-g", legacy_apk)
    prepare_site(LEGACY_PACKAGE, "<?php echo 'legacy-only';")
if stable_apk:
    adb("install", "-g", stable_apk)
    prepare_site(STABLE_PACKAGE, "<?php echo 'stable-only';")
adb("install", "-g", apk)
prepare_site(PACKAGE, "<?php echo strrev('KO-php');")
for name, contents in (("bench.css", CSS.encode()), ("bench.php", PHP.encode()), ("bench-public.php", PUBLIC_PHP.encode()), ("bench.pdf", MEDIA)):
    subprocess.run(["adb", "shell", "-T", f"run-as {PACKAGE} tee files/site/{name} >/dev/null"],
                   input=contents, check=True)
# Test düzeni Advanced'i 8090'da bekler; uygulamanın varsayılanı 8080'dir (Stable ile ortak adres).
adb("shell", "run-as", PACKAGE, "mkdir", "-p", "shared_prefs")
subprocess.run(["adb", "shell", "-T", f"run-as {PACKAGE} tee shared_prefs/ports.xml >/dev/null"],
               input='<?xml version="1.0" encoding="utf-8"?><map><int name="preferred" value="8090" /></map>',
               text=True, check=True)
adb("forward", "tcp:8080", "tcp:8080")
adb("forward", "tcp:8090", "tcp:8090")


def screen():
    adb("shell", "uiautomator", "dump", "/sdcard/server-smoke.xml")
    return ET.fromstring(adb("shell", "cat", "/sdcard/server-smoke.xml"))


def tap(label):
    for _ in range(8):
        node = next((item for item in screen().iter("node") if item.get("text", "").casefold() == label.casefold()), None)
        if node is not None:
            x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
            adb("shell", "input", "tap", str((x1+x2)//2), str((y1+y2)//2))
            return
    raise AssertionError(f"Button did not appear: {label}")


def start_site(expected=b"php-OK", port=ADVANCED_PORT):
    tap("Başlat")

    deadline = time.monotonic() + 75
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=2) as response:
                assert response.read() == expected
            break
        except OSError:
            time.sleep(2)
    else:
        adb("shell", "uiautomator", "dump", "/sdcard/server-smoke.xml")
        xml = ET.fromstring(adb("shell", "cat", "/sdcard/server-smoke.xml"))
        print([n.get("text") for n in xml.iter("node") if n.get("text")])
        raise AssertionError("PHP did not serve the test page")


def stop_site(port=ADVANCED_PORT):
    tap("Durdur")
    # Wait for the service and its old listener to stop before altering the router.
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        stopped = any(n.get("text", "").casefold() == "başlat" for n in screen().iter("node"))
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/_android_server_check", timeout=1):
                listener_closed = False
        except urllib.error.HTTPError:
            listener_closed = False
        except OSError:
            listener_closed = True
        if stopped and listener_closed:
            break
        time.sleep(0.5)
    else:
        print("Shutdown UI:", [n.get("text") for n in screen().iter("node") if n.get("text")])
        print("Processes:", adb("shell", "ps", "-A", "-o", "PID,PPID,PGID,NAME,ARGS"))
        raise AssertionError("Old PHP listener did not stop")


if legacy_apk:
    installed = set(adb("shell", "pm", "list", "packages").splitlines())
    assert {f"package:{LEGACY_PACKAGE}", f"package:{PACKAGE}"} <= installed
    open_app(LEGACY_PACKAGE)
    start_site(b"legacy-only", STABLE_PORT)
    stop_site(STABLE_PORT)

if stable_apk:
    installed = set(adb("shell", "pm", "list", "packages").splitlines())
    assert {f"package:{STABLE_PACKAGE}", f"package:{PACKAGE}"} <= installed
    open_app(STABLE_PACKAGE)
    start_site(b"stable-only", STABLE_PORT)

open_app(PACKAGE)
start_site()
# Read startup probe immediately; later benchmark events may evict it.
for _ in range(10):
    try:
        log = adb("shell", "run-as", PACKAGE, "cat", "no_backup/diagnostics-recent.log")
    except subprocess.CalledProcessError:
        log = ""
    probe = [line for line in log.splitlines() if "PHP-FPM OPcache:" in line]
    if probe:
        assert "etkin" in probe[-1] and "etkin değil" not in probe[-1], probe[-1]
        break
    time.sleep(.5)
else:
    raise AssertionError("Effective OPcache startup probe missing")

def active_server_notification(dump):
    """Identify the running Advanced notification, not enqueued or archived ones."""
    in_records = False
    matching = False
    record = []
    for line in dump.splitlines():
        stripped = line.strip()
        if not in_records:
            if stripped == "Notification List:":
                in_records = True
            continue
        # AOSP prints the record header at the SAME indentation as the list
        # heading and separates the active notification section with a blank line.
        # Expanded notification text may also contain unindented newlines.
        if not stripped:
            break
        if stripped.startswith("NotificationRecord("):
            if matching:
                break
            matching = (f"pkg={PACKAGE} " in stripped and re.search(r"\bid=1\b", stripped) is not None)
        if matching:
            record.append(line)
    return "\n".join(record)


def server_notification_dump():
    return active_server_notification(adb("shell", "dumpsys", "notification", "--noredact"))


# The service notification must outlive MainActivity being backgrounded, and show
# the real bound port rather than the preferred/default port or stale startup text.
# APKs above are installed with -g, including Android 13+ notification permission.
adb("shell", "input", "keyevent", "KEYCODE_HOME")
deadline = time.monotonic() + 15
while time.monotonic() < deadline:
    dump = server_notification_dump()
    if f"http://127.0.0.1:{ADVANCED_PORT}" in dump and "İNTERNET: ÇEVRİMDIŞI" in dump:
        break
    time.sleep(0.5)
else:
    print("Active Advanced notification record:", dump or "(not found)")
    raise AssertionError("Running server notification did not show local and internet connection details")
with urllib.request.urlopen(f"http://127.0.0.1:{ADVANCED_PORT}/", timeout=3) as response:
    assert response.read() == b"php-OK", "Server stopped when activity entered background"
open_app(PACKAGE)
print("Persistent server notification shows connection details while activity is backgrounded")
if stable_apk:
    with urllib.request.urlopen("http://127.0.0.1:8080/", timeout=3) as response:
        assert response.read() == b"stable-only"
    with urllib.request.urlopen("http://127.0.0.1:8090/", timeout=3) as response:
        assert response.read() == b"php-OK"
    open_app(STABLE_PACKAGE)
    stop_site(STABLE_PORT)
    open_app(PACKAGE)
    with urllib.request.urlopen("http://127.0.0.1:8090/", timeout=3) as response:
        assert response.read() == b"php-OK"
    print("Stable and Advanced APKs serve isolated sites concurrently; stopping Stable does not stop Advanced")
if legacy_apk:
    print("Legacy and Advanced APKs are installed side by side with separate site data")

# Verify that explicit Stop clears the persistent notification as well as the listener.
stop_site()
deadline = time.monotonic() + 10
while server_notification_dump():
    assert time.monotonic() < deadline, "Foreground notification remained after explicit Stop"
    time.sleep(.5)

# Verify a shared-storage site is served in place, including PHP writes.
adb("shell", "am", "force-stop", PACKAGE)
adb("shell", "appops", "set", PACKAGE, "MANAGE_EXTERNAL_STORAGE", "allow")
external = "/storage/emulated/0/Documents/aws-smoke-site"
adb("shell", "mkdir", "-p", external)
subprocess.run(["adb", "shell", "-T", f"tee {external}/index.php >/dev/null"],
               input="<?php file_put_contents(__DIR__ . '/write.txt', 'direct'); echo 'external-OK';", text=True, check=True)
adb("shell", "run-as", PACKAGE, "mkdir", "-p", "shared_prefs")
subprocess.run(["adb", "shell", "-T", f"run-as {PACKAGE} tee shared_prefs/site-location.xml >/dev/null"],
               input=f'<?xml version="1.0" encoding="utf-8"?><map><string name="external">{external}</string></map>',
               text=True, check=True)
open_app(PACKAGE)
start_site(b"external-OK")
assert adb("shell", "cat", external + "/write.txt").strip() == "direct"
for name, contents in (("bench.css", CSS.encode()), ("bench.php", PHP.encode()),
                       ("bench-public.php", PUBLIC_PHP.encode()), ("bench.pdf", MEDIA)):
    subprocess.run(["adb", "shell", "-T", f"tee {external}/{name} >/dev/null"],
                   input=contents, check=True)
print("PERFORMANCE STORAGE shared", flush=True)
benchmark("http://127.0.0.1:8090")
stop_site()
tap("Site")
tap("Site klasörünü seç")
assert any(n.get("text", "").casefold() == "yerel depolama" for n in screen().iter("node"))
tap("Varsayılan site klasörü")
tap("Sunucu")
start_site()
# A preserved runtime can contain the router from an earlier APK. The Rust engine
# no longer uses router.php, so the stale copy must not affect routing.
stop_site()
subprocess.run(["adb", "shell", "-T",
                f"run-as {PACKAGE} tee files/runtime-1/router.php >/dev/null"],
               input="<?php echo 'stale router';", text=True, check=True)
tap("Başlat")
deadline = time.monotonic() + 30
while time.monotonic() < deadline:
    try:
        with urllib.request.urlopen("http://127.0.0.1:8090/_android_server_check", timeout=2) as response:
            assert response.headers["X-Android-Web-Server"] == "1"
            assert response.read().decode() == "PHP hazır"
        break
    except OSError:
        time.sleep(1)
else:
    raise AssertionError("Server did not become ready with a stale router.php in the runtime")

# Static files are served by the Rust engine directly (nosniff is set only there, not by router.php).
with urllib.request.urlopen("http://127.0.0.1:8090/assets/site.css", timeout=3) as response:
    assert response.status == 200
    assert response.headers["Content-Type"] == "text/css"
    assert response.headers["X-Android-Web-Server"] == "1"
    assert response.headers["X-Content-Type-Options"] == "nosniff", "Static file was not served by the Rust engine"
    assert response.read().decode() == STATIC_CSS
head = urllib.request.Request("http://127.0.0.1:8090/assets/site.css", method="HEAD")
with urllib.request.urlopen(head, timeout=3) as response:
    assert response.status == 200 and response.read() == b""
    assert response.headers["Content-Length"] == str(len(STATIC_CSS.encode()))
for blocked in ("/data/password.hash", "/data/sessions/", "/.hidden", "/assets/site.css/"):
    try:
        urllib.request.urlopen("http://127.0.0.1:8090" + blocked, timeout=3)
    except urllib.error.HTTPError as error:
        assert error.code == 404, f"{blocked} returned {error.code}"
        assert error.headers["X-Android-Web-Server"] == "1"
    else:
        raise AssertionError(f"Blocked path was served: {blocked}")

try:
    urllib.request.urlopen("http://127.0.0.1:8090/data/private.txt", timeout=3)
except urllib.error.HTTPError as error:
    assert error.code == 404
else:
    raise AssertionError("Private data was exposed")
# P3: telemetri dosyası yayımlanır; istek günlüğü sekmeli, yol/sorgu içermeyen satırlardan oluşur.
deadline = time.monotonic() + 20
while True:
    try:
        telemetry = json.loads(adb("shell", "run-as", PACKAGE, "cat", "files/monitor/telemetry.json"))
        access = adb("shell", "run-as", PACKAGE, "cat", "files/monitor/logs/access.log")
        if telemetry["running"] and telemetry["stats"]["requests_finished"] >= 5 and len(access.splitlines()) >= 5:
            break
    except (ValueError, KeyError, subprocess.CalledProcessError):
        pass
    assert time.monotonic() < deadline, "telemetry/access log not published on the emulator"
    time.sleep(1)
assert telemetry["state"] == "READY" and telemetry["stats"]["status"]["4xx"] >= 1, telemetry
for line in access.splitlines():
    assert len(line.split("\t")) == 8, line
for leaked in ("site.css", "password.hash", "private.txt", "127.0.0.1"):
    assert leaked not in access, f"{leaked} leaked into access.log"
# P4: PDO SQLite (php84-pdo_sqlite) yazar; dosya uygulamaya özel files/databases içinde (PRoot /db),
# site klasöründe değil ve web'den görünmez.
DB_PAGE = (
    "<?php $dir = getenv('RWS_DB_DIR');\n"
    "if ($dir !== '/db') { http_response_code(500); echo 'no-dir:' . var_export($dir, true); exit; }\n"
    "$db = new PDO('sqlite:' . $dir . '/smoke.sqlite');\n"
    "$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);\n"
    "$db->exec('PRAGMA busy_timeout=5000');\n"
    "$db->exec('PRAGMA journal_mode=WAL');\n"
    "$db->exec('CREATE TABLE IF NOT EXISTS n(id INTEGER PRIMARY KEY, v TEXT)');\n"
    "$db->exec(\"INSERT INTO n(v) VALUES('x')\");\n"
    "echo $db->query('SELECT count(*) FROM n')->fetchColumn();\n"
)
subprocess.run(["adb", "shell", "-T", f"run-as {PACKAGE} tee files/site/db.php >/dev/null"],
               input=DB_PAGE, text=True, check=True)
counts = []
for _ in range(4):
    with urllib.request.urlopen("http://127.0.0.1:8090/db.php", timeout=10) as response:
        counts.append(int(response.read()))
assert counts == [1, 2, 3, 4], f"SQLite yazmaları kayboldu: {counts}"
assert "smoke.sqlite" in adb("shell", "run-as", PACKAGE, "ls", "files/databases"), "SQLite dosyası files/databases içinde olmalı"
assert "smoke.sqlite" not in adb("shell", "run-as", PACKAGE, "ls", "files/site"), "SQLite dosyası siteye yazılmamalı"
for name in ("/smoke.sqlite", "/databases/smoke.sqlite"):
    try:
        urllib.request.urlopen("http://127.0.0.1:8090" + name, timeout=3)
    except urllib.error.HTTPError as error:
        assert error.code == 404, name
    else:
        raise AssertionError(name + " web'den görünmemeli")
print("Android PDO SQLite CRUD, /db yolu ve site dışı depolama passed")
portal = "http://127.0.0.1:8090/portal.php"
client = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
with client.open(portal, timeout=5) as response:
    assert response.read() == b"Sign in"
try:
    client.open(portal, b"password=wrong", timeout=8)
except urllib.error.HTTPError as error:
    assert error.code == 401
else:
    raise AssertionError("Incorrect password was accepted")
for _ in range(4):
    started = time.monotonic()
    with client.open(portal, b"password=fixture-only", timeout=8) as response:
        assert response.read() == b"Signed in"
    print(f"PHP password POST + redirect: {(time.monotonic() - started) * 1000:.0f} ms")
    with client.open(portal + "?logout=1", timeout=5) as response:
        assert response.read() == b"Sign in"
tap("Bağlantıyı test et")
for _ in range(8):
    report = next((n.get("text", "") for n in screen().iter("node") if "Son olaylar" in n.get("text", "")), "")
    if "Bağlantı testi Site /portal.php gövde" in report:
        break
else:
    raise AssertionError("In-app connection probe did not finish")
assert "Bağlantı testi TCP 127.0.0.1:8090" in report
assert "Rust HTTP motoru + PHP-FPM başlatılıyor" in report, "Rust engine mode was not used"
assert "eski PHP sunucusu kullanılıyor" not in report, "Server fell back to legacy php -S"
assert "Bağlantı testi Yerel HTTP HTTP 200" in report and "uygulama sunucusu" in report
assert "Bağlantı testi Site /portal.php HTTP 200" in report
assert "POST portal HTTP 302" in report and "POST portal HTTP 401" in report, "Missing portal diagnostics"
assert "fixture-only" not in report, "Submitted password leaked"
tap("Kopyala")
tap("Kapat")
print("PERFORMANCE STORAGE app-private", flush=True)
benchmark("http://127.0.0.1:8090")
# This tests execution in Android/PRoot without creating a tunnel or using real credentials.
tap("Site")
assert any(n.get("text") == "Site ZIP’i aktar" for n in screen().iter("node"))
assert any(n.get("text") == "GitHub’dan siteyi çek" for n in screen().iter("node"))
# Verify both portable settings actions appear, scrolling the Site content if necessary.
settings_labels = {"Ayarları dışa aktar", "Ayarları içe aktar"}
seen_settings = set()
width, height = map(int, re.findall(r"(\d+)x(\d+)", adb("shell", "wm", "size"))[-1])
for _ in range(5):
    seen_settings.update(n.get("text") for n in screen().iter("node"))
    if settings_labels <= seen_settings:
        break
    adb("shell", "input", "swipe", str(width//2), str(height*4//5), str(width//2), str(height*2//5), "400")
assert settings_labels <= seen_settings, "Portable settings actions are missing"
# Return to top before switching tabs.
adb("shell", "input", "swipe", str(width//2), str(height*2//5), str(width//2), str(height*4//5), "300")
tap("Sürüm")
assert any(n.get("text") == "Güncellemeleri kontrol et" for n in screen().iter("node"))
tap("İnternet")
assert any(n.get("text") == "İnterneti aç" for n in screen().iter("node"))
tap("İnterneti aç")
assert any(n.get("text") == "Tünel ayarları" for n in screen().iter("node"))
tap("İptal")
tap("Uyumluluğu test et")
for _ in range(12):
    if any("Tünel istemcisi hazır: cloudflared 2026.12.0" in n.get("text", "") for n in screen().iter("node")):
        break
    time.sleep(1)
else:
    raise AssertionError("Cloudflared Android runtime compatibility test did not pass")
print("Android PHP server, session login, in-app connection probe and offline tunnel client passed")


# P2.3: PHP-FPM recovery, manual stop stays stopped, optional start on boot.
def ui_texts():
    return [n.get("text", "") for n in screen().iter("node") if n.get("text")]


def fpm_master_pid():
    # run-as sees only this app's processes; PRoot does not virtualize PIDs.
    # Anchored match: the runner and PRoot also carry "php-fpm84" in their arguments.
    script = ("for d in /proc/[0-9]*; do c=$(tr '\\0' ' ' < $d/cmdline 2>/dev/null); "
              "case \"$c\" in php-fpm:*pool*) ;; php-fpm*|/usr/sbin/php-fpm*) echo ${d#/proc/};; esac; done")
    out = subprocess.run(["adb", "shell", "-T", f"run-as {PACKAGE} sh"], input=script,
                         text=True, capture_output=True, timeout=60).stdout
    pids = [int(p) for p in out.split() if p.isdigit()]
    return pids[0] if pids else None


def php_ok():
    try:
        with urllib.request.urlopen("http://127.0.0.1:8090/", timeout=2) as response:
            return response.read() == b"php-OK"
    except OSError:
        return False


tap("Sunucu")
assert php_ok(), "Server was not running before the recovery test"
old_pid = fpm_master_pid()
assert old_pid, "php-fpm master process not found under the app uid"
adb("shell", "run-as", PACKAGE, "kill", "-9", str(old_pid))
started = time.monotonic()
saw_degraded = False
recovered = False
while time.monotonic() - started < 20:
    if any("PHP yeniden başlatılıyor" in t for t in ui_texts()):
        saw_degraded = True
    if php_ok():
        recovered = True
        break
    time.sleep(0.5)
assert recovered, "PHP pages did not work again within 20 s after killing php-fpm"
new_pid = fpm_master_pid()
assert new_pid and new_pid != old_pid, "php-fpm was not restarted"
print(f"PHP-FPM recovered in {time.monotonic() - started:.1f} s; "
      + ("status showed 'PHP yeniden başlatılıyor…'" if saw_degraded else "degraded status not observed (too brief)"))
for _ in range(20):
    if any(t.startswith("Sunucu hazır") for t in ui_texts()):
        break
    time.sleep(0.5)
else:
    raise AssertionError("Status did not return to 'Sunucu hazır' after recovery")

# Durdur: the service must not restart the runner on its own.
stop_site()
for _ in range(20):
    assert not php_ok(), "Server restarted after the user pressed Durdur"
    assert any(t.casefold() == "başlat" for t in ui_texts()), "Service became active again after Durdur"
    time.sleep(0.5)
print("Manual stop stayed stopped for 10 s")

def scroll_to(label):
    """Sayfa uzadıkça (Siteler, Yedekleme düğmeleri) etiket ekranın altında kalabilir: görünene dek kaydır."""
    for _ in range(5):
        if label in ui_texts():
            return
        adb("shell", "input", "swipe", str(width//2), str(height*4//5), str(width//2), str(height*2//5), "350")


# Optional start on boot (default off).
BOOT_LABEL = "Telefon açılınca sunucuyu başlat"


def boot_checked():
    node = next((n for n in screen().iter("node") if n.get("text") == BOOT_LABEL), None)
    assert node is not None, "Boot setting is missing"
    return node.get("checked") == "true"


# Sayfa uzadıkça (ör. Siteler düğmesi) kutu ekranın altında kalabilir: görünmüyorsa kaydır.
scroll_to(BOOT_LABEL)
assert not boot_checked(), "Boot setting must default to off"
tap(BOOT_LABEL)
assert boot_checked()
adb("shell", "input", "keyevent", "KEYCODE_HOME")
broadcast = ["am", "broadcast", "-a", "android.intent.action.BOOT_COMPLETED", "-p", PACKAGE]
sent = False
for prefix in ([], ["su", "0"]):
    result = subprocess.run(["adb", "shell", *prefix, *broadcast], text=True, capture_output=True, timeout=60)
    output = result.stdout + result.stderr
    if result.returncode == 0 and "Exception" not in output and "Permission Denial" not in output:
        sent = True
        break
if not sent:
    print("NOTE: BOOT_COMPLETED broadcast is protected on this emulator (no root); boot start check skipped")
else:
    # A manual broadcast lacks the real boot FGS exemption, so either outcome is valid.
    deadline = time.monotonic() + 75
    outcome = None
    while time.monotonic() < deadline and outcome is None:
        if php_ok():
            outcome = "server"
        elif "Sunucuyu başlatmak için dokun" in adb("shell", "dumpsys", "notification", "--noredact"):
            outcome = "notification"
        else:
            time.sleep(2)
    assert outcome, "Neither the server nor the tap-to-start notification appeared after BOOT_COMPLETED"
    print(f"Boot setting: {outcome} appeared after BOOT_COMPLETED")
open_app(PACKAGE)
# The internet tunnel must never start from boot.
tap("İnternet")
assert any(t == "İnterneti aç" for t in ui_texts()), "Tunnel became active after boot"
tap("Sunucu")
if any(t.casefold() == "durdur" for t in ui_texts()):
    stop_site()
scroll_to(BOOT_LABEL)
tap(BOOT_LABEL)
assert not boot_checked(), "Boot setting could not be turned off again"
print("P2.3 recovery, manual stop and boot setting checks passed")

# CPU wake lock is opt-in, stays off after a manual stop, and persists its preference.
WAKE_LABEL = "Sunucu açıkken işlemciyi uyanık tut"
def wake_checked():
    node = next((n for n in screen().iter("node") if n.get("text") == WAKE_LABEL), None)
    assert node is not None, "Wake-lock setting is missing"
    return node.get("checked") == "true"
width, height = map(int, re.findall(r"(\d+)x(\d+)", adb("shell", "wm", "size"))[-1])
if WAKE_LABEL not in ui_texts():
    adb("shell", "input", "swipe", str(width//2), str(height*4//5), str(width//2), str(height*2//5), "350")
assert not wake_checked(), "Wake lock must default to off"
tap(WAKE_LABEL)
assert wake_checked()
adb("shell", "input", "swipe", str(width//2), str(height*2//5), str(width//2), str(height*4//5), "350")
start_site()
def wake_held():
    return any("PARTIAL_WAKE_LOCK" in line and "RustWebServer:LocalHost" in line
               for line in adb("shell", "dumpsys", "power").splitlines())
assert wake_held(), "Wake lock was not acquired"
stop_site()
assert not wake_held(), "Wake lock was not released on stop"
time.sleep(1)
journal = adb("shell", "run-as", PACKAGE, "cat", "no_backup/diagnostics-recent.log")
assert "CPU uyanık tutma etkin" in journal and "CPU uyanık tutma kapalı" in journal
assert "fixture-only" not in journal
adb("shell", "am", "force-stop", PACKAGE)
open_app(PACKAGE)
tap("Tanılama")
for _ in range(8):
    report = next((n.get("text", "") for n in screen().iter("node") if "Son olaylar" in n.get("text", "")), "")
    if "CPU uyanık tutma kapalı" in report:
        break
    tap("Yenile")
else:
    raise AssertionError("Persisted diagnostics were not available after relaunch")
tap("Kapat")
print("Persistent diagnostics recovered after process restart")
print("Optional wake lock acquired during serving and released on stop")

# Actual profile UI -> persisted preference -> FPM runtime. Check a running
# server is not silently restarted and the new profile applies only on restart.
subprocess.run(["adb", "shell", "-T",
                f"run-as {PACKAGE} tee files/site/bench-profile.php >/dev/null"],
               input="<?php echo ini_get('opcache.memory_consumption');",
               text=True, check=True)


def profile_button():
    for _ in range(6):
        label = next((t for t in ui_texts() if t.startswith("Performans profili:")), None)
        if label:
            return label
        adb("shell", "input", "swipe", str(width//2), str(height*4//5),
            str(width//2), str(height*2//5), "350")
    raise AssertionError("Profile selector is not visible")


def profile_select(label):
    tap(profile_button())
    tap(label)


def page_top():
    for _ in range(2):
        adb("shell", "input", "swipe", str(width//2), str(height*2//5),
            str(width//2), str(height*4//5), "350")


def assert_profile_runtime(workers, megabytes):
    with urllib.request.urlopen("http://127.0.0.1:8090/bench-profile.php", timeout=5) as response:
        assert response.read() == str(megabytes).encode(), "OPcache memory profile not applied"
    config = adb("shell", "run-as", PACKAGE, "cat", "files/runtime-1/tmp/aws-engine/fpm.conf")
    assert f"pm.max_children = {workers}" in config, "FPM worker profile not applied"


assert "Dengeli" in profile_button(), "Balanced profile must be the default"
profile_select("Pil tasarrufu · Rust 2 · PHP 2")
page_top()
start_site()
assert_profile_runtime(2, 64)
profile_select("Performans · Rust 4 · PHP 6")
assert "yeniden başlatın" in profile_button(), "Profile change was not marked pending"
assert_profile_runtime(2, 64)
page_top()
stop_site()
start_site()
assert_profile_runtime(6, 128)
stop_site()
profile_select("Dengeli · Rust 2 · PHP 4")
page_top()
print("Android profile selector, restart-only behavior and effective FPM settings passed")


# GitHub eşitlemesi, sunucu kapalıyken uygulama arka plana alınsa da tamamlanmalı.
# Herkese açık oyun deposunun gerçek sürümü kullanılır; ağ/istek sınırı hatası test hatası sayılmaz.
def game_sync_prefs():
    result = subprocess.run(["adb", "shell", "run-as", PACKAGE, "cat", "shared_prefs/esl-github-sync.xml"],
                            capture_output=True, text=True, timeout=60)
    return result.stdout


def transfer_foreground():
    dump = adb("shell", "dumpsys", "activity", "services", PACKAGE)
    record = dump.split("TransferService", 1)
    return len(record) == 2 and "isForeground=true" in record[1]


def background_probe(guarded):
    """GitHub'dan bağımsız deneme (yalnız debug APK): sunucu kapalı, uygulama arka planda."""
    path = "files/probe-guarded.txt" if guarded else "files/probe-plain.txt"
    adb("shell", "am", "start", "-W", "-n", f"{PACKAGE}/{MAIN_ACTIVITY.rsplit('.', 1)[0]}.TransferProbe",
        "--ez", "guarded", str(guarded).lower())
    adb("shell", "input", "keyevent", "KEYCODE_HOME")
    foreground = False
    limit = time.monotonic() + 55
    lines = []
    while time.monotonic() < limit and "done" not in lines:
        time.sleep(2)
        foreground = transfer_foreground() or foreground
        lines = adb("shell", "run-as", PACKAGE, "cat", path).split("\n")
    ticks = [int(line.split()[1]) for line in lines if line.startswith("tick ")]
    gap = max((b - a for a, b in zip(ticks, ticks[1:])), default=0)
    print(f"Background probe guarded={guarded}: {len(ticks)} ticks, longest gap {gap} ms, "
          f"finished={'done' in lines}, foreground service={foreground}")
    return lines, gap, foreground


probe_lines, probe_gap, probe_foreground = background_probe(True)
assert "sync ok" in probe_lines, "Game sync is still cancelled when the activity pauses"
assert "done" in probe_lines and probe_gap < 5000, "Transfer stalled while the app was in the background"
assert probe_foreground, "Transfer service was not in the foreground"
deadline = time.monotonic() + 15
while transfer_foreground():
    assert time.monotonic() < deadline, "Transfer service stayed on after the work finished"
    time.sleep(.5)
background_probe(False)  # Karşılaştırma: hizmetsiz davranış yalnız günlüğe yazılır.
adb("shell", "am", "force-stop", PACKAGE)
open_app(PACKAGE)

tap("Site")
scroll_to("ESL GitHub eşitleme")
tap("ESL GitHub eşitleme")
assert 'name="release"' not in game_sync_prefs(), "Game sync ran before the test"
tap("Kaydet ve eşitle")
adb("shell", "input", "keyevent", "KEYCODE_HOME")
in_background = 'name="release"' not in game_sync_prefs()
seen_foreground = False
started = time.monotonic()
while time.monotonic() < started + 300:
    seen_foreground = transfer_foreground() or seen_foreground
    if 'name="release"' in game_sync_prefs():
        break
    if not transfer_foreground() and time.monotonic() > started + 15:
        break
    time.sleep(1)
synced = 'name="release"' in game_sync_prefs()
elapsed = time.monotonic() - started
if not synced:
    open_app(PACKAGE)
    state = next((t for t in ui_texts() if "Sürüm:" in t), "")
    print("Game sync state after background run:", state)
    if any(word in state for word in ("istek sınırı", "GitHub HTTP", "UnknownHost", "SocketTimeout", "ConnectException")):
        print("NOTE: GitHub was not reachable from this emulator; background sync check skipped")
    else:
        raise AssertionError("GitHub sync did not finish while the app was in the background")
else:
    assert in_background, "Sync finished before the app was backgrounded; test proves nothing"
    assert seen_foreground, "Transfer service was not in the foreground during the sync"
    deadline = time.monotonic() + 15
    while transfer_foreground():
        assert time.monotonic() < deadline, "Transfer service stayed on after the sync finished"
        time.sleep(.5)
    print(f"GitHub sync completed in the background with the server stopped ({elapsed:.0f}s)")
