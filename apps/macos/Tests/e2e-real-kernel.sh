#!/bin/bash
# Run inside the disposable sandbox-mac VM. Build the kernel and run swift test list first.
# From apps/macos: Tests/e2e-real-kernel.sh <rivulet CLI> <Rivulet executable> [test name ...]
# All cases use private config, state and socket paths. The capture cases temporarily change
# the VM's system proxy and install a route to the documentation-only 198.51.100.0/24.
set -eu

kernel=$1
app=$2
shift 2
if [[ "$(/usr/sbin/scutil --get LocalHostName)" != lima-sandbox-mac ||
      "$(stat -f %Su /dev/console)" != _windowserver ]]; then
    echo "Run this on sandbox-mac without a graphical login."
    exit 1
fi
export SUDO_ASKPASS="${SUDO_ASKPASS:-$HOME/bin/askpass}"
sudo -A /usr/bin/true
cd "$(dirname "$0")/.."
if [[ $# == 0 ]]; then
    set -- showsSwitchesAndTests firstRuleEditCanBeUndone firstRuleStaysUnderHeading previewsMixedDestinations diagnosesRealRoutes importsClashWithComments importsNodesOnlySubscription \
        previewsAndSavesSourceCleaning switchesUpdatesAndTakesOverManagedConfig showsManagedFirstFetchPending \
        editsAConfigurationNotInUse editsASubscriptionNotInUse changesAGroupOfASubscription \
        pointsARuleAtANodeOfASubscription addsANodeToASubscription sendsAConnectionElsewhereForAWhile \
        captureTunShutdown captureProxyShutdown captureSwitchAndRestore
fi

logs=$(mktemp -d /tmp/rv-app.XXXXXX)
echo "Logs: $logs"
"$kernel" --version
server_pid=
app_pid=
kernel_job=
root_case=
case_dir=
stop_processes() {
    if [[ -n "$app_pid" ]]; then
        kill -TERM "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
        app_pid=
    fi
    if [[ -n "$kernel_job" ]]; then
        if [[ -n "$root_case" && -s "$case_dir/kernel.pid" ]]; then
            sudo -A /bin/kill -TERM "$(cat "$case_dir/kernel.pid")" 2>/dev/null || true
        else
            kill -TERM "$kernel_job" 2>/dev/null || true
        fi
        wait "$kernel_job" 2>/dev/null || true
        kernel_job=
    fi
    if [[ -n "$server_pid" ]]; then
        kill -TERM "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
        server_pid=
    fi
}
trap stop_processes EXIT

write_config() {
    mkdir -p "$case_dir/state"
    case "$1" in
        showsSwitchesAndTests)
            cp Tests/e2e-kernel.jsonc "$case_dir/config.jsonc"
            cp Tests/e2e-kernel.device.json "$case_dir/state/device.jsonc"
            return
            ;;
        capture*)
            tun=',"capture":{"tun":true},"tun":{"name":"vpn","address":["172.19.0.1/30"],"auto_route":true,"system_dns":false,"route_address":["198.51.100.0/24"]}'
            ;;
        *) tun= ;;
    esac
    cat > "$case_dir/state/device.jsonc" <<DEVICE
{
  "control": {"unix_users": ["$(id -un)"]},
  "proxy": {"name": "mixed-in", "port": 17890}$tun
}
DEVICE
    if [[ "$1" == showsManagedFirstFetchPending ]]; then
        routing='"managed":{"url":"http://127.0.0.1:17880/pending.yaml"}'
    else
        routing='"nodes":[
            {"type":"socks","name":"offline-node","server":"127.0.0.1:17999"}
          ],
          "rules":[
            {"name":"deny test port","port":17998,"action":"reject"},
            {"ip_cidr":"192.0.2.1/32","to":"offline-node"}
          ],
          "final":"direct",
          "dns":{"strategy":"ipv4_only","hosts":{"app-diagnose.test":["127.0.0.1"]}}'
    fi
    if [[ "$1" == previewsAndSavesSourceCleaning ]]; then
        routing="$routing, \"subscriptions\":[{\"type\":\"remote\",\"name\":\"relay-source\",\"url\":\"http://127.0.0.1:17880/nodes.yaml\"}]"
    fi
    cat > "$case_dir/config.jsonc" <<CONFIG
// keep local settings
{
  // keep latency test
  "latency_test": {"url": "http://127.0.0.1:17880/profile.yaml"},
  $routing
}
CONFIG
}

network_snapshot() {
    local service
    /usr/sbin/scutil --proxy
    service=$(printf '%s\n' 'show State:/Network/Global/IPv4' quit |
        /usr/sbin/scutil | awk '$1 == "PrimaryService" { print $3 }')
    if [[ -n "$service" ]]; then
        printf '%s\n' "get /NetworkServices/$service/Proxies" d.show quit | /usr/sbin/scutil --prefs
    fi
    /usr/sbin/netstat -rn -f inet | awk '$1 == "198.51.100" || $1 == "198.51.100/24" || $1 == "198.51.100.0/24"'
}

run_case() {
    name=$1
    case_dir="$logs/$name"
    mkdir -p "$case_dir/http" "$case_dir/app"
    cat > "$case_dir/http/profile.yaml" <<'PROFILE'
# name: 示例机场
proxies:
  - {name: Relay, type: http, server: 127.0.0.1, port: 17997}
proxy-groups:
  - {name: Proxy, type: select, proxies: [Relay]}
rules:
  - DST-PORT,17997,Proxy
  - SRC-GEOIP,CN,DIRECT
  - MATCH,DIRECT
PROFILE
    cat > "$case_dir/http/nodes.yaml" <<'NODES'
proxies:
  - {name: Keep, type: http, server: 127.0.0.1, port: 17997}
  - {name: Drop, type: http, server: 127.0.0.1, port: 17996}
NODES
    write_config "$name"
    cp "$case_dir/config.jsonc" "$case_dir/config-before.jsonc"
    /usr/bin/python3 -u -m http.server 17880 --bind 127.0.0.1 --directory "$case_dir/http" > "$case_dir/http.log" 2>&1 &
    server_pid=$!
    for ((i=0; i<100; i++)); do
        if /usr/bin/curl --noproxy '*' -fsS http://127.0.0.1:17880/profile.yaml >/dev/null 2>&1; then break; fi
        if ! kill -0 "$server_pid" 2>/dev/null; then echo "Fixture HTTP server failed"; return 1; fi
        sleep 0.1
    done
    # Unix domain socket paths are limited to 103 bytes on macOS.
    socket_dir=$(mktemp -d "$logs/s.XXXXXX")
    args=(--config-dir "$case_dir" --state-dir "$case_dir/state"
        --cache-dir "$case_dir/cache" --runtime-dir "$socket_dir" run --config "$case_dir/config.jsonc")
    if [[ "$name" == capture* ]]; then
        root_case=yes
        network_snapshot > "$case_dir/network-before.log"
        sudo -A /bin/sh -c 'echo "$$" > "$1"; shift; exec "$@"' sh "$case_dir/kernel.pid" \
            "$kernel" "${args[@]}" > "$case_dir/kernel.log" 2>&1 &
    else
        root_case=
        "$kernel" "${args[@]}" > "$case_dir/kernel.log" 2>&1 &
    fi
    kernel_job=$!
    "$app" -e2eHeadless YES -e2eControl "$case_dir/app" -socketPath "$socket_dir/control.sock" \
        > "$case_dir/app.log" 2>&1 &
    app_pid=$!
    for ((i=0; i<150; i++)); do
        if /usr/bin/grep -q '"connected":true' "$case_dir/app/status.json" 2>/dev/null &&
            /usr/bin/grep -Eq '"pid":[1-9][0-9]*' "$case_dir/app/status.json"; then
            break
        fi
        if ! kill -0 "$kernel_job" 2>/dev/null || ! kill -0 "$app_pid" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! /usr/bin/grep -q '"connected":true' "$case_dir/app/status.json" 2>/dev/null ||
       ! /usr/bin/grep -Eq '"pid":[1-9][0-9]*' "$case_dir/app/status.json"; then
        echo "FAIL $name (headless app did not connect)"
        return 1
    fi
    echo "Headless $name: $(cat "$case_dir/app/status.json")"
    rc=0
    RIVULET_E2E_SOCKET="$socket_dir/control.sock" RIVULET_E2E_FIXTURES="$case_dir" \
        swift test --skip-build --disable-xctest --filter "$name" > "$case_dir/test.log" 2>&1 || rc=$?
    if ! /usr/bin/grep -q "Test $name()" "$case_dir/test.log"; then
        echo "FAIL $name (test did not run)"
        rc=1
    fi
    if [[ "$name" == capture*Shutdown ]]; then network_snapshot > "$case_dir/network-active.log"; fi
    stop_processes
    if [[ -n "$root_case" ]]; then network_snapshot > "$case_dir/network-after.log"; fi
    # The external-change case deliberately edits macOS settings. Shutdown is checked
    # against the original settings in separate cases without such an edit.
    if [[ "$name" == capture*Shutdown ]]; then
        if ! diff -u "$case_dir/network-before.log" "$case_dir/network-after.log"; then
            echo "FAIL $name (network settings were not restored on stop)"
            rc=1
        elif cmp -s "$case_dir/network-before.log" "$case_dir/network-active.log"; then
            echo "FAIL $name (no active network change before stop)"
            rc=1
        else
            echo "PASS $name (network settings restored on stop)"
        fi
    fi
    return "$rc"
}

failed=0
for test in "$@"; do
    if run_case "$test"; then
        echo "PASS $test"
    else
        echo "FAIL $test ($logs/$test)"
        failed=1
        stop_processes
    fi
done
exit "$failed"
