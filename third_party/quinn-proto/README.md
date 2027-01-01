# quinn-proto

来源是 crates.io 的 [quinn-proto 0.11.19](https://crates.io/crates/quinn-proto/0.11.19)，发布归档 SHA-256 为 `0e750cca55fe4f0439a15d0bb529da9651e79993e8e72c61a899a36d462befbe`。保留上游的 [MIT](LICENSE-MIT) 和 [Apache-2.0](LICENSE-APACHE) 双许可证。

[帧级发送节奏补丁](datagram-pacing.patch) 在 Quinn 组包时调节每批 DATAGRAM 的帧数和批次间隔，减少官方 Hysteria2 服务端 128 帧接收队列的溢出。补丁默认关闭，Hysteria2 客户端启用。STREAM 和 ACK 可在数据报等待时发送。

[BBR 补丁](bbr.patch) 让 Quinn 的 BBR 按它算出的速率发送。带宽按往返时间内的送达速率估计，取代相邻两次确认之间的瞬时值；发送节奏听控制器的速率；起步窗口为 32 个包。上游的写法会高估带宽，把限速链路的队列填满并大量丢包。

[连接流控补丁](max-data.patch) 在对端用完已通告的连接额度时，立即用 MAX_DATA 归还已读但尚未通告的额度，避免慢读流卡住其他流。还有额度时，仍按接收窗口的八分之一批量更新。

在仓库根目录运行以下命令可重建当前源码树：

```sh
scripts/vendor-quinn-proto.sh 0.11.19 0e750cca55fe4f0439a15d0bb529da9651e79993e8e72c61a899a36d462befbe
```

升级时，从 crates.io 索引核对新版本的归档摘要，向同一脚本传入新版号和摘要。补丁上下文变化时，先对新版上游源码调整补丁，再运行脚本。同步更新工作区依赖和 Cargo.lock，运行 `cargo test --locked --manifest-path third_party/quinn-proto/Cargo.toml --lib` 及 Hysteria2 互通测试，并用尺子复核小包和大块吞吐。
