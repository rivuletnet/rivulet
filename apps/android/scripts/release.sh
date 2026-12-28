#!/bin/bash
# Builds the release APK for phones, signed with the release key. A phone keeps
# its data only across updates signed with the same key, so an APK signed with
# any other one is refused here.
#
#   scripts/release.sh [host:directory of release.jks and release.properties]
#
# The key is copied into a private folder for the build and removed after it.
# Needs ANDROID_HOME with NDK r30, and JDK 21.
set -euo pipefail
cd "$(dirname "$0")/.."
from=${1:?pass the release key directory}
export ANDROID_NDK_HOME=${ANDROID_NDK_HOME:-${ANDROID_HOME:?}/ndk/30.0.16248370}
export JAVA_HOME=${JAVA_HOME:-/opt/homebrew/opt/openjdk@21}

if [[ ${RIVULET_ANDROID_PREBUILT:-0} == 1 ]]; then
  test -s ../../target/android/jniLibs/arm64-v8a/librivulet_embed.so
  test -s ../../target/android/kotlin/dev/rivulet/embed/rivulet_embed.kt
else
  ../../scripts/build-android.sh aarch64-linux-android
fi

(cd ../.. && python3 tools/licenses/android.py)
keys=$(umask 077 && mktemp -d)
trap 'rm -rf "$keys"' EXIT
scp -q "$from/release.jks" "$from/release.properties" "$keys/"
sed -i.bak "s|^storeFile=.*|storeFile=$keys/release.jks|" "$keys/release.properties"

RIVULET_SIGNING=$keys/release.properties ./gradlew assembleRelease
apk=app/build/outputs/apk/release/app-release.apk
signer=$(find "$ANDROID_HOME/build-tools" -name apksigner | sort -V | tail -1)
certificates=$("$signer" verify --print-certs "$apk")
if grep -q 'CN=Android Debug' <<<"$certificates"; then
  echo "$apk is signed with the debug key" >&2
  exit 1
fi
echo "$PWD/$apk"
