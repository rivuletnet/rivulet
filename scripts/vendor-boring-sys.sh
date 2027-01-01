#!/usr/bin/env bash
# Rebuild boring-sys from its published crate and the local patches.
set -euo pipefail

exec python3 "$(dirname "$0")/vendor.py" boring-sys "$@" <<'MANUAL'
# boring-sys

来源是 crates.io 的 [boring-sys @version@](https://crates.io/crates/boring-sys/@version@)，归档 SHA-256 为 `@checksum@`。包内自带 BoringSSL 源码和原有许可证。上游的说明见 [readme-upstream.md](readme-upstream.md)。

## 逐项复核

1. 对包内 BoringSSL 应用该版本自带的[后量子补丁](patches/boring-pq.patch)。升级时对照新旧补丁和上游变更，审阅后用 `rivulet-conformance clienthello` 检查普通 TLS 指纹。
2. 在上一步的结果上应用 [Rivulet 的 REALITY 补丁](boringssl-reality.patch)。核对钩子的声明和调用时机，用 `cargo test --locked -p rivulet-tls --lib reality`、`rivulet-conformance clienthello --reality` 和 `rivulet-conformance reality` 复核指纹与互通。
3. 检查 [build/main.rs](build/main.rs) 中后量子补丁的应用条件。默认源码已经打过补丁，构建时跳过这一步。外部源码路径或 Bazel 构建仍执行上游步骤，自带 BoringSSL 以外的构建需要自行提供 REALITY 钩子。检查这两条路径及其他上游补丁的 feature 选择。

## 重建与升级

在仓库根目录运行 `scripts/vendor-boring-sys.sh --check`，按脚本固定的版本和摘要重建，逐文件核对内容和可执行位，忽略本目录下的 `target/` 构建产物。用 `scripts/vendor-boring-sys.sh --probe <版本> <SHA-256>` 试验从 crates.io 索引核对过的候选版本。两者只在临时目录重建，优先读 Cargo 缓存，缺失时下载归档，不执行包内代码。

正向应用成功只说明补丁能套用。若仅反向检查通过或构建步骤已出现相同替换，可能已有对应改动，需对照上游提交和测试确认。冲突时按报错路径复核。失败的步骤会跳过，后续结果仅供定位，修正后须从头重跑。确认行为前保留补丁。

以下命令会替换本目录。升级时显式传入新版号和摘要，同步更新 `scripts/vendor.py` 中的固定值、工作区依赖和 Cargo.lock，再运行 `--check` 和上述测试。

```sh
scripts/vendor-boring-sys.sh @version@ @checksum@
```
MANUAL
