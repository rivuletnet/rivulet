# Примеры конфигурации

Примеры можно адаптировать под свои задачи. В первых трёх разделах приведены фрагменты для существующей конфигурации, далее — полные файлы. О полях см. [конфигурацию](../reference/config/index.md).

## Прямой доступ к китайским сайтам

Остальные подключения обрабатывает `final`. Список доменов идёт первым, чтобы сократить число разрешений имён. С `resolve` домен сначала разрешается, затем результат сверяется со списком адресов. Без этого параметра список проверяется только для целей, заданных IP-адресом.

```jsonc
"rule_sets": [
  { "name": "Домены Китая", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn-domains.srs" },
  { "name": "Адреса Китая", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn-ips.srs" }
],
"rules": [
  { "rule_set": "Домены Китая", "to": "direct" },
  { "rule_set": "Адреса Китая", "resolve": true, "to": "direct" }
]
```

## Группы по регионам

Отбираем узлы одного региона из подписки по имени и автоматически выбираем узел с наименьшей задержкой.

```jsonc
"groups": [
  {
    "name": "Гонконг",
    "type": "urltest",
    "members": [{ "subscription": "Провайдер", "include": "Гонконг|HK", "exclude": "Тест" }]
  }
]
```

## Отдельный узел для игр и звонков

Игры и голосовые звонки используют UDP. Если обычный узел не поддерживает UDP или работает плохо, направьте UDP через другой узел, сохранив возможность выбрать прямой доступ.

```jsonc
"groups": [{ "name": "Выход UDP", "members": ["Гонконг", "direct"] }],
"rules": [{ "network": "udp", "to": "Выход UDP" }]
```

## Полные файлы

В каждом примере есть конфигурация и соответствующие [настройки устройства](../reference/device.md). Перед использованием замените адреса серверов, учётные данные, ключи и адреса наборов правил. Файлы находятся в каталоге `examples` в исходном коде и архиве для Linux. Проверить их можно следующими командами.

```sh
state=$(mktemp -d)
install -m 600 examples/daily.device.json "$state/device.jsonc"
rivulet --state-dir "$state" config check examples/daily.jsonc
```

При работающем ядре добавьте конфигурацию командой `rivulet profiles add <имя> --file <конфигурация>` и обновите настройки устройства через `rivulet device set <настройки устройства>`.

### Прямой доступ

Все подключения идут напрямую. Подходит для проверки порта прокси.

Файлы [`minimal.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/minimal.jsonc) и [`minimal.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/minimal.device.json).

<<< ../../../examples/minimal.jsonc
<<< ../../../examples/minimal.device.json

### Управляемая конфигурация

Поставщик управляет узлами, группами, правилами и DNS. До первой успешной загрузки подключения отклоняются.

Файлы [`managed.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/managed.jsonc) и [`managed.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/managed.device.json).

<<< ../../../examples/managed.jsonc
<<< ../../../examples/managed.device.json

### Собственные узлы

Домены `.cn` доступны напрямую. Остальной UDP идёт через Гонконг, TCP — через Токио. В режиме `global` все подключения, кроме локальной сети и устройств Tailscale, идут через группу «Повседневный маршрут» (`日常线路`). Узел в Токио не поддерживает UDP, поэтому его передаёт узел в Гонконге из той же группы. В настройках устройства включены TUN и веб-панель. Создайте хеш пароля панели командой `rivulet passwd`.

Файлы [`daily.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/daily.jsonc) и [`daily.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/daily.device.json).

<<< ../../../examples/daily.jsonc
<<< ../../../examples/daily.device.json

### Подписка, собственные узлы и наборы правил

Китайские домены и адреса доступны напрямую. QUIC блокируется для перехода приложений на TCP, остальной UDP идёт через Гонконг. Сначала проверяется режим `direct`, затем блокируется QUIC и только потом проверяется `global`. Поэтому в `global` QUIC тоже заблокирован. Эти правила по режимам и протоколам не указывают явно локальные цели или Tailscale. Локальные устройства по-прежнему доступны напрямую, а устройства Tailscale — через соответствующую конечную точку.

Файлы [`split-routing.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/split-routing.jsonc) и [`split-routing.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/split-routing.device.json).

<<< ../../../examples/split-routing.jsonc
<<< ../../../examples/split-routing.device.json

### Ручная группа и локальный набор правил

Сначала реклама блокируется по локальному и удалённому наборам, указанные сайты открываются через группу «Повседневный маршрут» (`日常线路`), остальные — напрямую. Путь `rules/blocked.json` задан относительно файла конфигурации. Сохраните оба файла. На телефоне нельзя приложить дополнительный файл, поэтому используйте удалённый набор.

Файлы [`selector.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/selector.jsonc), [`selector.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/selector.device.json) и [`rules/blocked.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/rules/blocked.json).

<<< ../../../examples/selector.jsonc
<<< ../../../examples/selector.device.json
<<< ../../../examples/rules/blocked.json

### Собственные DNS-серверы

Имена узлов и китайские домены разрешает DoH в Китае, устройства Tailscale — MagicDNS, локальные имена — DNS текущей сети. Остальные запросы идут через узел на зарубежный DoT. IP китайского DoH должен соответствовать имени в сертификате.

Файлы [`own-dns.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/own-dns.jsonc) и [`own-dns.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/own-dns.device.json).

<<< ../../../examples/own-dns.jsonc
<<< ../../../examples/own-dns.device.json

### Офисная сеть WireGuard

В туннель направляется только `10.42.0.0/16`, остальное идёт напрямую. Открытый ключ удалённого участника записывается в конфигурацию, локальный закрытый ключ и адрес туннеля — в настройки устройства.

Файлы [`wireguard.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/wireguard.jsonc) и [`wireguard.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/wireguard.device.json).

<<< ../../../examples/wireguard.jsonc
<<< ../../../examples/wireguard.device.json

### Прокси-шлюз локальной сети

На локальном адресе шлюза доступны HTTP и SOCKS5 с аутентификацией. Трафик пересылается через вышестоящий HTTPS-прокси. Клиенты без действительных учётных данных получают отказ.

Файлы [`lan-gateway.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/lan-gateway.jsonc) и [`lan-gateway.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/lan-gateway.device.json).

<<< ../../../examples/lan-gateway.jsonc
<<< ../../../examples/lan-gateway.device.json
