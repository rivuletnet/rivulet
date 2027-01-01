#!/bin/sh
# Builds Rivulet.app: a release build of the `Rivulet` executable, the kernel
# (`rivulet`, built from this repository) and the launchd job that runs it as a
# system service, signed.
#
#   scripts/build-app.sh            -> build/Rivulet.app
#   scripts/build-app.sh debug      -> a debug build of the app instead
#
# Environment:
#   RIVULET_SIGN_IDENTITY  codesign identity, such as "Developer ID Application: …".
#                          Without it the bundle is signed ad hoc: enough to run the app,
#                          not to register the service (SMAppService needs a team).
#   RIVULET_KERNEL         an already built `rivulet` to bundle instead of building one.
#   RIVULET_PREVIEW_OF     installed Rivulet or Rivulet Preview to borrow a signed kernel
#                          from for a separately identified local Rivulet Preview.app.
#                          With RIVULET_SIGN_IDENTITY the client must match the kernel's team.
#   RIVULET_NO_KERNEL=1    leave the kernel out (the app then only connects to a kernel
#                          started otherwise).
#   RIVULET_BUILD          the kernel's build identifier, instead of the version and commit.
#   RIVULET_PROVISIONING_PROFILE
#                          a Developer ID provisioning profile of dev.rivulet.Rivulet with Time
#                          Sensitive Notifications: embedded, with that entitlement, so
#                          notifications of failing connections break through Focus. Without
#                          it they arrive as ordinary ones: Developer ID alone cannot carry the
#                          entitlement (the system kills the app at launch).
#
# The identity stays outside the repository.
set -eu
if [ -n "${RIVULET_PREVIEW_OF:-}" ]; then
    if [ -n "${RIVULET_KERNEL:-}${RIVULET_BUILD:-}${RIVULET_PROVISIONING_PROFILE:-}" ] || [ "${RIVULET_NO_KERNEL:-}" = 1 ]; then
        echo "error: a local preview takes its kernel and build from RIVULET_PREVIEW_OF and does not embed a provisioning profile" >&2
        exit 1
    fi
    original="$(cd "$RIVULET_PREVIEW_OF" && pwd -P)"
    codesign --verify --strict --deep "$original"
    case "$(plutil -extract CFBundleIdentifier raw "$original/Contents/Info.plist")" in
        dev.rivulet.Rivulet|dev.rivulet.Rivulet.Preview) ;;
        *) echo "error: expected an installed Rivulet or Rivulet Preview" >&2; exit 1 ;;
    esac
    RIVULET_KERNEL="$original/Contents/Helpers/rivulet"
    RIVULET_BUILD="$(plutil -extract RivuletKernelBuild raw "$original/Contents/Info.plist")"
    test -x "$RIVULET_KERNEL" && test -n "$RIVULET_BUILD" || {
        echo "error: the installed copy has no bundled kernel or build identifier" >&2
        exit 1
    }
fi
cd "$(dirname "$0")/.."
root="$(cd ../.. && pwd)"
config="${1:-release}"

if [ "${RIVULET_DISTRIBUTION:-}" = 1 ]; then
    swift build -j 4 -c "$config" --product Rivulet -Xswiftc -DRIVULET_DISTRIBUTION
else
    swift build -c "$config" --product Rivulet
fi
bin="$(swift build -c "$config" --product Rivulet --show-bin-path)"
app=build/Rivulet.app
if [ -n "${RIVULET_PREVIEW_OF:-}" ]; then
    app="build/Rivulet Preview.app"
    if [ "$app" -ef "$original" ]; then
        echo "error: preview output would replace the original" >&2
        exit 1
    fi
fi
# Put together beside the last build and swapped in at the end: a service that this build's App
# runs takes the App for deleted when it is gone for a minute.
built="$app"
app="build/new/$(basename "$app")"
rm -rf build/new
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin/Rivulet" "$app/Contents/MacOS/Rivulet"
cp -R "$bin/Rivulet_RivuletControlBase.bundle" "$app/Contents/Resources/"
cp -R Support/*.lproj "$app/Contents/Resources/"
if [ "${RIVULET_DISTRIBUTION:-}" = 1 ]; then
    strip -S -x "$app/Contents/MacOS/Rivulet"
fi
cp Support/Info.plist "$app/Contents/Info.plist"
version="$("$root/scripts/version.sh")"
plutil -insert CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
# Each build is newer than the one before, for the system and for Finder's question about
# replacing an App.
plutil -replace CFBundleVersion -string "$(date +%y%m%d.%H.%M%S)" "$app/Contents/Info.plist"
if [ -n "${RIVULET_PREVIEW_OF:-}" ]; then
    plutil -replace CFBundleIdentifier -string dev.rivulet.Rivulet.Preview "$app/Contents/Info.plist"
    plutil -replace CFBundleName -string 'Rivulet Preview' "$app/Contents/Info.plist"
    plutil -replace CFBundleDisplayName -string 'Rivulet 预览' "$app/Contents/Info.plist"
fi
# Compile both the system appearances and the Finder fallback before signing.
minimum="$(plutil -extract LSMinimumSystemVersion raw Support/Info.plist)"
xcrun actool "$PWD/Support/Rivulet.icon" --platform macosx --target-device mac \
    --minimum-deployment-target "$minimum" --app-icon Rivulet \
    --compile "$PWD/$app/Contents/Resources" --output-partial-info-plist "$PWD/build/Icon.plist" \
    --output-format human-readable-text --warnings --errors
/usr/libexec/PlistBuddy -c 'Merge build/Icon.plist' "$app/Contents/Info.plist"
for part in common macos desktop; do
    cp -R "$root/tools/licenses/generated/$part" "$app/Contents/Resources/"
done
# The examples the no-configuration guide starts from.
mkdir -p "$app/Contents/Resources/examples"
cp "$root"/examples/*.jsonc "$app/Contents/Resources/examples/"
# The documentation `rivulet --help` points at.
# Keep the site builder and its local cache out of the app.
mkdir -p "$app/Contents/Resources/docs"
cp -R "$root/docs/"* "$app/Contents/Resources/docs/"

if [ "${RIVULET_NO_KERNEL:-}" != 1 ]; then
    # The kernel's build identifier, computed as crates/cli/build.rs does and passed to it,
    # so the app knows which kernel it carries (it restarts an older service).
    commit="$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null || true)"
    if [ -n "${RIVULET_BUILD:-}" ]; then
        # Given explicitly, as the end-to-end test does to make two different builds.
        build="$RIVULET_BUILD"
    elif [ -n "$commit" ]; then
        dirty=""
        if [ -n "$(git -C "$root" status --porcelain --untracked-files=no -- crates Cargo.toml Cargo.lock rust-toolchain.toml)" ]; then
            dirty=".dirty"
        fi
        build="$version+$commit$dirty"
    else
        build="$version"
    fi
    if [ -n "${RIVULET_KERNEL:-}" ]; then
        kernel="$RIVULET_KERNEL"
    else
        (cd "$root" && RIVULET_BUILD="$build" cargo build --release --locked -p rivulet-cli --features panel)
        kernel="$root/target/release/rivulet"
    fi
    mkdir -p "$app/Contents/Helpers" "$app/Contents/Library/LaunchDaemons"
    cp "$kernel" "$app/Contents/Helpers/rivulet"
    if [ -d "${RIVULET_PANEL_DIST:-$root/panel/dist}/.notices" ]; then
        cp -R "${RIVULET_PANEL_DIST:-$root/panel/dist}/.notices" "$app/Contents/Resources/panel"
    fi
    xcrun swiftc -O -target arm64-apple-macos26.0 Support/LoginItem.swift -o "$app/Contents/Helpers/login-item" \
        -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$app/Contents/Info.plist"
    cp Support/dev.rivulet.Rivulet.daemon.plist "$app/Contents/Library/LaunchDaemons/"
    plutil -insert RivuletKernelBuild -string "$build" "$app/Contents/Info.plist"
fi

# Inside out: the kernel first, then the bundle.
if [ -n "${RIVULET_PREVIEW_OF:-}" ]; then
    sign() { codesign --force --options runtime --sign "${RIVULET_SIGN_IDENTITY:--}" --timestamp=none "$@"; }
elif [ -n "${RIVULET_SIGN_IDENTITY:-}" ]; then
    sign() { codesign --force --options runtime --timestamp --sign "$RIVULET_SIGN_IDENTITY" "$@"; }
else
    sign() { codesign --force --sign - --timestamp=none "$@"; }
fi
if [ -f "$app/Contents/Helpers/rivulet" ] && [ -z "${RIVULET_PREVIEW_OF:-}" ]; then
    sign --identifier dev.rivulet.Rivulet.kernel "$app/Contents/Helpers/rivulet"
    # The app's own identity, which is what the login item is kept under.
    sign --identifier dev.rivulet.Rivulet "$app/Contents/Helpers/login-item"
fi
# The app's entitlements: location, to read the Wi-Fi name (hardened runtime); with a
# provisioning profile also time-sensitive notifications, and the identifiers a profile's
# entitlements are checked against.
entitlements=Support/Rivulet.entitlements
if [ -n "${RIVULET_PROVISIONING_PROFILE:-}" ]; then
    cp "$RIVULET_PROVISIONING_PROFILE" "$app/Contents/embedded.provisionprofile"
    profile="$(mktemp)"
    security cms -D -i "$RIVULET_PROVISIONING_PROFILE" > "$profile"
    entitlements="$(mktemp)"
    cp Support/Rivulet.entitlements "$entitlements"
    for key in com.apple.application-identifier com.apple.developer.team-identifier; do
        value="$(/usr/libexec/PlistBuddy -c "Print :Entitlements:$key" "$profile")"
        plutil -insert "$key" -string "$value" "$entitlements"
    done
    plutil -insert com.apple.developer.usernotifications.time-sensitive -bool true "$entitlements"
    rm -f "$profile"
fi
sign --entitlements "$entitlements" "$app"

# Registering the service with SMAppService needs the app and the helper signed by the same
# team, with the hardened runtime. Check that here rather than at the first switch-on.
codesign --verify --strict --deep "$app"
if [ -n "${RIVULET_PREVIEW_OF:-}" ]; then
    cmp "$RIVULET_KERNEL" "$app/Contents/Helpers/rivulet"
fi
if [ -n "${RIVULET_SIGN_IDENTITY:-}" ]; then
    team() { codesign -dv "$1" 2>&1 | sed -n 's/^TeamIdentifier=//p'; }
    runtime() { codesign -dv "$1" 2>&1 | grep -q 'flags=.*(runtime)' && echo yes || echo no; }
    app_team="$(team "$app")"
    if [ -z "$app_team" ] || [ "$app_team" = "not set" ]; then
        echo "error: $app has no team; RIVULET_SIGN_IDENTITY must be a Developer ID or Apple Development identity" >&2
        exit 1
    fi
    if [ "$(runtime "$app")" != yes ]; then
        echo "error: $app is not signed with the hardened runtime" >&2
        exit 1
    fi
    if [ -f "$app/Contents/Helpers/rivulet" ]; then
        kernel_team="$(team "$app/Contents/Helpers/rivulet")"
        if [ "$kernel_team" != "$app_team" ]; then
            echo "error: the kernel is signed by team '$kernel_team', the app by '$app_team'" >&2
            exit 1
        fi
        if [ "$(runtime "$app/Contents/Helpers/rivulet")" != yes ]; then
            echo "error: the kernel is not signed with the hardened runtime" >&2
            exit 1
        fi
        plutil -lint "$app/Contents/Library/LaunchDaemons/dev.rivulet.Rivulet.daemon.plist" >/dev/null
    fi
    echo "signed by team $app_team with the hardened runtime"
fi
rm -rf "$built"
mv "$app" "$built"
rmdir build/new
echo "$built"
