#!/bin/sh
# Puts a built Rivulet.app into the disk image people download: a window with the App, an arrow and
# 应用程序 to drag it to.
#
#   scripts/build-dmg.sh [App] [image]     build/Rivulet.app -> build/Rivulet.dmg
#   scripts/build-dmg.sh --window [App]    lay the window out again with Finder and keep it in
#                                          Support/dmg/window (after moving an icon or
#                                          resizing the picture). Needs a login session whose
#                                          Finder may be controlled; it opens a window there.
#
# With RIVULET_SIGN_IDENTITY the image is signed too.
set -eu
cd "$(dirname "$0")/.."
layout=0
if [ "${1:-}" = --window ]; then
    layout=1
    shift
fi
app="${1:-build/Rivulet.app}"
image="${2:-build/Rivulet.dmg}"
[ -d "$app/Contents/MacOS" ] || { echo "error: no App at $app; run scripts/build-app.sh" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
stage="$work/stage"
mkdir -p "$stage/.background"
ditto "$app" "$stage/Rivulet.app"
ln -s /Applications "$stage/应用程序"
swift Support/dmg/background.swift "$work"
tiffutil -cathidpicheck "$work/background.png" "$work/background@2x.png" -out "$stage/.background/background.tiff" 2>/dev/null

if [ $layout = 1 ]; then
    hdiutil create -quiet -volname Rivulet -srcfolder "$stage" -fs HFS+ -format UDRW "$work/window.dmg"
    hdiutil attach -quiet "$work/window.dmg"
    osascript <<'AS'
tell application "Finder" to tell disk "Rivulet"
    open
    delay 1
    set w to container window
    set current view of w to icon view
    set toolbar visible of w to false
    set statusbar visible of w to false
    set bounds of w to {200, 140, 840, 548}
    set o to icon view options of w
    set arrangement of o to not arranged
    set icon size of o to 128
    set text size of o to 13
    set background picture of o to file ".background:background.tiff"
    set position of item "Rivulet.app" to {170, 180}
    set position of item "应用程序" to {470, 180}
    close
    open
    delay 3
    close
end tell
AS
    # Finder writes the file when the image leaves.
    hdiutil detach -quiet /Volumes/Rivulet
    mkdir "$work/mount"
    hdiutil attach -quiet -nobrowse -mountpoint "$work/mount" "$work/window.dmg"
    python3 -m venv "$work/python"
    "$work/python/bin/pip" -q install ds-store==1.3.4
    "$work/python/bin/python" Support/dmg/window.py "$work/mount/.DS_Store" Support/dmg/window
    hdiutil detach -quiet "$work/mount"
    echo Support/dmg/window
    exit 0
fi

cp Support/dmg/window "$stage/.DS_Store"
rm -f "$image"
hdiutil create -quiet -volname Rivulet -srcfolder "$stage" -fs HFS+ -format ULFO "$image"
if [ -n "${RIVULET_SIGN_IDENTITY:-}" ]; then
    codesign --force --timestamp --sign "$RIVULET_SIGN_IDENTITY" "$image"
fi
hdiutil verify -quiet "$image"
echo "$image"
