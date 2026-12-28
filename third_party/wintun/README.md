# Wintun

Public source archives omit the DLL. Run [scripts/wintun.ps1](../../scripts/wintun.ps1) to restore it from a verified cache or the official package.

The driver behind the TUN interface on Windows, as published by WireGuard LLC:
`amd64/wintun.dll` and `LICENSE.txt` from <https://www.wintun.net/builds/wintun-0.14.1.zip>, unmodified.

- zip, SHA-256: `07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51` (as on the site)
- `amd64/wintun.dll`, SHA-256: `e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce`

Ship the DLL and its license next to `rivulet.exe`, which loads it from there only. Rivulet calls it through the functions of the zip's `wintun.h` (GPL-2.0 or MIT, used under MIT), which is what the license permits.
