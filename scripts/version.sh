#!/bin/sh
# Prints the version of Rivulet: the one of the workspace in Cargo.toml, which the apps' builds
# read here so that none keeps a version of its own.
set -eu
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$(dirname "$0")/../Cargo.toml")"
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
echo "$version"
