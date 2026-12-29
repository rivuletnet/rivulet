#!/usr/bin/env bash
# Builds the kernel library for Android (crates/embed) and its Kotlin bindings:
#
#   <out>/jniLibs/<abi>/librivulet_embed.so   one per target, for the app's jniLibs
#   <out>/kotlin/dev/rivulet/embed/rivulet_embed.kt   the UniFFI bindings (they load
#                                                     the library with JNA)
#   <out>/tests/<abi>/<test>             with --tests: rivulet-embed's test programs
#
# Usage: scripts/build-android.sh [--debug] [--out DIR] [--features LIST] [--tests] [--no-bindings] [TARGET...]
#   TARGET   aarch64-linux-android (phones) and/or x86_64-linux-android (the
#            emulator); both by default
#   --debug  a debug build instead of release
#   --out    where to put the results; target/android by default
#   --features  Cargo features of rivulet-embed instead of the default (every
#            protocol), for example "naive,snell"
#   --tests  also build rivulet-embed's test programs, to run on a device or
#            the emulator with adb (crates/embed/tests/device.rs needs root)
#   --no-bindings  skip the host build and remove any previous Kotlin bindings
#
# Needs the Android NDK: ANDROID_NDK_HOME (or ANDROID_NDK_ROOT) pointing at it.
# BoringSSL is built with the NDK's CMake toolchain, so CMake must be installed.
set -euo pipefail

api=31 # minSdk of the app
profile=release
out=
features=
tests=
bindings=1
targets=()
while [ $# -gt 0 ]; do
  case "$1" in
    --debug) profile=debug ;;
    --out) out="$2"; shift ;;
    --features) features="$2"; shift ;;
    --tests) tests=1 ;;
    --no-bindings) bindings= ;;
    -h|--help) sed -n '2,21p' "$0"; exit 0 ;;
    -*) echo "unknown option $1" >&2; exit 2 ;;
    *) targets+=("$1") ;;
  esac
  shift
done
[ ${#targets[@]} -gt 0 ] || targets=(aarch64-linux-android x86_64-linux-android)

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
out=${out:-$root/target/android}
ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}
if [ -z "$ndk" ] || [ ! -d "$ndk/toolchains/llvm/prebuilt" ]; then
  echo "set ANDROID_NDK_HOME to the Android NDK" >&2
  exit 1
fi
export ANDROID_NDK_HOME=$ndk
case "$(uname -s)" in
  Linux) host=linux-x86_64 ;;
  Darwin) host=darwin-x86_64 ;; # universal binaries on Apple silicon too
  *) echo "unsupported build host $(uname -s)" >&2; exit 1 ;;
esac
bin=$ndk/toolchains/llvm/prebuilt/$host/bin

cargo_args=(-p rivulet-embed --lib --locked)
[ "$profile" = release ] && cargo_args+=(--release)
[ -n "$features" ] && cargo_args+=(--no-default-features --features "$features")

for target in "${targets[@]}"; do
  case "$target" in
    aarch64-linux-android) abi=arm64-v8a ;;
    x86_64-linux-android) abi=x86_64 ;;
    *) echo "unsupported target $target" >&2; exit 2 ;;
  esac
  env_target=$(echo "$target" | tr '[:lower:]-' '[:upper:]_')
  cc_target=$(echo "$target" | tr '-' '_')
  # C code is compiled by the NDK's plain clang, which the build scripts give
  # the target: BoringSSL's CMake build uses the NDK's toolchain file, which
  # picks that same compiler (another one makes CMake reconfigure and fail).
  export "CC_$cc_target=$bin/clang"
  export "CXX_$cc_target=$bin/clang++"
  export "AR_$cc_target=$bin/llvm-ar"
  export "CARGO_TARGET_${env_target}_LINKER=$bin/$target$api-clang"
  # The NDK's headers refuse a target without an API level; a later
  # `--target` wins over the one the build scripts give.
  export "CFLAGS_$cc_target=--target=$target$api ${RIVULET_C_PREFIX_MAP:-}"
  export "CXXFLAGS_$cc_target=--target=$target$api ${RIVULET_C_PREFIX_MAP:-}"
  export "BINDGEN_EXTRA_CLANG_ARGS_$cc_target=--target=$target$api"
  # BoringSSL's C++ runtime is linked in statically, so the app ships one
  # library instead of also bundling libc++_shared.so.
  export "BORING_BSSL_RUST_CPPLIB_$cc_target=c++_static"
  export "CARGO_TARGET_${env_target}_RUSTFLAGS=-C link-arg=-lc++abi ${RIVULET_RUST_PREFIX_MAP:-}"
  cargo build "${cargo_args[@]}" --target "$target"
  lib=target/$target/$profile/librivulet_embed.so
  mkdir -p "$out/jniLibs/$abi"
  cp "$lib" "$out/jniLibs/$abi/"
  if [ -n "$tests" ]; then
    test_args=(-p rivulet-embed --tests --no-run --locked --target "$target")
    [ "$profile" = release ] && test_args+=(--release)
    rm -rf "$out/tests/$abi"
    mkdir -p "$out/tests/$abi"
    cargo test "${test_args[@]}" 2>&1 | tee /dev/stderr |
      sed -n 's/^ *Executable tests\/\([a-z_]*\)\.rs (\(.*\))$/\1 \2/p' |
      while read -r name path; do cp "$path" "$out/tests/$abi/$name"; done
  fi
done

rm -rf -- "$out/kotlin"
if [ -n "$bindings" ]; then
  # The API is the same for every target. Read it from a host build because
  # release builds strip the metadata UniFFI reads.
  host_args=(-p rivulet-embed --lib --locked)
  [ -n "$features" ] && host_args+=(--no-default-features --features "$features")
  cargo build "${host_args[@]}"
  host_lib=target/debug/librivulet_embed.so
  [ "$(uname -s)" = Darwin ] && host_lib=target/debug/librivulet_embed.dylib
  cargo run --locked -q -p rivulet-embed --features bindgen --bin uniffi-bindgen -- \
    generate --library "$host_lib" --language kotlin --out-dir "$out/kotlin" --no-format
fi
echo "built into $out:"
find "$out" -type f | sed "s|^$out/|  |" | sort
