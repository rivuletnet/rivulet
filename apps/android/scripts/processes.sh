#!/bin/bash
# Whatever happens to the pages, the VPN stays up: checks it on an emulator, in
# about a minute. The unit tests run in one process and cannot.
#
#   scripts/processes.sh [emulator] [debug APK]
#
# The app is installed afresh, so what it had on that emulator is lost. Phones
# are refused. Needs adb and Python 3; the VPN runs without any server.
set -euo pipefail
cd "$(dirname "$0")/.."
serial=${1:-emulator-5554}
apk=${2:-app/build/outputs/apk/debug/app-debug.apk}
app=dev.rivulet.app
case $serial in emulator-*) ;; *) echo "$serial is not an emulator" >&2; exit 2 ;; esac
work=$(mktemp -d)
held=
trap 'rm -rf "$work"; [ -z "$held" ] || kill $held 2>/dev/null || true' EXIT

# -n leaves this script's input alone.
sh_() { adb -s "$serial" shell -n "$@" | tr -d '\r'; }
as_app() { sh_ "run-as $app sh -c '$1'"; }
put() { adb -s "$serial" push -q "$1" /data/local/tmp/rivulet-put >/dev/null; as_app "mkdir -p \$(dirname $2); cat /data/local/tmp/rivulet-put > $2"; }
page() { sh_ am start -W -n $app/.MainActivity "$@" >/dev/null; }
pid() { sh_ "pidof $app$1 || true"; }
up() { sh_ "ip -o addr" | grep -q 'inet 172\.19\.0\.1/'; }
down() { ! up; }
# What the page shows, as text.
shown() { sh_ "uiautomator dump /data/local/tmp/ui.xml >/dev/null 2>&1; cat /data/local/tmp/ui.xml" | grep -oE '(text|content-desc)="[^"]+"' | cut -d'"' -f2; }
tap() {
  local at
  at=$(sh_ "uiautomator dump /data/local/tmp/ui.xml >/dev/null 2>&1; cat /data/local/tmp/ui.xml" |
    grep -oE "(text|content-desc)=\"$1\"[^>]*bounds=\"[^\"]*\"" | tail -1 | sed -E 's/.*bounds="\[([0-9]+),([0-9]+)\]\[([0-9]+),([0-9]+)\]"/\1 \2 \3 \4/')
  [ -n "$at" ] || fail "no $1 to tap"
  set -- $at
  sh_ input tap $((($1 + $3) / 2)) $((($2 + $4) / 2))
}
# The system takes a while to count the pages it left among what it may end.
cleared() { sh_ am kill $app; gone; }
gone() { [ -z "$(pid '')" ]; }
says() { shown | grep -q "$1"; }
answered() { as_app "cat files/answer.json 2>/dev/null" | grep -q .; }
keeps() { as_app "cat shared_prefs/vpn.xml" | grep -q "\"$1\" value=\"$2\""; }
fail() { echo "FAILED: $1" >&2; exit 1; }
ok() { echo "ok  $((SECONDS))s  $1"; }
# until_ <seconds> <what> <command...>
until_() {
  local end=$((SECONDS + $1)) what=$2
  shift 2
  until "$@"; do [ $SECONDS -lt $end ] || fail "$what"; sleep 0.3; done
}

# 1. The settings of a version that was one process hold: the VPN had been left on.
adb -s "$serial" uninstall $app >/dev/null 2>&1 || true
adb -s "$serial" install "$apk" >/dev/null
sh_ "appops set $app ACTIVATE_VPN allow; pm grant $app android.permission.POST_NOTIFICATIONS"
cat >"$work/settings.xml" <<'X'
<?xml version='1.0' encoding='utf-8' standalone='yes' ?>
<map>
    <boolean name="onboarded" value="true" />
    <boolean name="guide_done" value="true" />
    <boolean name="want_running" value="true" />
    <boolean name="start_at_boot" value="false" />
    <boolean name="speed_in_notification" value="false" />
    <boolean name="tile_added" value="true" />
    <long name="up_ms" value="1" />
</map>
X
sed 's/"final": "proxy"/"final": "direct"/' e2e/app.jsonc >"$work/config.jsonc"
put "$work/settings.xml" shared_prefs/settings.xml
put "$work/config.jsonc" files/config/config.jsonc
put e2e/app.device.json files/state/device.jsonc
page
until_ 15 "the VPN left on by the earlier version did not come up" up
for s in "want_running true" "start_at_boot false" "speed_in_notification false" "tile_added true"; do
  # shellcheck disable=SC2086
  keeps $s || fail "$s was lost with the update"
done
ok "an earlier version's settings hold"

# 2. The pages end in each way there is; a connection through the VPN goes on.
host=$(python3 -c 'import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.connect(("192.0.2.1", 9)); print(s.getsockname()[0])')
python3 -u - "$work/port" <<'P' &
import socket, sys, time
s = socket.socket(); s.bind(("0.0.0.0", 0)); s.listen(1); s.settimeout(60)
open(sys.argv[1], "w").write(str(s.getsockname()[1]))
c, _ = s.accept()
try:
    for i in range(400):
        c.sendall(b"%d\n" % i); time.sleep(0.2)
except OSError:
    pass
P
held=$!
until_ 5 "no server" test -s "$work/port"
port=$(cat "$work/port")
adb -s "$serial" shell -n "nc $host $port" >"$work/held" &
held="$held $!"
until_ 5 "no connection through the VPN" test -s "$work/held"
sh_ "ss -tn 2>/dev/null" | grep -q "172\.19\.0\.1:.*$host:$port" || fail "the connection does not go through the VPN"
vpn=$(pid :vpn)
goes_on() {
  local before
  before=$(wc -l <"$work/held")
  [ "$(pid :vpn)" = "$vpn" ] || fail "$1: the VPN's process went too"
  up || fail "$1: the VPN is down"
  sleep 0.7
  [ "$(wc -l <"$work/held")" -gt "$before" ] || fail "$1: the connection stopped"
  ok "$1: the VPN goes on"
}
as_app "kill -9 $(pid '')"
goes_on "the pages' process is killed"
page
sh_ am crash "$(pid '')"
until_ 5 "the pages do not crash" gone
page
goes_on "the pages crash"
said=$(shown)
grep -q "VPN 已连接" <<<"$said" || fail "opened again, the page says: $(tr '\n' ' ' <<<"$said")"
sh_ input keyevent KEYCODE_HOME
until_ 10 "the pages were not cleared out of memory" cleared
goes_on "the system clears the pages out of memory"

# 3. The pages keep a setting of theirs, then both processes end at once. That the pages' end is
# recorded as the user's wish does not keep the VPN off.
page
tap "1 小时"
sh_ input keyevent KEYCODE_HOME
sleep 1
as_app "kill -9 $vpn"
until_ 5 "the pages were not cleared out of memory" cleared
until_ 5 "the VPN outlived its process" down
until_ 25 "killed with the pages, the VPN did not come back" up
keeps want_running true || fail "a page's setting undid what the VPN's process keeps"
ok "killed with the pages, the VPN comes back"

# 4. The VPN's process ends under an open page, which never says that it is stopped.
page
until_ 10 "the page does not see the VPN" says "VPN 已连接"
as_app "kill -9 $(pid :vpn)"
for _ in 1 2 3 4; do
  said=$(shown)
  if grep -qE "未连接|意外断开|^启动$|重新启动" <<<"$said"; then fail "while the VPN restarts, the page says: $(tr '\n' ' ' <<<"$said")"; fi
done
up || fail "the VPN did not come back under an open page"
ok "the page waits while the VPN's process restarts"

# 5. While no kernel runs, a configuration of 2.5 MB gets to the VPN's process and into use.
tap "停止"
until_ 10 "the VPN does not stop" down
python3 - "$work/config.jsonc" >"$work/ask.json" <<'P'
import json, sys
config = json.load(open(sys.argv[1]))
config["rules"] = [{"domain": ["host-%06d.example.com" % i for i in range(95000)], "to": "direct"}]
print(json.dumps({"name": "long", "config": json.dumps(config), "select": True}))
P
put "$work/ask.json" files/ask.json
page --ez ask true
until_ 25 "no answer to a long configuration" answered
answer=$(as_app "cat files/answer.json")
grep -q '"result"' <<<"$answer" || fail "a long configuration: ${answer:0:300}"
size=$(as_app "cat files/config/profiles/long.jsonc" | wc -c)
[ "$size" -gt 2000000 ] || fail "only $size bytes of a long configuration arrived"
page --ez start true
until_ 25 "the VPN does not start with a long configuration" up
ok "a configuration of $((size / 1000)) KB is taken while the VPN is off, and used"

# 6. The quick settings switch, with no pages there. What it switched off stays off when the app is opened.
# Tapped in the open panel, as a person does: with the panel closed the system lets go of the
# switch after a while, and keeps a tap until the panel opens.
tile() {
  sh_ cmd statusbar expand-settings
  sleep 1
  sh_ cmd statusbar click-tile $app/$app.vpn.RivuletTile
  sh_ cmd statusbar collapse
}
sh_ cmd statusbar add-tile $app/$app.vpn.RivuletTile
sh_ input keyevent KEYCODE_HOME
until_ 10 "the pages were not cleared out of memory" cleared
tile
until_ 10 "the switch does not stop the VPN" down
tile
until_ 15 "the switch does not start the VPN" up
tile
until_ 10 "the switch does not stop the VPN again" down
gone || fail "the switch opened the pages"
page
until_ 10 "the page does not say that the VPN is off" says "VPN 未连接"
down || fail "opening the app undid the switch"
sh_ cmd statusbar remove-tile $app/$app.vpn.RivuletTile
ok "the quick settings switch works without the pages, and what it stopped stays off"
