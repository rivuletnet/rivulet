# Building from source

Developers on all platforms need Git, CMake, C and C++ compilers, libclang, and the Rust toolchain specified in `rust-toolchain.toml`. On Debian and Ubuntu, `sudo apt install git cmake build-essential libclang-dev` installs everything except Rust. On macOS, Xcode supplies the compilers and libclang.

## Command line

```sh
cargo build --release --locked -p rivulet-cli
```

This produces `target/release/rivulet` without the web panel. To include the panel, build it once with Node.js 26, then enable the `panel` feature.

```sh
(cd panel && npm ci && npm run build)
cargo build --release --locked -p rivulet-cli --features panel
```

Use `--profile release-small` for a smaller binary at the cost of a longer build.

On glibc-based Linux, install `qemu-user` and LLD to run `scripts/build-linux.sh`. It orders functions by actual use to reduce runtime memory usage and also generates man pages. Builds may differ at the byte level.

## Windows

Install the `x86_64-pc-windows-msvc` Rust toolchain, NASM, and Visual Studio Build Tools with C++, CMake, and Clang selected. Set `LIBCLANG_PATH` to the directory containing `libclang.dll` and `CMAKE_GENERATOR` to `Ninja`. Run the following in PowerShell.

```powershell
cargo build --release --locked -p rivulet-cli
powershell -NoProfile -File scripts\wintun.ps1 -OutputDirectory target\release
```

The second command downloads `wintun.dll` for the virtual network adapter and checks its digest. Building the installer also requires the .NET 10 SDK. In Git Bash, run `scripts/package.sh <directory-containing-rivulet.exe>` from `apps/windows`.

## App

| Platform | Requirements | Build steps |
| --- | --- | --- |
| macOS | Xcode 27, Node.js 26 | Build the web panel with `npm ci && npm run build` in `panel`. Run `scripts/build-app.sh` in `apps/macos` to produce `build/Rivulet.app` |
| iOS | Xcode 27, XcodeGen, a developer team with the Network Extension entitlement | Configure signing in `apps/ios` as described below, run `scripts/build.sh device --release`, then install with Xcode |
| Android | JDK 21, Android SDK (platform 37.2), NDK r30 | Set `ANDROID_NDK_HOME` to the NDK directory. Run `scripts/build-android.sh` from the repository root, then `./gradlew assembleDebug` in `apps/android` |

For iOS signing, create `apps/ios/Config/Local.xcconfig`. This file stays out of version control.

```text
DEVELOPMENT_TEAM = <your team ID>
RIVULET_BUNDLE_ID = com.example.rivulet
```

Set `RIVULET_BUNDLE_ID` to your own identifier. The App Group ID is `group.` followed by that identifier.

To test successive builds of the same version on a physical device, run `scripts/build.sh device --release --local-build=2`. Replace the last number with the build number for this run. The app and extension share the number. On iOS, About shows it after the version only if you specify it explicitly.

`apps/macos/scripts/release.sh` handles signing and notarization of the macOS package. See the top of the script for usage.

## Local checks

On macOS, `scripts/check.sh --dev` and `--host` each run up to four Cargo build jobs at once. When using multiple worktrees, you can lower the limit for each. Set the number of test threads separately.

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 scripts/check.sh --dev rivulet-transport pool
```

For temporary worktrees, set `CARGO_INCREMENTAL=0` before the first build to save the disk space used by the incremental compilation cache. Rebuilding after changes may take longer.

With JDK 21 you can run a one-off check of the Android control protocol's Kotlin types without first building the kernel.

```sh
(cd apps/android && ./gradlew --no-daemon --max-workers=2 \
  -Pkotlin.compiler.execution.strategy=in-process :schema-gen:checkSchema)
```

This check uses at most two Gradle workers. The Gradle daemon exits when the check finishes. The Kotlin compiler shares Gradle's heap, avoiding a separate compiler process. Restarting the JVM adds overhead if you run the check frequently.
