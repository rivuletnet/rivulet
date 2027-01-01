#!/usr/bin/env bash
# Shared workspace verification. Root tests change networking inside a test VM.
set -euo pipefail

usage() {
    echo "Usage: scripts/check.sh [--host | --root]"
    echo "       scripts/check.sh --dev [package [integration-test]]"
    echo "  default: metadata, formatting, clippy, all workspace tests and doctests"
    echo "  --dev: optional package library or integration test, then workspace clippy (iteration only)"
    echo "  --host: formatting, clippy and doccheck only"
    echo "  --root: isolated system and TUN tests in a test VM"
    echo "  macOS --dev and --host: up to four build jobs (set CARGO_BUILD_JOBS to 1, 2 or 3 for fewer)"
}

mode=${1:-}
case "$mode" in
    -h|--help) usage; exit 0 ;;
    ''|--host|--root|--dev) ;;
    *) usage >&2; exit 2 ;;
esac
if (( $# > 3 )) || [[ $# -gt 1 && $mode != --dev ]]; then
    usage >&2
    exit 2
fi
cd "$(dirname "$0")/.."

os=$(uname -s)
if [[ $os == Darwin ]]; then
    if [[ $mode == --host || $mode == --dev ]]; then
        # Keep smaller absolute budgets when several worktrees build at once.
        if [[ ! ${CARGO_BUILD_JOBS:-} =~ ^[+]?0*[1-4]$ ]]; then
            export CARGO_BUILD_JOBS=4
        fi
    elif [[ $(sysctl -n kern.hv_vmm_present 2>/dev/null || true) != 1 ]]; then
        echo "Full and root checks require a macOS test VM. Use --host for local checks." >&2
        exit 1
    fi
fi
if [[ $mode == --root && $os == Linux ]] && ! systemd-detect-virt --quiet --vm; then
    echo "Root checks require a Linux test VM." >&2
    exit 1
fi
if [[ $mode == --root && $os != Linux && $os != Darwin ]]; then
    echo "Root checks require a Linux or macOS test VM." >&2
    exit 1
fi

# The host's Mac can share space with several other worktrees.
if [[ $os == Darwin && ( $mode == --host || $mode == --dev ) ]]; then
    available=$(df -Pk /System/Volumes/Data | awk 'NR == 2 { print $4 }')
    if [[ ! $available =~ ^[0-9]+$ ]] || (( available < 30 * 1024 * 1024 )); then
        echo "Keep at least 30 GiB free on the macOS host before starting a check." >&2
        exit 1
    fi
fi

packages=(--workspace)
if [[ $os == *_NT-* ]]; then
    # These need Unix: phones embed the kernel, the rest runs or measures it there.
    for name in embed e2e ruler conformance doccheck; do
        packages+=(--exclude "rivulet-$name")
    done
fi

# Keep the edit loop separate from the required pre-merge checks. Clippy
# covers callers too, even when the test was for a single package.
if [[ $mode == --dev ]]; then
    echo "Development checks only. Run shared checks before merging." >&2
    if (( $# == 3 )); then
        cargo test --locked -p "$2" --test "$3"
    elif (( $# == 2 )); then
        cargo test --locked -p "$2" --lib
    fi
    exec cargo clippy "${packages[@]}" --all-targets --locked -- -D warnings
fi

cargo metadata --locked --format-version 1 >/dev/null
if [[ $mode != --root ]]; then
    python=python3
    # Windows can have a Microsoft Store placeholder for python3.exe.
    if [[ $os == *_NT-* ]]; then python=python; fi
    if command -v "$python" >/dev/null && "$python" -c 'import sys; sys.exit(sys.version_info < (3, 9))'; then
        "$python" tools/licenses/generate.py
        if [[ $os == Linux ]]; then
            "$python" -B scripts/test_vendor.py
        fi
    elif [[ ${GITHUB_ACTIONS:-} == true ]]; then
        echo "License inventory requires Python 3.9+" >&2
        exit 1
    else
        echo "SKIPPED license inventory: Python 3.9+ is required" >&2
    fi
fi
# The documentation site does not depend on the platform; the Windows VM has no Node.
if [[ $mode != --root && $os != *_NT-* ]]; then
    npm ci --no-audit --no-fund
    npm run docs:build
fi
if [[ $mode == --root ]]; then
    if sudo -n true 2>/dev/null; then
        runner='sudo -n -E'
    elif [[ $os == Darwin && -n ${SUDO_ASKPASS:-} ]]; then
        runner='sudo -A -E'
    else
        echo "Root tests need passwordless sudo or the test VM's SUDO_ASKPASS helper." >&2
        exit 1
    fi
    flag=(--config "target.\"cfg(all())\".runner=\"$runner\"")
    cargo test --locked -p rivulet-tun --test system "${flag[@]}" -- --ignored --test-threads=1
    cargo test --locked -p rivulet-e2e --test tun "${flag[@]}" -- --ignored --test-threads=1
    cargo test --locked -p rivulet-e2e --test link "${flag[@]}" -- --ignored
    block=block
    if [[ $os == Darwin ]]; then block=block_macos; fi
    cargo test --locked -p rivulet-e2e --test "$block" "${flag[@]}" -- --ignored
    if [[ $os == Linux ]]; then
        cargo test --locked -p rivulet-cli --lib "${flag[@]}" -- --ignored update_linux::tests
        cargo test --locked -p rivulet-e2e --test power_cut "${flag[@]}" -- --ignored
    fi
elif [[ $mode == --host ]]; then
    cargo fmt --check
    cargo clippy "${packages[@]}" --all-targets --locked -- -D warnings
    cargo test -p rivulet-doccheck --locked
else
    cargo fmt --check
    cargo clippy "${packages[@]}" --all-targets --locked -- -D warnings
    if [[ $os == Linux ]]; then
        cargo run --quiet --locked -p rivulet-conformance -- fetch tailscale
        cargo run --quiet --locked -p rivulet-conformance -- fetch clients
    fi
    cargo test "${packages[@]}" --all-targets --locked --no-fail-fast
    cargo test "${packages[@]}" --doc --locked
fi
