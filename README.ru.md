# Rivulet

Кроссплатформенное прокси-ядро на Rust и нативные клиенты.

macOS · Windows · iOS · Android · Linux

[Скачать](#загрузка-и-установка) · [Руководство](https://rivuletnet.github.io/rivulet/ru/) · [Примеры конфигурации](https://rivuletnet.github.io/rivulet/ru/examples/) · [Архитектура](https://rivuletnet.github.io/rivulet/ru/design) · [X (@rivuletdev)](https://x.com/rivuletdev) · [简体中文](README.md) · [English](README.en.md)

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-home-dark.webp"><img src="docs/public/shots/mac-home-light.webp" width="820" alt="Главный экран клиента для macOS"></picture>
</p>

## Возможности

- **[Аналитика сети](https://rivuletnet.github.io/rivulet/ru/guide/insight)** помогает понять, почему замедлилась сеть, по данным реальных подключений. Данные хранятся только на устройстве.
- **[Правила и DNS](https://rivuletnet.github.io/rivulet/ru/reference/config/rules/)** позволяют выбирать маршрут по домену, приложению, текущей сети и устройству-источнику. Наборы правил sing-box, mihomo и Surge можно использовать без преобразования.
- **[Горячая перезагрузка конфигурации](https://rivuletnet.github.io/rivulet/ru/guide/changes)** применяет изменения без перезапуска. Незатронутые подключения продолжают работать. Доступны предварительная проверка, временные изменения и откат.
- **[Плавное обновление](https://rivuletnet.github.io/rivulet/ru/guide/running#подключения-при-обновлении)** позволяет обновить ядро на компьютере без отключения от сети. Новое ядро принимает порты и виртуальный адаптер. Старое завершает работу после закрытия текущих подключений.
- **[Адаптация к сети](https://rivuletnet.github.io/rivulet/ru/guide/runtime-adaptation)** автоматически меняет параметры подключений в зависимости от условий и возвращает прежние значения после восстановления сети.
- **[Связь между устройствами](https://rivuletnet.github.io/rivulet/ru/guide/devices)** позволяет использовать общую конфигурацию, просматривать на компьютере подключения телефона и управлять другим компьютером.
- **[Поддержка агентов](https://rivuletnet.github.io/rivulet/ru/guide/agent)** позволяет Codex, Claude Code и другим агентам диагностировать сеть и менять конфигурацию без плагинов.
- **[Прокси и виртуальные сети](https://rivuletnet.github.io/rivulet/ru/reference/config/endpoints/)** объединяют прокси, Tailscale и WireGuard на одном виртуальном адаптере.

## Клиенты

Все четыре клиента используют одно ядро и совместимые конфигурации. Интерфейс каждого построен на стандартных элементах своей платформы. В клиентах и веб-панели доступны упрощённый китайский, английский и русский языки. Командная строка работает только на английском.

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-insight-dark.webp"><img src="docs/public/shots/mac-insight-light.webp" width="49%" alt="Аналитика в клиенте для macOS"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/windows-home-dark.webp"><img src="docs/public/shots/windows-home-light.webp" width="49%" alt="Главный экран клиента для Windows"></picture>
</p>
<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-home-dark.webp"><img src="docs/public/shots/iphone-home-light.webp" width="31%" alt="Главный экран клиента для iOS"></picture>
  &emsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/android-home-dark.webp"><img src="docs/public/shots/android-home-light.webp" width="31%" alt="Главный экран клиента для Android"></picture>
</p>

## Загрузка и установка

| Платформа | Минимальные требования | Пакет |
| --- | --- | --- |
| macOS | macOS 27, чип Apple | [`macos-arm64.dmg`](https://github.com/rivuletnet/rivulet/releases/latest) |
| [Windows 10 / 11](https://rivuletnet.github.io/rivulet/ru/start/install#windows-10-и-windows-11) | Windows 10 21H2 (сборка 19044) или новее, x64 | [`windows-x86_64-setup.exe`](https://github.com/rivuletnet/rivulet/releases/latest) |
| Android | Android 12, 64-разрядный ARM | [`android-arm64.apk`](https://github.com/rivuletnet/rivulet/releases/latest) |
| iOS | iOS 27 | Пока доступна только [сборка из исходного кода](https://rivuletnet.github.io/rivulet/ru/start/build) |
| Linux | glibc 2.28 | [`linux-x86_64.tar.gz`, `linux-arm64.tar.gz`](https://github.com/rivuletnet/rivulet/releases/latest), только [командная строка](https://rivuletnet.github.io/rivulet/ru/start/cli) и [веб-панель](https://rivuletnet.github.io/rivulet/ru/guide/panel) |

Пакеты для macOS и Windows не подписаны разработчиком. При первом запуске может понадобиться [разрешение вручную](https://rivuletnet.github.io/rivulet/ru/start/install#если-система-блокирует-первыи-запуск). Дальнейшие шаги описаны в разделе [«Начало работы»](https://rivuletnet.github.io/rivulet/ru/).

Rivulet не предоставляет узлы. Понадобится свой сервер или подписка. Пока проект на стадии предварительных выпусков, формат конфигурации может меняться. Сверяйтесь с примечаниями к релизам.

## Протоколы и совместимость

| Категория | Поддержка |
| --- | --- |
| [Прокси](https://rivuletnet.github.io/rivulet/ru/reference/config/nodes/) | Naive, VLESS (REALITY, Vision, Encryption), VMess, Trojan, Hysteria2, TUIC, [Tsubasa](https://rivuletnet.github.io/rivulet/ru/reference/config/nodes/tsubasa), Snell v4–v6, AnyTLS, Shadowsocks, TrustTunnel, MASQUE, SOCKS, HTTP |
| [Виртуальные сети](https://rivuletnet.github.io/rivulet/ru/reference/config/endpoints/) | Tailscale, WireGuard |
| [Наборы правил](https://rivuletnet.github.io/rivulet/ru/reference/config/rule-sets) | sing-box, mihomo, Surge |
| [Импорт](https://rivuletnet.github.io/rivulet/ru/guide/import) | Полные конфигурации Clash, mihomo, sing-box, Surge, ссылки на узлы и подписки |

## Подробнее

- [Как работает Rivulet](https://rivuletnet.github.io/rivulet/ru/guide/how-it-works). Этапы подключения и настройки, влияющие на каждый этап.
- [Справочник по конфигурации](https://rivuletnet.github.io/rivulet/ru/reference/config/). Структура файла, описание полей и поведение по умолчанию.
- [Справочник командной строки](https://rivuletnet.github.io/rivulet/ru/reference/cli). Все команды `rivulet`.
- [Архитектура Rivulet](https://rivuletnet.github.io/rivulet/ru/design). Принципы устройства ядра и их реализация.
- [Частые вопросы](https://rivuletnet.github.io/rivulet/ru/guide/faq)

## Участие в проекте и лицензия

С вопросами и предложениями [создайте issue](https://github.com/rivuletnet/rivulet/issues/new/choose). О проблемах безопасности [сообщайте конфиденциально](SECURITY.md). Перед началом разработки прочитайте [руководство для участников](CONTRIBUTING.md).

Код распространяется на условиях [GPL-3.0-or-later](LICENSE) с [дополнительным разрешением](EXCEPTION) на распространение вместе с перечисленными в нём компонентами Windows. Об использовании названия и значков см. [BRANDING](BRANDING), об источниках и лицензиях встроенных данных — [NOTICE](NOTICE).
