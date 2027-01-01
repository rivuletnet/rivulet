#!/usr/bin/env bash
# Makes the installer of the app with a kernel, on Windows (Git Bash): package.sh <directory of rivulet.exe>.
# Leaves build/package/Rivulet-setup.exe, unsigned, and beside it the folder that went into it.
set -euo pipefail
kernel=$(cd "${1:?usage: package.sh <directory of rivulet.exe>}" && pwd)
cd "$(dirname "$0")/.."
root=../..
app=build/package/Rivulet
[ -f "$kernel/rivulet.exe" ] || { echo "no rivulet.exe in $kernel" >&2; exit 1; }
# Hashes that came with the kernel must hold.
if [ -f "$kernel/SHA256SUMS" ]; then (cd "$kernel" && sha256sum --quiet -c SHA256SUMS); fi

# Inno Setup makes the installer: a fixed version from its own releases, kept in build/ and
# installed nowhere (its license lets anyone use it).
inno_version=7.1.1
inno_sha256=8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0
inno=build/tools/innosetup-$inno_version
if [ ! -f "$inno/ISCC.exe" ]; then
    mkdir -p build/tools
    # Not the folder's name with .exe: to Git Bash that would be the same file.
    setup=build/tools/get-innosetup.exe
    curl -fsSL -o "$setup" "https://github.com/jrsoftware/issrc/releases/download/is-${inno_version//./_}/innosetup-$inno_version-x64.exe"
    echo "$inno_sha256 *$setup" | sha256sum --quiet -c -
    MSYS2_ARG_CONV_EXCL='*' "$setup" /PORTABLE=1 /CURRENTUSER /VERYSILENT /SUPPRESSMSGBOXES "/DIR=$(cygpath -aw "$inno")"
    rm -f -- "$setup"
fi

rm -rf -- build/package
dotnet publish App -p:DebugType=None -p:DebugSymbols=false -c Release -v q -nologo -clp:NoSummary -o "$app"
rm -f -- "$app"/*.pdb
cp "$kernel/rivulet.exe" "$app/"
powershell -NoProfile -ExecutionPolicy Bypass -File "$root/scripts/wintun.ps1" -OutputDirectory "$app"
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/licenses.ps1 -OutputDirectory "$app/licenses"
for part in common desktop windows; do
    cp "$root/tools/licenses/generated/$part/"* "$app/licenses/"
done
panel=${RIVULET_PANEL_DIST:-$root/panel/dist}
if [[ -d "$panel/.notices" ]]; then cp "$panel/.notices/"* "$app/licenses/"; fi
cp "$root/LICENSE" "$app/LICENSE.txt"
# The documentation `rivulet --help` points at.
cp -R "$root/docs" "$app/docs"
for part in RivuletApp.exe RivuletApp.pri App.xbf Colors.gen.xbf zh/Rivulet.Core.resources.dll ru/Rivulet.Core.resources.dll rivulet.exe wintun.dll wintun-license.txt; do
    [ -f "$app/$part" ] || { echo "missing from the package: $part" >&2; exit 1; }
done
# Visual Studio's runtime is on the computers of developers, this one too, and not on everyone's.
if lacking=$(grep -rlaiE '(vcruntime|msvcp)[0-9_]+\.dll' --include='*.exe' --include='*.dll' "$app"); then
    echo "needs Visual Studio's runtime, which the package does not bring: $lacking" >&2
    exit 1
fi
version=$("$root/scripts/version.sh")
brought=$("$app/rivulet.exe" --version | tr -d '\r')
case "$brought" in "rivulet $version" | "rivulet $version+"*) ;; *) echo "the app is $version, its kernel $brought" >&2; exit 1 ;; esac
MSYS2_ARG_CONV_EXCL='*' "$inno/ISCC.exe" /Q "/DPackage=$(cygpath -aw "$app")" "/DVersion=$version" "$(cygpath -aw installer/Rivulet.iss)"
sha256sum build/package/Rivulet-setup.exe
du -sh "$app" build/package/Rivulet-setup.exe
