#!/usr/bin/env bash
# Run in a fresh checkout. Output goes outside the source tree.
set -euo pipefail
cd "$(dirname "$0")/../.."
platform=${1:?platform}
mkdir -p "${2:?destination}"
out=$(cd "$2" && pwd)
version=$(scripts/version.sh)
base=Rivulet-$version
export RIVULET_BUILD="$version" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
unset RIVULET_SIGN_IDENTITY RIVULET_PROVISIONING_PROFILE RIVULET_PREVIEW_OF RIVULET_KERNEL RIVULET_NO_KERNEL
unset RIVULET_PANEL_DIST CARGO_TARGET_DIR
export RIVULET_RUST_PREFIX_MAP="--remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/src"
export RIVULET_C_PREFIX_MAP="-ffile-prefix-map=$HOME=/build -ffile-prefix-map=$PWD=/src"
for file in LICENSE EXCEPTION BRANDING; do
    cmp "$file" "tools/licenses/generated/common/$file.txt" || {
        echo "Stale license notices: run python3 tools/licenses/generate.py --write" >&2
        exit 1
    }
done
case "$platform" in
    windows)
        export _CL_="/d1trimfile:$(cygpath -aw "$PWD")"
        export RUSTFLAGS="-C target-feature=+crt-static --remap-path-prefix=$(cygpath -aw "$HOME")=/build --remap-path-prefix=$(cygpath -aw "$PWD")=/src" ;;
    macos|macos-app|linux-*)
        export RUSTFLAGS=$RIVULET_RUST_PREFIX_MAP CFLAGS=$RIVULET_C_PREFIX_MAP CXXFLAGS=$RIVULET_C_PREFIX_MAP ;;
esac
case "$platform" in
    macos|macos-app|windows|linux-*)
        if [[ ! -s panel/dist/index.html || ! -s panel/dist/COPYING.txt ]]; then
            (cd panel && npm ci --no-audit --no-fund && npm run build)
        fi ;;
esac
case "$platform" in
    # macos-app leaves the distribution bundle for tests before imaging it.
    macos|macos-app)
        RIVULET_DISTRIBUTION=1 apps/macos/scripts/build-app.sh
        if [[ $platform == macos ]]; then
            apps/macos/scripts/build-dmg.sh build/Rivulet.app "$out/$base-macos-arm64.dmg"
        fi ;;
    ios)
        apps/ios/scripts/build.sh device --release --unsigned ;;
    windows)
        cargo build --release --locked -p rivulet-cli --features panel
        apps/windows/scripts/package.sh target/release
        cp apps/windows/build/package/Rivulet-setup.exe "$out/$base-windows-x86_64-setup.exe" ;;
    linux-arm64|linux-x86_64)
        arch=${platform#linux-}
        scripts/build-linux.sh --portable "$arch"
        kernel=target/${arch/arm64/aarch64}-unknown-linux-gnu/release/rivulet
        manual=$(mktemp -d)
        trap 'rm -rf -- "$manual"' EXIT
        cargo run --quiet --locked -p rivulet-cli --example man -- "$manual/man/man1"
        notices=(LICENSE EXCEPTION BRANDING)
        if [[ -f SOURCE.txt ]]; then notices+=(SOURCE.txt); fi
        tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=u+rwX,go+rX,go-w \
            --transform="s,^,$base-$platform/," -cf - "${notices[@]}" docs examples \
            -C "$(dirname "$kernel")" rivulet -C "$manual" man | gzip -n >"$out/$base-$platform.tar.gz" ;;
    android-kernel)
        scripts/build-android.sh aarch64-linux-android ;;
    android)
        apps/android/scripts/release.sh "${3:?key directory}"
        cp apps/android/app/build/outputs/apk/release/app-release.apk "$out/$base-android-arm64.apk" ;;
    source)
        sample=crates/engine/tests/fixtures/releases/$version
        if ! git cat-file -e "HEAD:$sample/state/state-format" 2>/dev/null; then
            echo "Missing data sample for $version. Run scripts/generate-old-data.sh and commit $sample before packaging." >&2
            exit 1
        fi
        for path in BACKLOG.md scripts/export-source.py; do
            if git cat-file -e "HEAD:$path" 2>/dev/null; then
                echo "refusing a private checkout" >&2
                exit 1
            fi
        done
        git archive --prefix="$base-source/" HEAD | gzip -n >"$out/$base-source.tar.gz" ;;
    *) echo "unknown platform: $platform" >&2; exit 2 ;;
esac
