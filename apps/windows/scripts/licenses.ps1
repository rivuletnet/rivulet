# From apps/windows after publish. Read only local NuGet packages used by this build.
param([Parameter(Mandatory=$true)][string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
$assets = Get-Content -Raw -Encoding UTF8 build/obj/App/project.assets.json | ConvertFrom-Json
$policy = Get-Content -Raw ../../tools/licenses/policy.json | ConvertFrom-Json
$packages = @($assets.libraries.PSObject.Properties | Where-Object { $_.Value.type -eq 'package' } | ForEach-Object { $_.Name })
$changed = Compare-Object $policy.nuget $packages
if ($changed) { throw "Review NuGet license changes: $($changed | Out-String)" }
$runtime = $assets.project.frameworks.PSObject.Properties.Value.downloadDependencies |
    Where-Object { $_.name -eq 'Microsoft.NETCore.App.Runtime.win-x64' }
if (!$runtime -or $runtime.version -notmatch '^\[([0-9.]+), \1\]$') { throw 'Review .NET runtime version' }
$packages += "$($runtime.name)/$($Matches[1])"
$sdk = $assets.project.frameworks.PSObject.Properties.Value.downloadDependencies |
    Where-Object { $_.name -eq 'Microsoft.Windows.SDK.NET.Ref' }
if ($sdk.version -ne '[10.0.26100.57, 10.0.26100.57]') { throw 'Review Windows SDK license' }
$utf8 = New-Object System.Text.UTF8Encoding($false)
$files = @{}
$entries = New-Object System.Collections.ArrayList
$agreement = [ordered]@{}
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null

function Add-Grant($Package, $Group, $License, $Text, $Source, $RequireAgreement) {
    $name, $version = $Package.Split('/')
    $Text = $Text.Trim()
    if (!$files.ContainsKey($Text)) {
        $files[$Text] = "runtime-$($files.Count).txt"
        [IO.File]::WriteAllText("$OutputDirectory/$($files[$Text])", $Text, $utf8)
    }
    if ($RequireAgreement) { $agreement[$Text] = $Group }
    $null = $entries.Add(@{
        group = $Group; name = $name; version = $version; license = $License
        copyright = ''; source = $Source; body = $files[$Text]
    })
}

function Add-Terms($Package, $Group, $File) {
    $source, $body = (Get-Content -Encoding UTF8 -Raw "../../tools/licenses/texts/$File") -split "`n", 2
    Add-Grant $Package $Group 'Microsoft' $body $source.Trim() $true
}

Add-Terms 'Microsoft.Windows.SDK.NET.Ref/10.0.26100.57' 'Windows SDK' 'Windows-SDK'
foreach ($package in $packages) {
    if ($package -like 'Microsoft.Windows.SDK.BuildTools*') { continue }
    if ($package -eq 'Microsoft.Graphics.Win2D/1.4.0') {
        Add-Terms $package 'Win2D' 'Win2D'
        continue
    }
    $group = 'Windows App SDK'
    $license = 'Microsoft'
    if ($package -like 'Microsoft.NETCore.*') { $group = '.NET'; $license = 'MIT' }
    if ($package -like 'Microsoft.Web.WebView2/*') { $group = 'WebView2'; $license = 'BSD 3-Clause' }
    $found = $false
    foreach ($folder in $assets.packageFolders.PSObject.Properties.Name) {
        $dir = Join-Path $folder $package
        if (!(Test-Path $dir)) { continue }
        foreach ($file in Get-ChildItem -File $dir) {
            if ($file.Name -notmatch '^(LICENSE|NOTICE|THIRD-PARTY-NOTICES)\.txt$') { continue }
            $grant = $file.Name -eq 'LICENSE.txt'
            if ($grant) { $found = $true }
            Add-Grant $package $group $license ([IO.File]::ReadAllText($file.FullName)) "https://www.nuget.org/packages/$package" $grant
        }
        break
    }
    if (!$found) { throw "Missing terms for $package" }
}

[IO.File]::WriteAllText("$OutputDirectory/runtime.json", (ConvertTo-Json -InputObject $entries.ToArray()), $utf8)
$sections = @('Rivulet - GPL-3.0-or-later - Copyright (c) 2026 Rivulet contributors')
foreach ($file in 'LICENSE', 'EXCEPTION', 'BRANDING') {
    $sections += (Get-Content -Raw -Encoding UTF8 "../../$file").Trim()
}
foreach ($body in $agreement.Keys) {
    $sections += "$($agreement[$body])`n`n$body"
}
$sections += 'Wintun 0.14.1' + "`n`n" + (Get-Content -Raw -Encoding UTF8 ../../third_party/wintun/LICENSE.txt).Trim()
# Inno Setup reads the UTF-8 BOM. Settings and Setup use the same file.
$joined = ($sections -join "`n`n----------------------------------------`n`n") -replace "\r?\n", "`r`n"
[IO.File]::WriteAllText("$OutputDirectory/agreement.txt", $joined, [Text.Encoding]::UTF8)
