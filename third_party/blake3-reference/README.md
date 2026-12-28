# BLAKE3 二进制上下文

[官方参考实现 1.8.8](https://github.com/BLAKE3-team/BLAKE3/blob/1.8.8/reference_impl/reference_impl.rs)，采用 [CC0](LICENSE_CC0)。上游原文件 SHA-256 为 `6e89a18be72e3c4d838644e1796e04d896cb4a16bd7bb803d4380d7a363fbfd2`。

Rust 的 `blake3` 只接收 UTF-8 上下文。这里给参考实现追加一个二进制上下文摘要入口，跳过引用上游包名的文档示例。只处理 VLESS Encryption 的公开握手数据，密钥材料仍由正式库处理。一旦正式库支持字节上下文即可删除此目录。
