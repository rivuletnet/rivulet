# boring-sys

来源是 crates.io 的 [boring-sys 5.6.0](https://crates.io/crates/boring-sys/5.6.0)，归档 SHA-256 为 `30c5445059ff90c02d95d05345f2b5f13c135150eb8ac6432ea182d47420799e`。包内自带 BoringSSL 源码和原有许可证。上游的说明见 [readme-upstream.md](readme-upstream.md)。

仓库中的 BoringSSL 已依次应用 boring-sys 的后量子补丁和 [Rivulet 的 REALITY 补丁](boringssl-reality.patch)。构建脚本跳过默认源码已经应用的后量子补丁，其他上游补丁按原有 feature 选择。自带 BoringSSL 以外的构建需要自行提供这些 REALITY 钩子。

升级时先核对新版本的归档摘要，然后在仓库根目录运行 `scripts/vendor-boring-sys.sh <版本> <SHA-256>`。如果补丁无法应用，先更新补丁和脚本，再重新运行。同步更新工作区依赖与 Cargo.lock，并验证普通 TLS 指纹和 REALITY 互通。
