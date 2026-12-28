# Windows PowerShell 5.1. The source export omits the private checkout's offline copy.
param([string]$OutputDirectory, [string]$CacheDirectory = "$env:LOCALAPPDATA\Rivulet\BuildCache")
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$dll = Join-Path $root 'third_party\wintun\amd64\wintun.dll'
$expected = (Get-Content -Raw "$root\tools\licenses\policy.json" | ConvertFrom-Json).'wintun_0.14.1'
$zipHash = '07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51'
$url = 'https://www.wintun.net/builds/wintun-0.14.1.zip'

function Confirm-FileHash($Path, $Digest) {
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash -ne $Digest) {
        throw "Wintun SHA-256 mismatch: $Path"
    }
}

if (!(Test-Path -LiteralPath $dll)) {
    New-Item -ItemType Directory -Force -Path $CacheDirectory | Out-Null
    $archive = Join-Path $CacheDirectory 'wintun-0.14.1.zip'
    $temp = Join-Path $CacheDirectory ([guid]::NewGuid().ToString())
    New-Item -ItemType Directory -Path $temp | Out-Null
    try {
        if (!(Test-Path -LiteralPath $archive)) {
            try {
                Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile "$temp\driver.zip" -TimeoutSec 60
            } catch {
                throw "Wintun unavailable. Cache $url at $archive for an offline build. $_"
            }
            Confirm-FileHash "$temp\driver.zip" $zipHash
            Move-Item "$temp\driver.zip" $archive
        }
        Confirm-FileHash $archive $zipHash
        Expand-Archive -LiteralPath $archive -DestinationPath $temp
        $extracted = "$temp\wintun\bin\amd64\wintun.dll"
        Confirm-FileHash $extracted $expected
        New-Item -ItemType Directory -Force -Path (Split-Path $dll) | Out-Null
        Copy-Item $extracted $dll
    } finally {
        Remove-Item -LiteralPath $temp -Recurse -Force
    }
}
Confirm-FileHash $dll $expected
if ($OutputDirectory) {
    Copy-Item $dll (Join-Path $OutputDirectory 'wintun.dll')
    Copy-Item "$root\third_party\wintun\LICENSE.txt" (Join-Path $OutputDirectory 'wintun-license.txt')
}
