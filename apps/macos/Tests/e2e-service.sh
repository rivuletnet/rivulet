#!/bin/sh
# The App's start path end to end, in the macOS test VM `sandbox-mac`. Drives the real App binary through its test-only launch flags:
# set up the service from an existing configuration, check owners and the running service,
# stop and start it (the kernel's standby, no password), switch to a newer App, which brings its
# kernel along (by itself when both are team-signed), restart it, uninstall, install again
# over a service left on standby, use one installed from the command line, which stays that, and
# throw the App away, which takes the service it installed with it.
#
#   Tests/e2e-service.sh <App A> <App B>
#
# A and B are two builds of Rivulet.app whose kernels report different builds, B the newer:
#   RIVULET_BUILD=0.0.0+e2e-a scripts/build-app.sh && mv build/Rivulet.app build/A.app
#   RIVULET_BUILD=0.0.0+e2e-b scripts/build-app.sh && mv build/Rivulet.app build/B.app
#
# Runs as the VM's user; root through `sudo -A` with the VM's askpass. Changes only the
# VM: the service, /usr/local/etc/rivulet, ~/.config/rivulet and ~/e2e there.
set -eu
a="$1"
b="$2"
vm=sandbox-mac

copy() {
    tar -C "$(dirname "$1")" -cf - "$(basename "$1")" |
        limactl shell --workdir / "$vm" -- bash -c "rm -rf \$HOME/e2e/$2 && mkdir -p \$HOME/e2e/$2 && tar x -C \$HOME/e2e/$2 && cd \$HOME/e2e/$2 && for f in *.app; do [ \"\$f\" = Rivulet.app ] || mv \"\$f\" Rivulet.app; done"
}
copy "$a" A
copy "$b" B

limactl shell --workdir / "$vm" -- bash -s <<'VM'
set -eu
export SUDO_ASKPASS=$HOME/bin/askpass
S="sudo -A"
A=$HOME/e2e/A/Rivulet.app
B=$HOME/e2e/B/Rivulet.app
CTL=$HOME/e2e/ctl
n=0

fail() { echo "FAIL: $*"; echo "--- status"; cat "$CTL/status.json" 2>/dev/null; echo; exit 1; }
pass() { echo "ok: $*"; }

cleanup() {
    pkill -f 'Rivulet.app/Contents/MacOS/Rivulet' 2>/dev/null || true
    pkill -f 'http.server 17893' 2>/dev/null || true
    if [ -f /Library/LaunchDaemons/dev.rivulet.service.plist ] || [ -f /Library/LaunchDaemons/rivulet.plist ]; then
        $S /usr/local/libexec/rivulet/rivulet service uninstall --purge >/dev/null 2>&1 || true
    fi
    # Device settings another test left would win over the ones of the configuration below.
    $S rm -rf /usr/local/etc/rivulet /usr/local/var/lib/rivulet
    rm -rf "$CTL"
}

# Waits until a Python expression over the status (`s`) holds.
wait_for() {
    what="$1"
    expr="$2"
    limit="${3:-60}"
    i=0
    while [ $i -lt $((limit * 2)) ]; do
        if [ -f "$CTL/status.json" ] && /usr/bin/python3 -c "import json,sys; s=json.load(open('$CTL/status.json')); sys.exit(0 if ($expr) else 1)" 2>/dev/null; then
            pass "$what"
            return 0
        fi
        sleep 0.5
        i=$((i + 1))
    done
    fail "$what"
}

cmd() {
    n=$((n + 1))
    echo "$n $1" >> "$CTL/command"
}

launch() {
    n=0
    rm -rf "$CTL"
    mkdir -p "$CTL"
    : > "$CTL/command"
    "$1/Contents/MacOS/Rivulet" -e2eHeadless YES -e2eAdminRunner sudo -e2eControl "$CTL" > "$HOME/e2e/$2.log" 2>&1 &
}

owner() { stat -f '%Su:%Sg %Lp' "$1"; }

cleanup
trap cleanup EXIT

# The user's existing configuration, with a rule set next to it by a relative path.
mkdir -p "$HOME/.config/rivulet/rules"
# The VM has no one logged in at the console, so `--allow-console-user` lets no one in;
# the test user is named instead. On a real Mac the console user is the one using the app.
me=$(id -un)
cat > "$HOME/.config/rivulet/config.jsonc" <<EOF
{
  "control": { "unix_users": ["$me"] },
  "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 17891 }],
  "outbounds": [{ "type": "direct", "tag": "direct" }],
  "route": {
    "rule_sets": [{ "tag": "local", "type": "local", "format": "source", "path": "rules/local.json" }],
    "rules": [{ "rule_set": ["local"], "outbound": "direct" }],
    "final": "direct"
  }
}
EOF
echo '{ "version": 3, "rules": [{ "domain_suffix": ["example.org"] }] }' > "$HOME/.config/rivulet/rules/local.json"
mkdir -p "$HOME/e2e/www" && echo hello > "$HOME/e2e/www/index.html"
(cd "$HOME/e2e/www" && /usr/bin/python3 -m http.server 17893 --bind 127.0.0.1 >/dev/null 2>&1 &)
utun_before=$(ifconfig -l | tr ' ' '\n' | grep -c utun || true)

runs() { /usr/bin/python3 -c "import json; print(json.load(open('$CTL/status.json'))['admin_runs'])"; }

# 1. First launch, no system configuration: set up from the existing one.
launch "$A" A
wait_for "the app starts in admin mode without a system configuration" "s['admin_mode'] and not s['has_config'] and s['state']=='off'"
cmd setup-existing
wait_for "the service runs and the app is connected to the bundled kernel" "s['state']=='on' and s['connected'] and s['kernel_build']==s['bundled_build'] and not s['busy']" 90
[ "$(runs)" = 1 ] || fail "the first install asked for the password $(runs) times"
pass "one password prompt set up the configuration and the service"
[ "$(owner /usr/local/etc/rivulet)" = "root:wheel 755" ] || fail "config dir is $(owner /usr/local/etc/rivulet)"
[ "$(owner /usr/local/etc/rivulet/rules)" = "root:wheel 755" ] || fail "rules dir is $(owner /usr/local/etc/rivulet/rules)"
[ "$(stat -f %Su /usr/local/etc/rivulet/config.jsonc)" = "$(id -un)" ] || fail "config.jsonc is not the user's"
[ "$(stat -f %Su /usr/local/etc/rivulet/rules/local.json)" = "$(id -un)" ] || fail "the rule set is not the user's"
pass "directories root:wheel 0755, files the user's"
grep -q -- '--allow-console-user' /Library/LaunchDaemons/dev.rivulet.service.plist || fail "the service does not allow the console user"
$S launchctl print system/dev.rivulet.service | grep -q 'state = running' || fail "launchd does not run the service"
pass "launchd runs the service with --allow-console-user"
[ "$(owner /usr/local/libexec/rivulet/login-item)" = "root:wheel 755" ] || fail "what takes back the login item is $(owner /usr/local/libexec/rivulet/login-item)"
codesign -dv /usr/local/libexec/rivulet/login-item 2>&1 | grep -q '^Identifier=dev.rivulet.Rivulet$' || fail "it is not the app to the system"
[ "$(curl -sS --max-time 10 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/)" = hello ] || fail "no traffic through the kernel"
pass "traffic goes through the kernel"

# The running kernel's process, as it reports it (`daemon.info`).
kernel_pid() {
    pid=$(/usr/bin/python3 -c "import json; print(json.load(open('$CTL/status.json'))['pid'])")
    [ "$pid" != 0 ] || fail "no kernel process reported"
    echo "$pid"
}
signed() { codesign -dv "$1" 2>&1 | grep -q 'TeamIdentifier=[A-Z0-9]\{10\}'; }

# 2. Stop: the kernel goes on standby. The service stays, nothing listens, no password.
installed_runs=$(runs)
before=$(kernel_pid)
cmd off
wait_for "the switch puts the kernel on standby" "s['state']=='on' and s['standby'] and s['connected'] and not s['busy']" 60
[ -f /Library/LaunchDaemons/dev.rivulet.service.plist ] || fail "the service definition went"
$S launchctl print system/dev.rivulet.service | grep -q 'state = running' || fail "launchd no longer runs the service"
[ "$(kernel_pid)" = "$before" ] || fail "the kernel was replaced"
! curl -s --max-time 3 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/ >/dev/null || fail "the port still answers"
[ "$(ifconfig -l | tr ' ' '\n' | grep -c utun || true)" = "$utun_before" ] || fail "a utun interface was left behind"
[ "$(runs)" = "$installed_runs" ] || fail "stopping asked for the password"
pass "standby: the service runs, the port is closed, no interface, no password"

# 3. Start again: resumes, no password.
cmd on
wait_for "the switch resumes the kernel" "s['state']=='on' and not s['standby'] and s['connected'] and not s['busy']" 60
[ "$(runs)" = "$installed_runs" ] || fail "starting asked for the password"
[ "$(curl -sS --max-time 10 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/)" = hello ] || fail "no traffic after resuming"
pass "resumed without the password, traffic flows"

# 4. A newer app: the running service is upgraded in place, by itself when the kernel can check the
# signature; otherwise the app offers it, and the password is asked for.
supervisor=$($S launchctl print system/dev.rivulet.service | awk '/^\tpid = / {print $3}')
cmd quit
sleep 2
! pgrep -f "$A/Contents/MacOS/Rivulet" >/dev/null || fail "app A did not quit"
launch "$B" B
before_runs=0
if ! { signed "$A" && signed "$B"; }; then
    wait_for "app B sees the older kernel running" "s['connected'] and s['kernel_update']!='' and s['kernel_build']!=s['bundled_build']" 60
    cmd update-kernel
fi
wait_for "the kernel is updated to app B's" "s['connected'] and s['kernel_build']==s['bundled_build'] and s['kernel_update']=='' and not s['busy']" 120
after=$($S launchctl print system/dev.rivulet.service | awk '/^\tpid = / {print $3}')
[ "$supervisor" = "$after" ] || fail "the supervisor was restarted ($supervisor -> $after), not upgraded in place"
[ "$(curl -sS --max-time 10 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/)" = hello ] || fail "no traffic after the update"
[ "$(/usr/local/libexec/rivulet/rivulet --version)" = "rivulet $(/usr/bin/python3 -c "import json; print(json.load(open('$CTL/status.json'))['bundled_build'])")" ] || fail "the service's program is not app B's kernel"
if signed "$A" && signed "$B"; then
    [ "$(runs)" = "$before_runs" ] || fail "a team-signed update asked for the password"
    pass "upgraded in place by the kernel itself: no password, launchd's process unchanged, traffic flows"
else
    [ "$(runs)" = "$((before_runs + 1))" ] || fail "an ad-hoc update did not fall back to the password"
    pass "upgraded in place with the password (ad-hoc builds): launchd's process unchanged, traffic flows"
fi

# 5. Restart on the same kernel: team-signed, the kernel asks its supervisor (same process).
before_runs=$(runs)
before=$(kernel_pid)
cmd restart-kernel
wait_for "the kernel restarts" "s['connected'] and s['kernel_build']==s['bundled_build'] and not s['busy'] and s['pid']!=$before" 90
if signed "$B"; then
    [ "$(runs)" = "$before_runs" ] || fail "a team-signed restart asked for the password"
    after=$($S launchctl print system/dev.rivulet.service | awk '/^\tpid = / {print $3}')
    [ "$supervisor" = "$after" ] || fail "the supervisor's process changed ($supervisor -> $after)"
    pass "restarted by the supervisor without the password"
else
    pass "restarted with the password (ad-hoc build)"
fi
[ "$(curl -sS --max-time 10 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/)" = hello ] || fail "no traffic after the restart"

# 6. Uninstall on standby: the service and its files go, nothing is left in the network.
cmd off
wait_for "on standby before uninstalling" "s['standby'] and not s['busy']" 60
before_runs=$(runs)
cmd uninstall
wait_for "the service is uninstalled" "s['state']=='off' and not s['busy']" 60
[ "$(runs)" = "$((before_runs + 1))" ] || fail "uninstalling did not ask for the password"
[ ! -f /Library/LaunchDaemons/dev.rivulet.service.plist ] || fail "the service definition is still there"
! pgrep -f '/usr/local/libexec/rivulet/rivulet' >/dev/null || fail "a kernel still runs"
! curl -s --max-time 3 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/ >/dev/null || fail "the port still answers"
[ "$(ifconfig -l | tr ' ' '\n' | grep -c utun || true)" = "$utun_before" ] || fail "a utun interface was left behind"
pass "service gone, port closed, no interface left"

# 7. Installed again: the kept state says standby, the start resumes it.
cmd on
wait_for "installed again and running" "s['state']=='on' and s['connected'] and not s['standby'] and not s['busy']" 90
[ "$(curl -sS --max-time 10 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/)" = hello ] || fail "no traffic after installing again"
pass "installing again resumes the kept standby"

# 8. A service installed from the command line does not become the App's when the App uses it or
# installs its kernel over it, so it stays when the App goes.
apps=/usr/local/var/lib/rivulet/apps.json
$S test -f "$apps" || fail "the App's service does not know the app"
cp "$B/Contents/Helpers/rivulet" "$HOME/e2e/rivulet"
$S "$HOME/e2e/rivulet" service uninstall >/dev/null
$S "$HOME/e2e/rivulet" service install --allow-console-user >/dev/null
wait_for "the app uses the service of the command line" "s['state']=='on' and s['connected'] and not s['busy']" 60
sleep 2
! $S test -f "$apps" || fail "the app took over the service of the command line by connecting"
$S "$B/Contents/Helpers/rivulet" service install --allow-console-user >/dev/null
! $S test -f "$apps" || fail "the app took over the service of the command line by updating it"
pass "a service from the command line stays one"
cmd uninstall
wait_for "it is uninstalled" "s['state']=='off' and not s['busy']" 60
cmd on
wait_for "the app's own again" "s['state']=='on' and s['connected'] and not s['busy']" 90

# Uninstalled with everything: nothing is left of it, and the app can start over.
before_runs=$(runs)
cmd uninstall-all
wait_for "it is uninstalled with its configuration" "s['state']=='off' and not s['busy'] and not s['has_config']" 60
[ "$(runs)" = "$((before_runs + 1))" ] || fail "uninstalling everything did not ask for the password once"
for left in /usr/local/etc/rivulet /usr/local/libexec/rivulet /usr/local/var/lib/rivulet /var/run/rivulet /Library/LaunchDaemons/dev.rivulet.service.plist; do
    ! $S test -e "$left" || fail "$left is left"
done
pass "uninstalled with everything: nothing is left"
cmd setup-existing
wait_for "it is set up anew" "s['state']=='on' and s['connected'] and not s['busy']" 90

# 9. The App deleted: the service leaves by itself, the user's configuration stays. Killing the
# supervisor meanwhile only has launchd start it again.
$S grep -q "$B" "$apps" || fail "the service does not know the app"
cmd quit
sleep 2
rm -rf "$A" "$B"
sleep 5
[ "$(curl -sS --max-time 10 -x socks5h://127.0.0.1:17891 http://127.0.0.1:17893/)" = hello ] || fail "the service left at once, not after a while"
$S pkill -9 -f ' supervise --config '
i=0
while [ -f /Library/LaunchDaemons/dev.rivulet.service.plist ] && [ $i -lt 120 ]; do sleep 1; i=$((i + 1)); done
[ ! -f /Library/LaunchDaemons/dev.rivulet.service.plist ] || fail "the service outlived its app"
sleep 3
! pgrep -f '/usr/local/libexec/rivulet/rivulet' >/dev/null || fail "a kernel still runs without its app"
[ ! -e /usr/local/libexec/rivulet ] || fail "the service's program is still there"
[ "$(ifconfig -l | tr ' ' '\n' | grep -c utun || true)" = "$utun_before" ] || fail "a utun interface was left behind"
[ -f /usr/local/etc/rivulet/config.jsonc ] || fail "the configuration went with the app"
pass "the app was deleted: the service left after ${i}s, the configuration stays"
echo "PASS"
VM
