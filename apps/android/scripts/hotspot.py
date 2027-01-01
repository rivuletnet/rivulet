#!/usr/bin/env python3
"""Exercise the Settings hotspot switch on an isolated, disposable API 36 AVD.

Run scripts/hotspot.py emulator-5554 [debug.apk] from apps/android. Use an
English image with mobile data connected, Wi-Fi off and no Rivulet installed.
The emulator needs no Internet access. Tests startup, not forwarded traffic.
"""

import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

APP = "dev.rivulet.app"
ROOT = Path(__file__).resolve().parents[1]
if len(sys.argv) not in (2, 3) or not re.fullmatch(r"emulator-\d+", sys.argv[1]):
    sys.exit(__doc__)
ADB = ["adb", "-s", sys.argv[1]]


def shell(command, data=None):
    return subprocess.check_output(ADB + ["shell", command], text=True, input=data, timeout=20)


def wait_for(description, test):
    end = time.monotonic() + 12
    while not test():
        if time.monotonic() >= end:
            sys.exit(f"Timed out waiting for {description}")
        time.sleep(0.25)


def tap(package, **attrs):
    xml = subprocess.check_output(ADB + ["exec-out", "uiautomator", "dump", "/dev/tty"], text=True, timeout=20)
    tree = ET.fromstring(xml.partition("</hierarchy>")[0] + "</hierarchy>")
    matches = [node for node in tree.iter("node") if node.get("package") == package
               and node.get("enabled") == "true" and all(node.get(k) == v for k, v in attrs.items())]
    if len(matches) != 1:
        sys.exit(f"Expected one enabled control in {package} matching {attrs}")
    x, y, right, bottom = map(int, re.findall(r"\d+", matches[0].get("bounds")))
    shell(f"input tap {(x + right) // 2} {(y + bottom) // 2}")


def tethering():
    return shell("dumpsys tethering").partition("  Hardware offload:")[0]


def hotspot(on):
    shell("am start -W -a com.android.settings.WIFI_TETHER_SETTINGS")
    tap("com.android.settings", checked=str(not on).lower(), **{"resource-id": "android:id/switch_widget"})
    if on:
        wait_for("hotspot startup", tethered)
    else:
        wait_for("hotspot shutdown", lambda: "Upstream wanted: false" in tethering())


def tethered():
    return re.search(r"wlan\d+ - TetheredState - lastError = 0", tethering())


def vpn_up():
    return any(line.startswith("  NetworkAgentInfo") and f"ni{{VPN CONNECTED extra: VPN:{APP}}}" in line
               for line in shell("dumpsys connectivity").splitlines())


def vpn(on):
    if on:
        shell(f"am start -W -n {APP}/.MainActivity --ez start true")
        wait_for("Rivulet VPN", vpn_up)
        # Connectivity also infers the default when the app supplied no network.
        # Check the explicit declaration at establish() in VPN management.
        default = re.search(r"Active default network: (\d+)", shell("dumpsys connectivity"))
        if not default or f"UnderlyingNetworks: [{default[1]}]" not in shell("dumpsys vpn_management"):
            sys.exit("The VPN did not declare the mobile network at startup")
    else:
        shell(f"am start -W -n {APP}/.MainActivity")
        tap(APP, text="Stop")
        wait_for("VPN shutdown", lambda: not vpn_up())


def check(label, running):
    time.sleep(3)
    if not tethered() or vpn_up() != running:
        sys.exit(f"Failed: {label}")
    print(f"ok  {label}", flush=True)


if shell("getprop ro.boot.qemu").strip() != "1" or shell("getprop ro.build.version.sdk").strip() != "36":
    sys.exit("Requires an API 36 emulator")
if shell(f"pm list packages {APP}").strip() or "ni{VPN CONNECTED" in shell("dumpsys connectivity"):
    sys.exit("Use a fresh AVD without Rivulet or a VPN")
if "Upstream wanted: false" not in tethering() or "Wifi is disabled" not in shell("cmd wifi status"):
    sys.exit("Start with Wi-Fi and tethering off")
if not re.search(r"^  NetworkAgentInfo.*ni\{MOBILE.*CONNECTED.*Transports: CELLULAR .*INTERNET",
                 shell("dumpsys connectivity"), re.M):
    sys.exit("No mobile data network")

apk = sys.argv[2] if len(sys.argv) == 3 else ROOT / "app/build/outputs/apk/debug/app-debug.apk"
subprocess.run(ADB + ["install", apk], check=True, timeout=90)
try:
    shell(f"appops set {APP} ACTIVATE_VPN allow")
    shell(f"pm grant {APP} android.permission.POST_NOTIFICATIONS")
    shell(f"run-as {APP} mkdir -p shared_prefs files/config")
    shell(f"run-as {APP} sh -c 'cat > shared_prefs/settings.xml'",
          '<map><boolean name="onboarded" value="true"/><boolean name="guide_done" value="true"/>'
          '<boolean name="tile_added" value="true"/></map>')
    # Leave the device settings absent to exercise the default dual-stack TUN.
    config = (ROOT / "e2e/app.jsonc").read_text().replace('"final": "proxy"', '"final": "direct"')
    shell(f"run-as {APP} sh -c 'cat > files/config/config.jsonc'", config)

    vpn(True)
    hotspot(True)
    check("cold VPN start, then hotspot", True)
    hotspot(False)
    vpn(False)
    hotspot(True)
    check("hotspot after stopping VPN", False)
    vpn(True)
    check("VPN with hotspot already on", True)
    hotspot(False)
    hotspot(True)
    check("restart hotspot with VPN still on", True)
finally:
    try:
        for line in tethering().splitlines():
            if re.match(r"    (isDunRequired:|wlan\d+ -|Current upstream interface)", line):
                print(line)
        if tethered():
            hotspot(False)
    finally:
        subprocess.run(ADB + ["uninstall", APP], check=True, timeout=30)
