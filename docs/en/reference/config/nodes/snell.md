# Snell

Snell is an encrypted TCP and UDP proxy protocol designed by the Surge team. Rivulet supports v4, v5, and v6.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "snell", "server": "snell.example.org:443", "version": 6, "psk": "<key of at least 12 bytes>" }
]
```

## Parameters

<!-- fields:node:snell -->

### `psk`

Required, string.

Pre-shared key. v6 requires at least 12 bytes. Keys longer than 193 bytes cause errors on the official server.

### `version`

Required. Allowed values are `6`, `5`, or `4`.

Protocol version. Must match the server. `4` and `5` behave identically.

### `mode`

Optional. Allowed values are `default`, `unshaped`, or `unsafe-raw`. Default is `default`.

Mode for v6 only. Must match the server. `default` shapes traffic, `unshaped` disables shaping, and `unsafe-raw` disables encryption for debugging only.

### `reuse`

Optional, boolean. Default is `true`.

Whether to reuse idle connections.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, and `detour`.

<!-- /fields -->

## Versions

`version` must match the server. `5` behaves like `4`. The v5 QUIC proxy mode is unsupported. All versions reject `obfs`.

## Incorrect key

UDP reports an authentication failure. TCP usually just disconnects, making this indistinguishable from other failures.
