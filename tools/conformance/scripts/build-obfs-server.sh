#!/bin/sh
# Builds simple-obfs's obfs-server (GPL-3.0, only run, never linked) at a
# pinned commit into target/conformance/fixtures/obfs-server, for the
# simple-obfs cases of `rivulet-conformance shadowsocks`. Linux only: it
# needs autoconf, automake, libtool and libev's headers (Debian:
# `sudo apt-get install autoconf automake libtool libev-dev`).
# Run from the repository root.
set -eu
COMMIT=486bebd9208539058e57e23a12f23103016e09b4
LIBCORK=https://github.com/shadowsocks/libcork.git
out="$PWD/target/conformance/fixtures"
work="$PWD/target/conformance/build/simple-obfs"
rm -rf "$work"
mkdir -p "$work" "$out"
git clone -q https://github.com/shadowsocks/simple-obfs.git "$work"
cd "$work"
git checkout -q "$COMMIT"
git -c url."$LIBCORK".insteadOf=https://github.com/shadowsocks/libcork.git submodule -q update --init
./autogen.sh >/dev/null
./configure -q --disable-documentation >/dev/null
make -s -j4 >/dev/null
cp src/obfs-server "$out/obfs-server"
echo "Built obfs-server at simple-obfs $COMMIT"
