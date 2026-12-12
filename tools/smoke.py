"""Smoke-test the PHP runtime in a disposable Android emulator."""
import re
import subprocess
import time
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET

PACKAGE = "dev.localweb.server"


def adb(*args):
    return subprocess.check_output(["adb", *args], text=True, timeout=60)


adb("install", "-g", "app/build/outputs/apk/debug/app-debug.apk")
adb("shell", "run-as", PACKAGE, "mkdir", "-p", "files/site/data")
for path, contents in (("index.php", "<?php echo strrev('KO-php');"), ("data/private.txt", "fixture")):
    subprocess.run(["adb", "shell", "-T", f"run-as {PACKAGE} tee files/site/{path} >/dev/null"],
                   input=contents, text=True, check=True)
adb("shell", "am", "start", "-W", "-n", PACKAGE + "/.MainActivity")
adb("forward", "tcp:8080", "tcp:8080")
for _ in range(8):
    adb("shell", "uiautomator", "dump", "/sdcard/server-smoke.xml")
    ui = ET.fromstring(adb("shell", "cat", "/sdcard/server-smoke.xml"))
    button = next((node for node in ui.iter("node") if node.get("text") == "Başlat"), None)
    if button is not None:
        x1, y1, x2, y2 = map(int, re.findall(r"\d+", button.get("bounds")))
        adb("shell", "input", "tap", str((x1+x2)//2), str((y1+y2)//2))
        break
else:
    raise AssertionError("Start button did not appear")

deadline = time.monotonic() + 75
while time.monotonic() < deadline:
    try:
        with urllib.request.urlopen("http://127.0.0.1:8080/", timeout=2) as response:
            assert response.read() == b"php-OK"
        break
    except OSError:
        time.sleep(2)
else:
    adb("shell", "uiautomator", "dump", "/sdcard/server-smoke.xml")
    xml = ET.fromstring(adb("shell", "cat", "/sdcard/server-smoke.xml"))
    print([n.get("text") for n in xml.iter("node") if n.get("text")])
    raise AssertionError("PHP did not serve the test page")

try:
    urllib.request.urlopen("http://127.0.0.1:8080/data/private.txt", timeout=3)
except urllib.error.HTTPError as error:
    assert error.code == 404
else:
    raise AssertionError("Private data was exposed")
print("Android PHP server smoke test passed")
