#!/usr/bin/env bash
# Builds the iOS app with its network extension:
#
#   scripts/build.sh sim      for the Simulator (unsigned), into build/sim
#   scripts/build.sh device   for devices, signed with the team of Config/Local.xcconfig
#
# Add --local-build=N to show a build number alongside the version on test copies.
# Builds the kernel first (scripts/build-ios.sh at the repository root, debug unless
# --release) unless --no-kernel, then generates the Xcode project with XcodeGen. The
# app is built with the Debug configuration, or Release with --release. --unsigned builds for devices without provisioning.
set -euo pipefail

local_build=
unsigned=0
kind=${1:-sim}
shift || true
kernel=1
profile=--debug
configuration=Debug
for arg in "$@"; do
  case "$arg" in
    --local-build=*)
      local_build=${arg#*=}
      [[ $local_build =~ ^[1-9][0-9]*$ ]] || { echo "expected a positive build number" >&2; exit 2; } ;;
    --unsigned) unsigned=1 ;;
    --no-kernel) kernel= ;;
    --release) profile= configuration=Release ;;
    *) echo "unknown option $arg" >&2; exit 2 ;;
  esac
done
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}

case "$kind" in
  sim) target=aarch64-apple-ios-sim; destination='generic/platform=iOS Simulator' ;;
  device) target=aarch64-apple-ios; destination='generic/platform=iOS' ;;
  *) echo "usage: scripts/build.sh sim|device [--release] [--no-kernel] [--unsigned] [--local-build=N]" >&2; exit 2 ;;
esac
# shellcheck disable=SC2086
[ -n "$kernel" ] && "$root/scripts/build-ios.sh" $profile "$target"
cd "$here"
xcodegen --quiet
args=(-project Rivulet.xcodeproj -scheme Rivulet -configuration "$configuration" -destination "$destination" -derivedDataPath build/$kind)
if [ "$kind" = sim ] || [ "$unsigned" = 1 ]; then
  args+=(CODE_SIGNING_ALLOWED=NO)
else
  if ! grep -qs '^DEVELOPMENT_TEAM *= *[A-Z0-9]' Config/Local.xcconfig; then
    echo "put DEVELOPMENT_TEAM = <your team ID> into Config/Local.xcconfig" >&2
    exit 1
  fi
  args+=(-allowProvisioningUpdates)
fi
# Apply only to this invocation, including all three extensions. A subsequent
# ordinary build from the same generated project must not inherit the number.
if [[ -n $local_build ]]; then
  args+=(CURRENT_PROJECT_VERSION="$local_build" RIVULET_LOCAL_BUILD="$local_build")
fi
xcodebuild -jobs 4 "${args[@]}" build | grep -E 'error|warning: .*/apps/ios/|BUILD'
sdk=iphoneos
[ "$kind" = sim ] && sdk=iphonesimulator
app="build/$kind/Build/Products/$configuration-$sdk/Rivulet.app"
test -d "$app"
echo "built $app"
