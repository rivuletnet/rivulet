# 从源码构建

本页供开发者使用。所有平台都需要 Git、CMake、C 和 C++ 编译器、libclang，以及 `rust-toolchain.toml` 指定的 Rust 工具链。以 Debian 和 Ubuntu 为例，`sudo apt install git cmake build-essential libclang-dev` 可以安装前几项。macOS 上由 Xcode 提供编译器和 libclang。

## 命令行

```sh
cargo build --release --locked -p rivulet-cli
```

产物是 `target/release/rivulet`，不含网页面板。需要面板时，用 Node.js 26 先构建一次，再加上 `panel` 特性：

```sh
(cd panel && npm ci && npm run build)
cargo build --release --locked -p rivulet-cli --features panel
```

换用 `--profile release-small` 可以缩小体积，构建时间更长。

glibc 的 Linux 上安装 `qemu-user` 和 LLD 后，可以运行 `scripts/build-linux.sh`。它按实际用到的顺序排列函数，降低运行时的内存占用，同时生成手册页。每次构建的结果不保证逐字节相同。

## Windows

安装 Rust 的 `x86_64-pc-windows-msvc` 工具链、NASM 和 Visual Studio 生成工具，并在后者中勾选 C++、CMake 和 Clang。将 `LIBCLANG_PATH` 设为 `libclang.dll` 所在目录，`CMAKE_GENERATOR` 设为 `Ninja`，然后在 PowerShell 中运行：

```powershell
cargo build --release --locked -p rivulet-cli
powershell -NoProfile -File scripts\wintun.ps1 -OutputDirectory target\release
```

第二条命令取得虚拟网卡所需的 `wintun.dll` 并核对摘要。生成安装程序另外需要 .NET 10 SDK，用 Git Bash 在 `apps/windows` 中执行 `scripts/package.sh <rivulet.exe 所在目录>`。

## App

| 平台 | 需要 | 命令 |
| --- | --- | --- |
| macOS | Xcode 27、Node.js 26 | 先构建网页面板：在 `panel` 执行 `npm ci && npm run build`。再在 `apps/macos` 执行 `scripts/build-app.sh`，产物是 `build/Rivulet.app` |
| iOS | Xcode 27、XcodeGen、带 Network Extension 权限的开发者团队 | 在 `apps/ios` 按下文填写签名，执行 `scripts/build.sh device --release`，再用 Xcode 安装 |
| Android | JDK 21、Android SDK（平台 37.2）和 NDK r30 | 将 `ANDROID_NDK_HOME` 设为 NDK 的目录，在仓库根目录执行 `scripts/build-android.sh`，再到 `apps/android` 执行 `./gradlew assembleDebug` |

iOS 的签名写在 `apps/ios/Config/Local.xcconfig`，这个文件需要自行创建，不会提交到仓库：

```text
DEVELOPMENT_TEAM = <开发者团队的 ID>
RIVULET_BUNDLE_ID = com.example.rivulet
```

`RIVULET_BUNDLE_ID` 换成自己的标识，App Group 由它得出，为 `group.` 加上该标识。

同一版本需要在真机上反复测试时，可以执行 `scripts/build.sh device --release --local-build=2`。把最后的数字换成此次构建号，主应用和扩展共用这个号码。只有显式指定时，iOS 才会在「关于」的版本号后显示它。

macOS 安装包的签名和公证由 `apps/macos/scripts/release.sh` 完成，用法写在脚本开头。

## 本地检查

macOS 上，`scripts/check.sh --dev` 和 `--host` 每次最多并行执行 4 个 Cargo 构建任务。同时使用多个工作树时，可以分别指定更小的任务数。测试线程数单独设置：

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 scripts/check.sh --dev rivulet-transport pool
```

临时工作树还可以在首次构建前设置 `CARGO_INCREMENTAL=0`，省去增量编译缓存占用的磁盘空间，代价是修改代码后重新编译可能更慢。

用 JDK 21 一次性核对 Android 控制协议的 Kotlin 类型时，无需先构建内核：

```sh
(cd apps/android && ./gradlew --no-daemon --max-workers=2 \
  -Pkotlin.compiler.execution.strategy=in-process :schema-gen:checkSchema)
```

这次检查最多使用两个 Gradle worker，Gradle 守护进程在检查结束后退出。Kotlin 编译器与 Gradle 共用堆，省去独立的编译器进程。频繁运行时，每次重新启动 JVM 会增加耗时。
