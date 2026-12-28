#!/usr/bin/env bash
# Run from the release's source tree. The ignored test uses only temporary
# stores, two throwaway peers and an in-memory connection.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --locked -p rivulet-engine --test old_data generate -- --ignored --exact
echo "Review and commit crates/engine/tests/fixtures/releases/$(scripts/version.sh)"
