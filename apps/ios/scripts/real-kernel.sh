#!/bin/bash
# RealKernelTests in the Simulator: the kernel the app carries, then `rivulet run` outside it, which
# changes nothing on this Mac: private directories, a proxy on loopback, no TUN interface.
# From apps/ios, after scripts/build.sh: scripts/real-kernel.sh <rivulet CLI> <simulator name> [test]
# HEADSCALE="<headscale> -c <its config>", of one that serves http://127.0.0.1:18080 and has the user
# `test`: the test of the Tailscale login runs too.
set -euo pipefail

kernel=$(cd "$(dirname "$1")" && pwd)/$(basename "$1") simulator=$2
cd "$(dirname "$0")/.."
# Unix domain socket paths are limited to 103 bytes.
dir=$(mktemp -d /tmp/rv-ios.XXXXXX)
jobs=()
trap 'kill "${jobs[@]}" 2>/dev/null || true; wait 2>/dev/null || true; echo "Logs: $dir"' EXIT

/usr/bin/python3 -u scripts/real_kernel.py "$kernel" "$simulator" "$dir" > "$dir/around.log" 2>&1 & jobs+=($!)

mkdir -p "$dir/config" "$dir/state" "$dir/run"
echo '{"proxy":{"name":"mixed-in","port":17890}}' > "$dir/state/device.jsonc"
echo '{"final":"direct"}' > "$dir/config/config.jsonc"
"$kernel" --config-dir "$dir/config" --state-dir "$dir/state" --cache-dir "$dir/cache" --runtime-dir "$dir/run" \
    run --config "$dir/config/config.jsonc" > "$dir/kernel.log" 2>&1 & jobs+=($!)
for ((i = 0; i < 100; i++)); do [[ -S $dir/run/control.sock ]] && break; sleep 0.1; done
[[ -S $dir/run/control.sock ]] || { cat "$dir/kernel.log"; exit 1; }
while sleep 1; do
    /usr/bin/curl -sN --noproxy '' -x http://127.0.0.1:17890 http://127.0.0.1:17880/held >/dev/null 2>&1 || true
done & jobs+=($!)

[[ -z ${HEADSCALE:-} ]] || export TEST_RUNNER_RIVULET_HEADSCALE=1
# What an earlier run left in the app's preferences goes with it.
xcrun simctl bootstatus "$simulator" -b >/dev/null
xcrun simctl uninstall "$simulator" dev.rivulet.ios
TEST_RUNNER_RIVULET_PROFILE=http://127.0.0.1:17880/profile.yaml TEST_RUNNER_RIVULET_SOCKET=$dir/run/control.sock \
    TEST_RUNNER_RIVULET_PHONE=$dir/phone/control.sock \
    xcodebuild test -project Rivulet.xcodeproj -scheme Rivulet -destination "platform=iOS Simulator,name=$simulator" \
    -derivedDataPath build/sim -jobs 4 CODE_SIGNING_ALLOWED=NO -parallel-testing-enabled NO \
    -resultBundlePath "$dir/result.xcresult" "-only-testing:RivuletUITests/RealKernelTests${3:+/$3}" |
    tee "$dir/xcodebuild.log" | grep -E "error:|^Test Case|\*\* TEST"
