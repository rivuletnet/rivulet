#!/usr/bin/env bash
# Optional native Linux CLI build. Keep the daily profiles independent of QEMU.
set -euo pipefail

# rustc calls this once for the final executable. Reuse the same LTO objects
# for the unstripped probe and the shipped binary.
link_cli() {
    local work=$RIVULET_LAYOUT_DIR
    local linker=("${CC:-cc}" "-B$RIVULET_LLD_DIR" -fuse-ld=lld)
    "${linker[@]}" "$@" -o "$work/probe"

    # The ruler owns the loopback target, temporary state and process cleanup.
    # Timing under emulation is meaningless. Require a valid transfer.
    "$RIVULET_RULER" run --no-build --rivulet "$work/client" \
        --suite direct --clients rivulet --profile quick --rounds 1 --no-aa \
        --scenarios idle-memory --scale 0.01 --relax cpu,load --out "$work/run" \
        > "$work/training.log" 2>&1 || { cat "$work/training.log" >&2; return 1; }
    LC_ALL=C awk '/^Trace .*\] [[:alnum:]_.$]+$/ && !seen[$NF]++ {print $NF}' \
        "$work/trace" > "$work/order"
    if ! grep -q 'rivulet_cli' "$work/order"; then
        echo "QEMU did not report CLI symbols. Check its -d exec format." >&2
        exit 1
    fi
    # QEMU also reports functions from shared libraries, which LLD cannot move.
    "${linker[@]}" "$@" -Wl,--strip-all,--no-warn-symbol-ordering \
        -Xlinker "--symbol-ordering-file=$work/order"
}

if [[ -n ${RIVULET_LAYOUT_DIR:-} ]]; then
    link_cli "$@"
    exit
fi

# Distribution build. Zig supplies the older glibc ABI on either build host.
# The native QEMU layout pass below measures a different, CLI-only profile.
if [[ ${1:-} == --portable ]]; then
    cd "$(dirname "$0")/.."
    case ${2:-} in
        arm64) target=aarch64-unknown-linux-gnu ;;
        x86_64) target=x86_64-unknown-linux-gnu ;;
        *) echo "expected arm64 or x86_64" >&2; exit 2 ;;
    esac
    cargo zigbuild --locked --release -p rivulet-cli --features panel --target "$target.2.28"
    binary="target/$target/release/rivulet"
    readelf -d "$binary" | grep NEEDED
    abi=$(readelf -V "$binary" | grep -Eo 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
    [[ -n $abi && $(printf '%s\n' "$abi" GLIBC_2.28 | sort -V | tail -1) == GLIBC_2.28 ]] ||
        { echo "unexpected glibc requirement: $abi" >&2; exit 1; }
    exit
fi

if (( $# != 0 )); then
    echo "Usage: scripts/build-linux.sh [--portable x86_64|arm64]" >&2
    exit 2
fi
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
    aarch64-unknown-linux-gnu | x86_64-unknown-linux-gnu) ;;
    *) echo "Requires a native Linux GNU toolchain for aarch64 or x86_64." >&2; exit 1 ;;
esac
qemu=qemu-${host%%-*}
command -v "$qemu" >/dev/null || { echo "Install qemu-user for $qemu." >&2; exit 1; }
RIVULET_LLD_DIR="$(rustc --print sysroot)/lib/rustlib/$host/bin/gcc-ld"
export RIVULET_LLD_DIR
[[ -x $RIVULET_LLD_DIR/ld.lld ]] || { echo "Missing the Rust toolchain's ld.lld." >&2; exit 1; }

target=${CARGO_TARGET_DIR:-target}
mkdir -p "$target"
target=$(cd "$target" && pwd)
cargo build --locked -p rivulet-ruler --release --target-dir "$target"
export RIVULET_RULER="$target/release/rivulet-ruler"
work=$(mktemp -d "$target/layout.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
ln -s "$PWD/scripts/build-linux.sh" "$work/linker"
ln -s "$(command -v "$qemu")" "$work/qemu"
cat > "$work/client" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
dir=$(dirname "$0")
for arg in "$@"; do
    if [[ $arg == run ]]; then
        exec "$dir/qemu" -d exec -D "$dir/trace" "$dir/probe" "$@"
    fi
done
exec "$dir/probe" "$@"
EOF
chmod +x "$work/client"
RIVULET_LAYOUT_DIR="$work" cargo rustc --locked -p rivulet-cli --bin rivulet \
    --profile release-small --target-dir "$target/linux" -- \
    -C strip=none -C linker-flavor=gcc -C "linker=$work/linker"
man="$target/linux/release-small/man"
rm -rf -- "$man"
cargo run --quiet --locked -p rivulet-cli --example man --target-dir "$target" -- "$man/man1"
docs="$target/linux/release-small/docs"
rm -rf -- "$docs"
cp -R docs "$docs"
echo "Built $target/linux/release-small/rivulet, its manual in $man and its documentation in $docs"
