#!/bin/sh
# Builds a signed Rivulet.app and swaps it into /Applications, the copy people
# open: a build left in build/ alone changes nothing for them.
#
#   RIVULET_SIGN_IDENTITY="Developer ID Application: …" scripts/install-app.sh
#   scripts/install-app.sh --no-build    install build/Rivulet.app as it is
#
# The app offers to restart the system service on the new kernel by itself.
set -eu
cd "$(dirname "$0")/.."
dest="${RIVULET_APPLICATIONS:-/Applications}/Rivulet.app"
if [ "${1:-}" != --no-build ]; then
    : "${RIVULET_SIGN_IDENTITY:?an ad hoc build cannot register the system service}"
    scripts/build-app.sh
fi
codesign --verify --deep --strict build/Rivulet.app
if codesign -dv build/Rivulet.app 2>&1 | grep -q '^TeamIdentifier=not set'; then
    echo "build/Rivulet.app is signed ad hoc: it cannot register the system service" >&2
    exit 1
fi

# Copied beside the old one first, so a full disk leaves that in place.
new="$dest.new"
rm -rf "$new"
trap 'rm -rf "$new"' EXIT
ditto build/Rivulet.app "$new"
codesign --verify --deep --strict "$new"
if [ -z "${RIVULET_APPLICATIONS:-}" ]; then
    osascript -e 'if application id "dev.rivulet.Rivulet" is running then tell application id "dev.rivulet.Rivulet" to quit'
    # `quit` returns before the app is gone, and `open` would raise the old one.
    for _ in 1 2 3 4 5 6 7 8 9 10; do pgrep -qx Rivulet || break; sleep 1; done
    ! pgrep -qx Rivulet || { echo "Rivulet is still running" >&2; exit 1; }
fi
rm -rf "$dest"
mv "$new" "$dest"
[ -n "${RIVULET_APPLICATIONS:-}" ] || open "$dest"
echo "installed $dest"
