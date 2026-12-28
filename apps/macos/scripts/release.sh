#!/bin/sh
# The Mac version people download, in one command: builds the panel, the kernel and the App, signs
# them, makes the disk image, has Apple notarize it, staples the ticket on and checks the
# result as a Mac that downloaded it does.
#
#   RIVULET_SIGN_IDENTITY="Developer ID Application: …" scripts/release.sh
#   … scripts/release.sh --check          everything up to the upload: nothing is sent to Apple
#   … scripts/release.sh --check --no-build
#                                         the same with build/Rivulet.app as it is
#   … scripts/release.sh --finish <id>    go on with an upload Apple had not finished with
#
# Notarizing needs the Apple Account of the identity's team, kept in the login keychain under a name,
# once (asks for an app-specific password from account.apple.com):
#
#   xcrun notarytool store-credentials rivulet-notary --apple-id … --team-id …
#
# RIVULET_NOTARY_PROFILE names another one. Neither is written anywhere in the repository.
set -eu
cd "$(dirname "$0")/.."
root="$(cd ../.. && pwd)"
app=build/Rivulet.app
image=build/Rivulet.dmg
profile="${RIVULET_NOTARY_PROFILE:-rivulet-notary}"
: "${RIVULET_SIGN_IDENTITY:?a Developer ID Application identity (security find-identity -v -p codesigning)}"

die() { echo "error: $*" >&2; exit 1; }

send=1 build=1 resume=""
while [ $# -gt 0 ]; do
    case "$1" in
        --check) send=0 ;;
        --no-build) build=0 ;;
        --finish) resume="${2:?the upload\'s id}"; shift ;;
        *) die "unknown argument $1" ;;
    esac
    shift
done
[ $build = 1 ] || [ $send = 0 ] || die "--no-build goes with --check: a release is built from its commit"

# What Apple rejects an upload for, found here instead of after minutes of waiting.
check_signed() {
    [ -d "$app" ] || die "no $app"
    codesign --verify --deep --strict "$app"
    list="$(mktemp)"
    find "$app" -type f -exec sh -c 'for f; do case "$(file -b "$f")" in *Mach-O*) echo "$f" ;; esac; done' sh {} + > "$list"
    team="$(codesign -dv "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')"
    failed=0
    while IFS= read -r file; do
        about="$(codesign -dvv "$file" 2>&1)" || about=""
        wrong=""
        echo "$about" | grep -q '^Authority=Developer ID Application' || wrong="$wrong; not signed with a Developer ID"
        echo "$about" | grep -q "^TeamIdentifier=$team\$" || wrong="$wrong; signed by another team than the App"
        echo "$about" | grep -q '^CodeDirectory.*flags=.*runtime' || wrong="$wrong; no hardened runtime"
        echo "$about" | grep -q '^Timestamp=' || wrong="$wrong; no secure timestamp"
        if codesign -d --entitlements - --xml "$file" 2>/dev/null | grep -q 'get-task-allow'; then
            wrong="$wrong; has get-task-allow, a debugging entitlement"
        fi
        [ -z "$wrong" ] && echo "ok: $file" || { echo "error: $file: ${wrong#; }" >&2; failed=1; }
    done < "$list"
    [ -s "$list" ] || failed=1
    rm -f "$list"
    [ $failed = 0 ] || exit 1
    [ -x "$app/Contents/Helpers/rivulet" ] || die "the App has no kernel"
}

check_image() {
    about="$(codesign -dvv "$image" 2>&1)"
    echo "$about" | grep -q '^Authority=Developer ID Application' || die "$image is not signed with a Developer ID"
    echo "$about" | grep -q '^Timestamp=' || die "$image has no secure timestamp"
    # The App in the image is the one checked, unharmed by the copy.
    mount="$(mktemp -d)"
    hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount" "$image"
    ok=1
    codesign --verify --deep --strict "$mount/Rivulet.app" || ok=0
    diff -r "$app" "$mount/Rivulet.app" > /dev/null || ok=0
    if [ "$1" = notarized ]; then
        spctl --assess --type execute -vv "$mount/Rivulet.app" || ok=0
    fi
    hdiutil detach -quiet "$mount"
    rmdir "$mount"
    [ $ok = 1 ] || die "the App in $image is not the one built, or the system refuses it"
    echo "ok: $image"
}

# Waits for Apple's answer about upload $1, then makes the image one that opens offline too.
finish() {
    answer="$(xcrun notarytool wait "$1" --keychain-profile "$profile" --timeout 1h --output-format json)" ||
        die "no answer yet. Go on later with: scripts/release.sh --finish $1"
    state="$(echo "$answer" | plutil -extract status raw -)"
    if [ "$state" != Accepted ]; then
        xcrun notarytool log "$1" --keychain-profile "$profile" >&2 || true
        die "Apple's answer is '$state'; its reasons are above"
    fi
    xcrun stapler staple "$image"
    xcrun stapler validate "$image"
    spctl --assess --type open --context context:primary-signature -vv "$image"
    check_image notarized
    echo "notarized: $PWD/$image"
    shasum -a 256 "$image"
}

if [ -n "$resume" ]; then
    finish "$resume"
    exit 0
fi

if [ $send = 1 ]; then
    [ -z "$(git -C "$root" status --porcelain)" ] || die "the working tree has changes: a release is built from a commit"
    # Asked first, so a wrong password does not wait for a whole build.
    xcrun notarytool history --keychain-profile "$profile" > /dev/null ||
        die "no usable notarization credentials under the name $profile (see the top of this script)"
fi
if [ $build = 1 ]; then
    (cd "$root/panel" && npm ci --no-audit --no-fund && npm run build)
    scripts/build-app.sh
fi
check_signed
scripts/build-dmg.sh "$app" "$image"
check_image signed
if [ $send = 0 ]; then
    echo "ready to upload, nothing sent: $PWD/$image"
    exit 0
fi

id="$(xcrun notarytool submit "$image" --keychain-profile "$profile" --output-format json | plutil -extract id raw -)"
echo "uploaded: $id"
finish "$id"
