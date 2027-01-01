#!/usr/bin/env bash
# On a disposable Linux runner only. Cargo runs outside the sandbox as the
# runner user. Its test binary and both programs are mounted read-only.
set -euo pipefail
if [[ $(uname -s) != Linux || $EUID == 0 || $# != 1 || ! -x $1 ]]; then
    echo "Run as an unprivileged Linux user with a verified tsubasa-tun" >&2
    exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo build --locked -p rivulet-cli --bin rivulet
cargo test --locked -p rivulet-ruler --bin rivulet-ruler --no-run --message-format=json >"$work/build.jsonl"
test_bin=$(python3 - "$work/build.jsonl" <<'PY'
import json, sys
with open(sys.argv[1]) as f:
    test, = (m["executable"] for m in map(json.loads, f) if m["reason"] == "compiler-artifact"
             and m["target"]["name"] == "rivulet-ruler" and m["profile"]["test"] and m["executable"])
print(test)
PY
)
# ip -n also tries to remount sysfs, which is deliberately absent here.
# The ruler only needs the network namespace for its ip -n calls.
cat >"$work/ip" <<'IP'
#!/bin/sh
if [ "$1" = -n ]; then
    ns=$2
    shift 2
    exec nsenter --net="/run/netns/$ns" ip "$@"
fi
PATH=/usr/sbin:/usr/bin exec ip "$@"
IP
chmod +x "$work/ip"
# No host network, checkout, home, runner commands or writable host mount.
# Root and the capabilities below apply only inside the new user namespace.
timeout 5m bwrap --unshare-all --uid 0 --gid 0 --die-with-parent --new-session \
    --cap-add CAP_NET_ADMIN --cap-add CAP_SYS_ADMIN --cap-add CAP_NET_RAW \
    --clearenv --setenv PATH /tools:/usr/sbin:/usr/bin --setenv HOME /tmp \
    --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
    --symlink usr/bin /bin --symlink usr/sbin /sbin --dir /etc --dir /run \
    --proc /proc --dev /dev --dev-bind /dev/net/tun /dev/net/tun --tmpfs /tmp \
    --ro-bind "$work/ip" /tools/ip --ro-bind "$test_bin" /tools/ruler \
    --ro-bind "${CARGO_TARGET_DIR:-target}/debug/rivulet" /target/debug/rivulet \
    --ro-bind "$1" /tools/tsubasa-tun --setenv RIVULET_TSUBASA_SERVER /tools/tsubasa-tun \
    --chdir / /tools/ruler --ignored --exact tsubasa::interop::candidate_server --nocapture \
    >"$work/result" 2>&1 || {
        # Keep server-controlled log text out of workflow commands.
        if [[ -z ${GITHUB_ACTIONS:-} ]]; then tail -c 2048 "$work/result" >&2; fi
        grep -E '^candidate server streams=(true|false), client streams=(None|Some\((true|false)\))$' "$work/result" >&2 || :
        echo "Tsubasa interoperability failed" >&2
        exit 1
    }
grep -Fx 'TSUBASA_INTEROP_OK cases=6' "$work/result"
