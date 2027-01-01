#!/usr/bin/env bash
# Rebuild quinn-proto from its published crate and the local patches.
set -euo pipefail

if [[ $# != 2 || ! $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+$ || ! $2 =~ ^[0-9a-f]{64}$ ]]; then
  echo "usage: $0 <quinn-proto version> <crates.io SHA-256>" >&2
  exit 2
fi

version=$1
checksum=$2
root=$(cd "$(dirname "$0")/.." && pwd)
destination="$root/third_party/quinn-proto"
work=$(mktemp -d "$root/third_party/.quinn-proto.XXXXXXXX")
cleanup() {
  if [[ ! -e "$destination" && -d "$work/previous" ]]; then
    mv "$work/previous" "$destination"
  fi
  rm -rf "$work"
}
trap cleanup EXIT
curl --fail --silent --show-error --location \
  "https://static.crates.io/crates/quinn-proto/quinn-proto-$version.crate" \
  --output "$work/quinn-proto.crate"
printf '%s  %s\n' "$checksum" "$work/quinn-proto.crate" | shasum -a 256 -c -
tar -xzf "$work/quinn-proto.crate" -C "$work"

vendor="$work/quinn-proto-$version"
for patch in datagram-pacing.patch bbr.patch max-data.patch; do
  cp "$destination/$patch" "$vendor/"
  GIT_CEILING_DIRECTORIES="$work" git -C "$vendor" apply "$patch"
done
test -f "$vendor/LICENSE-MIT"
test -f "$vendor/LICENSE-APACHE"
cat > "$vendor/README.md" <<MANUAL
# quinn-proto

来源是 crates.io 的 [quinn-proto $version](https://crates.io/crates/quinn-proto/$version)，发布归档 SHA-256 为 \`$checksum\`。保留上游的 [MIT](LICENSE-MIT) 和 [Apache-2.0](LICENSE-APACHE) 双许可证。

[帧级发送节奏补丁](datagram-pacing.patch) 在 Quinn 组包时调节每批 DATAGRAM 的帧数和批次间隔，减少官方 Hysteria2 服务端 128 帧接收队列的溢出。补丁默认关闭，Hysteria2 客户端启用。STREAM 和 ACK 可在数据报等待时发送。

[BBR 补丁](bbr.patch) 让 Quinn 的 BBR 按它算出的速率发送。带宽按往返时间内的送达速率估计，取代相邻两次确认之间的瞬时值；发送节奏听控制器的速率；起步窗口为 32 个包。上游的写法会高估带宽，把限速链路的队列填满并大量丢包。

[连接流控补丁](max-data.patch) 在对端用完已通告的连接额度时，立即用 MAX_DATA 归还已读但尚未通告的额度，避免慢读流卡住其他流。还有额度时，仍按接收窗口的八分之一批量更新。

在仓库根目录运行以下命令可重建当前源码树：

\`\`\`sh
scripts/vendor-quinn-proto.sh $version $checksum
\`\`\`

升级时，从 crates.io 索引核对新版本的归档摘要，向同一脚本传入新版号和摘要。补丁上下文变化时，先对新版上游源码调整补丁，再运行脚本。同步更新工作区依赖和 Cargo.lock，运行 \`cargo test --locked --manifest-path third_party/quinn-proto/Cargo.toml --lib\` 及 Hysteria2 互通测试，并用尺子复核小包和大块吞吐。
MANUAL

mv "$destination" "$work/previous"
mv "$vendor" "$destination"
