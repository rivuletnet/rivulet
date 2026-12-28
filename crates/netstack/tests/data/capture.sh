#!/bin/sh
# Records loopback.pcap again: real packets of the Linux kernel, which
# tests/captures.rs parses. Run as root on Linux; the counts asserted there
# may then need adjusting.
#
# MTU 1500 makes the 3000-byte datagrams fragment. The kernel fills in only
# the pseudo-header part of TCP and UDP checksums on loopback, so the sample
# holds both complete and partial ones.
set -eu
cd "$(dirname "$0")"
ns=rivulet-capture
ip netns add "$ns"
trap 'ip netns del "$ns"' EXIT
ip netns exec "$ns" ip link set lo up mtu 1500
ip netns exec "$ns" tcpdump -Z root -i lo -U -w loopback.pcap &
dump=$!
sleep 1
ip netns exec "$ns" python3 gen_loopback.py
sleep 1
kill -INT "$dump"
wait "$dump" || true
