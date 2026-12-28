#!/usr/bin/env bash
# Builds the kernel library for iOS (crates/embed) and its Swift bindings:
#
#   <out>/RivuletEmbedFFI.xcframework   the static library for devices
#                                       (aarch64-apple-ios) and the Simulator
#                                       (aarch64-apple-ios-sim), with the C
#                                       header and module map of the bindings
#   <out>/swift/RivuletEmbed.swift      the UniFFI bindings, compiled into the
#                                       target that links the framework
#
# Usage: scripts/build-ios.sh [--debug] [--out DIR] [--features LIST] [TARGET...]
#   TARGET   aarch64-apple-ios (devices) and/or aarch64-apple-ios-sim (the
#            Simulator, for building and screenshots only); both by default
#   --debug  a debug build instead of release
#   --out    where to put the results; target/ios by default
#   --features  Cargo features of rivulet-embed instead of the default (every
#            protocol), for example "naive,snell"
#
# Needs Xcode (the iOS SDKs and xcodebuild) and CMake for BoringSSL. Whoever
# links the library also links libc++ (BoringSSL is C++), which the Xcode
# project of apps/ios does.
set -euo pipefail

profile=release
out=
features=
targets=()
while [ $# -gt 0 ]; do
  case "$1" in
    --debug) profile=debug ;;
    --out) out="$2"; shift ;;
    --features) features="$2"; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    -*) echo "unknown option $1" >&2; exit 2 ;;
    *) targets+=("$1") ;;
  esac
  shift
done
[ ${#targets[@]} -gt 0 ] || targets=(aarch64-apple-ios aarch64-apple-ios-sim)

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
out=${out:-$root/target/ios}
# The deployment target of apps/ios; C code and Rust agree on it.
export IPHONEOS_DEPLOYMENT_TARGET=27.0

feature_args=()
[ -n "$features" ] && feature_args=(--no-default-features --features "$features")
cargo_args=(-p rivulet-embed --lib --locked "${feature_args[@]+"${feature_args[@]}"}")
[ "$profile" = release ] && cargo_args+=(--release)

libs=()
for target in "${targets[@]}"; do
  case "$target" in
    aarch64-apple-ios | aarch64-apple-ios-sim) ;;
    *) echo "unsupported target $target" >&2; exit 2 ;;
  esac
  # Only the static library: the crate's other type, the Android cdylib,
  # cannot link without the app's symbols here.
  cargo rustc "${cargo_args[@]}" --target "$target" --crate-type staticlib
  libs+=("target/$target/$profile/librivulet_embed.a")
done

# The bindings describe the API, which is the same for every target. They are
# read from a build for this machine: release builds strip the metadata UniFFI
# reads.
cargo build -p rivulet-embed --lib --locked "${feature_args[@]+"${feature_args[@]}"}"
generated=$out/generated
rm -rf "$generated" "$out/swift" "$out/RivuletEmbedFFI.xcframework"
cargo run --locked -q -p rivulet-embed --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/librivulet_embed.dylib --language swift \
  --out-dir "$generated" --no-format
mkdir -p "$out/swift" "$generated/include"
mv "$generated/RivuletEmbed.swift" "$out/swift/"
mv "$generated/RivuletEmbedFFI.h" "$generated/include/"
# Xcode looks for the module map of a framework's headers by this name.
mv "$generated/RivuletEmbedFFI.modulemap" "$generated/include/module.modulemap"

framework_args=()
for lib in "${libs[@]}"; do
  framework_args+=(-library "$lib" -headers "$generated/include")
done
xcodebuild -create-xcframework "${framework_args[@]}" \
  -output "$out/RivuletEmbedFFI.xcframework" >/dev/null
rm -rf "$generated"
echo "built into $out:"
find "$out" -type f | sed "s|^$out/|  |" | sort
