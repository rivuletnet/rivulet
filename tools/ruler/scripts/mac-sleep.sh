#!/bin/bash
# Real-Mac sleep check for a running Rivulet. Read-only: it changes no system
# setting and needs no root. Start it before closing the lid, open the lid,
# press Enter, and read the report.
#
#   tools/ruler/scripts/mac-sleep.sh --host <http host> [--port 80] [--path /]
#       [--socks 127.0.0.1:<port>] [--pid <rivulet pid>] [--idle-minutes 2]
#
# --host names an HTTP server reached through Rivulet (your own; nothing
# is contacted by default). It should keep connections alive (HTTP/1.1),
# otherwise every keep-alive connection ends after its first round trip. Without --socks the probe connects directly,
# which goes through Rivulet when its TUN is on.
#
# What it records, in target/agent/mac-sleep/<time>/:
#   1. power assertions held by Rivulet (pmset -g assertions), before and after;
#   2. idle wakeups per minute of Rivulet while the probe is not running
#      (top's cumulative IDLEW counter, read twice);
#   3. a probe (rivulet-ruler probe) running across the sleep, and its
#      report: recovery after the wake, failures, keep-alive connections;
#   4. the sleep and wake entries of pmset's log and powerd messages that
#      name Rivulet or slow responses in that window.
set -euo pipefail

host="" port=80 path="/" socks="" pid="" idle_minutes=2
while [ $# -gt 0 ]; do
	case "$1" in
	--host) host="$2"; shift 2 ;;
	--port) port="$2"; shift 2 ;;
	--path) path="$2"; shift 2 ;;
	--socks) socks="$2"; shift 2 ;;
	--pid) pid="$2"; shift 2 ;;
	--idle-minutes) idle_minutes="$2"; shift 2 ;;
	-h | --help) sed -n '2,20p' "$0"; exit 0 ;;
	*) echo "unknown argument: $1" >&2; exit 1 ;;
	esac
done
if [ -z "$host" ]; then
	echo "--host is required (an HTTP server you reach through Rivulet)" >&2
	exit 1
fi
if [ "$(uname -s)" != Darwin ]; then
	echo "this script is for macOS" >&2
	exit 1
fi

root="$(cd "$(dirname "$0")/../../.." && pwd)"
ruler="${RULER:-$root/target/release/rivulet-ruler}"
if [ ! -x "$ruler" ]; then
	echo "build the ruler first: cargo build --release -p rivulet-ruler" >&2
	exit 1
fi
if [ -z "$pid" ]; then
	pid="$(pgrep -x rivulet | head -n 1 || true)"
fi
if [ -z "$pid" ]; then
	echo "no running rivulet found; pass --pid" >&2
	exit 1
fi
out="$root/target/agent/mac-sleep/$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -p "$out"
echo "rivulet pid $pid; writing to ${out#"$root"/}"

assertions() {
	# One block per assertion under "Listed by owning process"; keep those
	# Rivulet owns or that were created on its behalf.
	pmset -g assertions | awk -v pid="$pid" '
		function flush() { if (keep) printf "%s", block; block = ""; keep = 0 }
		/^Listed by owning process/ { listing = 1; next }
		/^Kernel Assertions/ { flush(); listing = 0 }
		!listing { next }
		/^   pid / { flush(); keep = index($0, "pid " pid "(") > 0 }
		{ block = block $0 "\n"; if (index($0, "Created for PID: " pid ".") > 0) keep = 1 }
		END { flush() }'
}
idlew() {
	top -l 1 -pid "$pid" -stats pid,idlew 2>/dev/null | awk -v pid="$pid" '$1 == pid { print $2 }'
}

assertions >"$out/assertions-before.txt"
pmset -g >"$out/pmset-settings.txt"

echo "measuring idle wakeups for $idle_minutes minute(s); leave the network idle"
w0="$(idlew)"
sleep $((idle_minutes * 60))
w1="$(idlew)"
if [ -n "$w0" ] && [ -n "$w1" ]; then
	echo "$(((w1 - w0) / idle_minutes))" >"$out/idle-wakeups-per-minute.txt"
else
	echo "unavailable (top did not report IDLEW for pid $pid)" >"$out/idle-wakeups-per-minute.txt"
fi

# A VM cannot sleep like real hardware. This probe uses only a few HTTP
# requests per second and no bulk traffic, so opt in for this purpose.
args=(probe --allow-macos-host --host "$host" --port "$port" --path "$path")
if [ -n "$socks" ]; then
	args+=(--socks "$socks")
fi
# The probe reads commands from its input: a FIFO kept open here, so it
# runs until told to stop.
mkfifo "$out/control"
"$ruler" "${args[@]}" <"$out/control" >"$out/probe.jsonl" &
probe_pid=$!
exec 3>"$out/control"
started="$(date '+%Y-%m-%d %H:%M:%S')"
sleep 5
echo
echo "probe running. Close the lid now, wait at least a minute, open it,"
read -r -p "then press Enter here: " _
echo "waking up: watching the probe for 60 s"
sleep 60
echo stop >&3
exec 3>&-
wait "$probe_pid" || true
rm -f "$out/control"
ended="$(date '+%Y-%m-%d %H:%M:%S')"

assertions >"$out/assertions-after.txt"
pmset -g log | awk -v from="$started" -v to="$ended" '
	substr($0, 1, 19) >= from && substr($0, 1, 19) <= to' |
	grep -E "^[0-9-]+ [0-9:]+ [+-][0-9]+ (Sleep|Wake|DarkWake)|rivulet|Slow ?Response|Timed ?out" \
		>"$out/pmset-log.txt" || true
log show --style compact --start "$started" --end "$ended" \
	--predicate 'process == "powerd"' 2>/dev/null |
	grep -iE "rivulet|slow|response|timed out" >"$out/powerd.txt" || true
"$ruler" probe-report "$out/probe.jsonl" >"$out/probe-report.txt"

{
	echo "== power assertions held by rivulet (before / after)"
	if [ -s "$out/assertions-before.txt" ] || [ -s "$out/assertions-after.txt" ]; then
		cat "$out/assertions-before.txt" "$out/assertions-after.txt"
	else
		echo "none"
	fi
	echo "== idle wakeups per minute (probe not running)"
	cat "$out/idle-wakeups-per-minute.txt"
	echo "== probe"
	cat "$out/probe-report.txt"
	echo "== sleep and wake (pmset log)"
	cat "$out/pmset-log.txt"
	echo "== powerd messages naming rivulet or slow responses"
	if [ -s "$out/powerd.txt" ]; then cat "$out/powerd.txt"; else echo "none"; fi
} | tee "$out/report.txt"
