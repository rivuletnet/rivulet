#!/usr/bin/env bash
# Rebuild quinn-proto from its published crate and the local patches.
set -euo pipefail

exec python3 "$(dirname "$0")/vendor.py" quinn-proto "$@" <<'MANUAL'
# quinn-proto

来源是 crates.io 的 [quinn-proto @version@](https://crates.io/crates/quinn-proto/@version@)，发布归档 SHA-256 为 `@checksum@`。保留上游的 [MIT](LICENSE-MIT) 和 [Apache-2.0](LICENSE-APACHE) 双许可证。

## 逐项复核

按下列顺序应用补丁。审阅源码后，用 `cargo test --locked --manifest-path third_party/quinn-proto/Cargo.toml --lib` 加上各项的测试过滤词复核，省略过滤词可跑完整库测试。

1. [帧级发送节奏](datagram-pacing.patch) 默认关闭，Hysteria2 客户端启用。检查每批 DATAGRAM 的帧数和间隔能否减少官方服务端 128 帧接收队列的溢出，以及等待期间 STREAM 和 ACK 能否发送。过滤词为 `pacing_tests`。
2. [BBR](bbr.patch) 按往返时间内的送达速率估算带宽，按控制器速率发送，起步窗口为 32 个包。检查恒定带宽和速率变化时的吞吐和排队。过滤词为 `congestion::bbr::test`。
3. [连接流控](max-data.patch) 在对端用完已通告的连接额度时，立即用 MAX_DATA 归还已读但尚未通告的额度。过滤词为 `max_data_`。在干净的同版上游源码中，可先仅应用补丁的 `src/tests/mod.rs` 部分，再加入 `src/connection/streams/state.rs` 部分，两次运行 `cargo test --locked --lib max_data_`。检查小额读取发生在额度耗尽前、后两种顺序，且有余额时仍按窗口的八分之一批量更新。
4. [写入顺序](writer-turns.patch) 连接恢复发送额度后，轮换首个被唤醒的流。用 `blocked_writers_share_repeated_small_grants` 检查四条流持续争用小额更新时能否各自前进。

## 重建与升级

在仓库根目录运行 `scripts/vendor-quinn-proto.sh --check`，按脚本固定的版本和摘要重建，逐文件核对内容和可执行位，忽略本目录下的 `target/` 构建产物。用 `scripts/vendor-quinn-proto.sh --probe <版本> <SHA-256>` 试验从 crates.io 索引核对过的候选版本。两者只在临时目录重建，优先读 Cargo 缓存，缺失时下载归档，不执行包内代码。

正向应用成功只说明补丁能套用。若仅反向检查通过，可能已有对应改动，需对照上游提交和测试确认。冲突时按报错文件和行号复核。失败的步骤会跳过，后续结果仅供定位，修正后须从头重跑。确认行为前保留补丁。

以下命令会替换本目录。升级时显式传入新版号和摘要，同步更新 `scripts/vendor.py` 中的固定值、工作区依赖和 Cargo.lock，再运行 `--check` 和库测试。用 `rivulet-conformance hysteria2` 验证互通，并用尺子复核小包和大块吞吐。

```sh
scripts/vendor-quinn-proto.sh @version@ @checksum@
```
MANUAL
