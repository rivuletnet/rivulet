# Сборка из исходного кода

Эта страница предназначена для разработчиков. На всех платформах нужны Git, CMake, компиляторы C и C++, libclang и версия инструментария Rust из `rust-toolchain.toml`. В Debian и Ubuntu всё, кроме Rust, можно установить командой `sudo apt install git cmake build-essential libclang-dev`. В macOS компиляторы и libclang входят в Xcode.

## Командная строка

```sh
cargo build --release --locked -p rivulet-cli
```

Результат сборки — `target/release/rivulet` без веб-панели. Если нужна панель, сначала соберите её с помощью Node.js 26, затем включите функцию `panel`.

```sh
(cd panel && npm ci && npm run build)
cargo build --release --locked -p rivulet-cli --features panel
```

Профиль `--profile release-small` уменьшает размер файла, но увеличивает время сборки.

В Linux с glibc после установки `qemu-user` и LLD можно запустить `scripts/build-linux.sh`. Скрипт размещает функции в порядке фактического вызова, чтобы снизить расход памяти, и создаёт страницы man. Результаты разных сборок могут различаться на уровне байтов.

## Windows

Установите инструментарий Rust `x86_64-pc-windows-msvc`, NASM и средства сборки Visual Studio с компонентами C++, CMake и Clang. Задайте для `LIBCLANG_PATH` каталог с `libclang.dll`, а для `CMAKE_GENERATOR` — `Ninja`. Затем выполните в PowerShell следующие команды.

```powershell
cargo build --release --locked -p rivulet-cli
powershell -NoProfile -File scripts\wintun.ps1 -OutputDirectory target\release
```

Вторая команда получает нужную виртуальному адаптеру библиотеку `wintun.dll` и проверяет её контрольную сумму. Для создания установщика дополнительно нужен .NET 10 SDK. В Git Bash из каталога `apps/windows` выполните `scripts/package.sh <каталог с rivulet.exe>`.

## App

| Платформа | Требования | Команды |
| --- | --- | --- |
| macOS | Xcode 27, Node.js 26 | Сначала соберите веб-панель командой `npm ci && npm run build` в `panel`. Затем запустите `scripts/build-app.sh` в `apps/macos`. Результат — `build/Rivulet.app` |
| iOS | Xcode 27, XcodeGen, команда разработчиков с правом Network Extension | В `apps/ios` настройте подпись, как описано ниже, выполните `scripts/build.sh device --release` и установите приложение через Xcode |
| Android | JDK 21, Android SDK (платформа 37.2) и NDK r30 | Задайте для `ANDROID_NDK_HOME` каталог NDK, запустите `scripts/build-android.sh` в корне репозитория и `./gradlew assembleDebug` в `apps/android` |

Для подписи в iOS создайте файл `apps/ios/Config/Local.xcconfig` со следующим содержимым. Он не попадает в репозиторий.

```text
DEVELOPMENT_TEAM = <ID команды разработчиков>
RIVULET_BUNDLE_ID = com.example.rivulet
```

Укажите свой идентификатор в `RIVULET_BUNDLE_ID`. Для App Group к нему автоматически добавляется префикс `group.`.

Для повторных проверок одной версии на физическом устройстве можно выполнить `scripts/build.sh device --release --local-build=2`. Замените последнюю цифру номером сборки. У приложения и расширения он общий. В iOS этот номер отображается после версии в разделе «О программе», только если вы задали его явно.

За подпись и нотариальное заверение пакета macOS отвечает `apps/macos/scripts/release.sh`. Инструкции приведены в начале скрипта.

## Локальные проверки

В macOS команды `scripts/check.sh --dev` и `scripts/check.sh --host` запускают до четырёх задач сборки Cargo параллельно. Для нескольких рабочих деревьев можно указать меньший предел в каждом. Число потоков для тестов задаётся отдельно.

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 scripts/check.sh --dev rivulet-transport pool
```

Во временном рабочем дереве перед первой сборкой можно задать `CARGO_INCREMENTAL=0`. Это сэкономит место на диске за счёт отказа от кеша инкрементальной компиляции, но последующая сборка после правок может занять больше времени.

Для разовой проверки типов Kotlin в протоколе управления Android с помощью JDK 21 предварительная сборка ядра не нужна.

```sh
(cd apps/android && ./gradlew --no-daemon --max-workers=2 \
  -Pkotlin.compiler.execution.strategy=in-process :schema-gen:checkSchema)
```

Проверка использует до двух рабочих процессов Gradle. Фоновый процесс Gradle завершится после проверки. Компилятор Kotlin использует общую с Gradle кучу и не требует отдельного процесса. При частых проверках перезапуск JVM каждый раз занимает дополнительное время.
