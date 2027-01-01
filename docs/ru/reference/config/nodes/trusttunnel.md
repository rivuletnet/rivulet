# TrustTunnel

[TrustTunnel 1.0](https://github.com/TrustTunnel/TrustTunnel/blob/master/PROTOCOL.md) передаёт TCP, UDP и ping через HTTP. По умолчанию используется HTTP/2.

```jsonc
"nodes": [
  { "name": "Токио", "type": "trusttunnel", "server": "proxy.example.org", "username": "alice", "password": "<пароль>" }
]
```

## Параметры

<!-- fields:node:trusttunnel -->

### `password`

Обязательное поле, строка.

Пароль.

### `username`

Обязательное поле, строка.

Имя пользователя без символа `:`.

### `http_version`

Необязательное поле, `h2`, `h3`. По умолчанию `h2`.

Версия HTTP. Значения `h2` и `h3` соответствуют HTTP/2 и HTTP/3. HTTP/3 не поддерживает `detour`.

### Общие параметры

См. также `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, `tls.insecure` в разделе [«Общие параметры»](common.md). TLS используется всегда. Указывать `tls.enabled` не нужно. Параметр `detour` доступен только с HTTP/2.

<!-- /fields -->

## HTTP/3

При `http_version` со значением `h3` используется HTTP/3. Включите его на сервере и убедитесь, что доступен соответствующий UDP-порт. При сбое перехода на HTTP/2 не происходит.

## Разрешение доменных имён

Для TCP домен назначения разрешает сервер, для UDP используются локальные настройки DNS.

## Ограничения

- Для ping требуется разрешение сервера.
- Адреса IPv6 из `::/96` недоступны для UDP и ping. Ограничение не затрагивает TCP.
