#!/usr/bin/env bash
# Rebuild the vendored boring-sys tree from a checksum-pinned crates.io release.
set -euo pipefail

if [[ $# != 2 || ! $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+$ || ! $2 =~ ^[0-9a-f]{64}$ ]]; then
  echo "usage: $0 <boring-sys version> <crates.io SHA-256>" >&2
  exit 2
fi

version=$1
checksum=$2
root=$(cd "$(dirname "$0")/.." && pwd)
destination="$root/third_party/boring-sys"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --silent --show-error --location \
  "https://static.crates.io/crates/boring-sys/boring-sys-$version.crate" \
  --output "$work/boring-sys.crate"
printf '%s  %s\n' "$checksum" "$work/boring-sys.crate" | shasum -a 256 -c -
tar -xzf "$work/boring-sys.crate" -C "$work"

vendor="$work/boring-sys-$version"
source_patch="$vendor/boringssl-reality.patch"
cp "$destination/boringssl-reality.patch" "$source_patch"
(
  cd "$vendor/deps/boringssl"
  git apply --whitespace=fix "$vendor/patches/boring-pq.patch"
  git apply "$source_patch"
  # Apache 2.0, section 4(b): modified files say so. obj_mac.num has no comments.
  sed -n 's|^+++ b/||p' "$vendor/patches/boring-pq.patch" "$source_patch" | sort -u | while read -r file; do
    case "$file" in
      *.num) continue ;;
      *.txt) mark='#' ;;
      *) mark='//' ;;
    esac
    { echo "$mark Modified: see third_party/boring-sys/README.md in Rivulet."; cat "$file"; } > "$work/marked"
    cat "$work/marked" > "$file"
  done
)
# The default source is already patched. Only an explicit alternate source
# needs the upstream build-time PQ patch.
python3 - "$vendor/build/main.rs" <<'PY'
from pathlib import Path
import sys

build = Path(sys.argv[1])
original = build.read_text()
before = '''    println!("cargo:warning=applying post quantum crypto patch to boringssl");
    apply_patch(config, "boring-pq.patch")?;'''
after = '''    // Rivulet vendors the default source with the PQ and REALITY patches applied.
    if config.env.source_path.is_some() || config.is_bazel {
        println!("cargo:warning=applying post quantum crypto patch to boringssl");
        apply_patch(config, "boring-pq.patch")?;
    }'''
if original.count(before) != 1:
    raise SystemExit("Update the build-time patch step for this boring-sys version")
build.write_text(original.replace(before, after))
PY

mv "$vendor/README.md" "$vendor/readme-upstream.md"
cat > "$vendor/README.md" <<MANUAL
# boring-sys

来源是 crates.io 的 [boring-sys $version](https://crates.io/crates/boring-sys/$version)，归档 SHA-256 为 \`$checksum\`。包内自带 BoringSSL 源码和原有许可证。上游的说明见 [readme-upstream.md](readme-upstream.md)。

仓库中的 BoringSSL 已依次应用 boring-sys 的后量子补丁和 [Rivulet 的 REALITY 补丁](boringssl-reality.patch)。构建脚本跳过默认源码已经应用的后量子补丁，其他上游补丁按原有 feature 选择。自带 BoringSSL 以外的构建需要自行提供这些 REALITY 钩子。

升级时先核对新版本的归档摘要，然后在仓库根目录运行 \`scripts/vendor-boring-sys.sh <版本> <SHA-256>\`。如果补丁无法应用，先更新补丁和脚本，再重新运行。同步更新工作区依赖与 Cargo.lock，并验证普通 TLS 指纹和 REALITY 互通。
MANUAL

mv "$destination" "$work/previous"
if ! mv "$vendor" "$destination"; then
  mv "$work/previous" "$destination"
  exit 1
fi
