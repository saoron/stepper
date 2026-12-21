#!/bin/sh
# Build release artifacts in dist/:
#   Stepper-X.Y.Z-macOS.dmg / .zip   universal (Apple silicon + Intel) app
#   Stepper-X.Y.Z-Windows-x64.zip    Stepper.exe, cross-compiled with MinGW-w64
#                                    (brew install mingw-w64; skipped without it)
#
#   scripts/release.sh
#   gh release create vX.Y.Z dist/Stepper-X.Y.Z-*
#
# macOS signing, from the environment:
#   SIGN_ID                 a "Developer ID Application: ..." identity in the
#                           keychain; signs with the hardened runtime. Without
#                           it the app is signed ad hoc.
#   Notarization (with SIGN_ID), one of:
#     NOTARY_PROFILE        a profile saved by `xcrun notarytool store-credentials`
#     APPLE_ID + APPLE_APP_PASSWORD [+ APPLE_TEAM_ID]
#                           an Apple ID and an app-specific password; the team
#                           defaults to the one in SIGN_ID
#     APPLE_API_KEY_PATH + APPLE_API_KEY_ID + APPLE_API_ISSUER
#                           an App Store Connect API key
#   REQUIRE_NOTARIZATION=1  fail instead of shipping an un-notarized app
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Stepper.app
NAME="Stepper-$VERSION-macOS"

notarize() {
    if [ -n "${NOTARY_PROFILE:-}" ]; then
        set -- "$1" --keychain-profile "$NOTARY_PROFILE"
    elif [ -n "${APPLE_API_KEY_PATH:-}" ]; then
        set -- "$1" --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER"
    elif [ -n "${APPLE_ID:-}" ]; then
        TEAM=${APPLE_TEAM_ID:-$(echo "$SIGN_ID" | sed -n 's/.*(\([A-Z0-9]*\))$/\1/p')}
        set -- "$1" --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$TEAM"
    else
        return 1
    fi
    echo "Notarizing $1 (this takes a few minutes)"
    RESULT=$(xcrun notarytool submit "$@" --wait --output-format json)
    echo "$RESULT"
    if ! echo "$RESULT" | grep -q '"status" *: *"Accepted"'; then
        ID=$(echo "$RESULT" | sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p')
        shift
        [ -n "$ID" ] && xcrun notarytool log "$ID" "$@" || true
        echo "error: notarization failed" >&2
        exit 1
    fi
}

scripts/bundle.sh --universal

# Drop the profiling line tables kept by the release profile.
strip -S -x "$APP/Contents/MacOS/stepper"
if [ -n "${SIGN_ID:-}" ]; then
    codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$APP"
else
    codesign --force --sign - "$APP"
fi
codesign --verify --strict "$APP"

STAGE=$(mktemp -d)
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
rm -f "dist/$NAME.dmg" "dist/$NAME.zip"
hdiutil create -quiet -volname "Stepper $VERSION" -srcfolder "$STAGE" -ov -format UDZO "dist/$NAME.dmg"
rm -rf "$STAGE"

# Notarize the disk image; Apple's ticket then covers the app inside it too,
# so both get it stapled (they open offline without a Gatekeeper prompt).
NOTARIZED=
if [ -n "${SIGN_ID:-}" ]; then
    codesign --force --timestamp --sign "$SIGN_ID" "dist/$NAME.dmg"
    if notarize "dist/$NAME.dmg"; then
        xcrun stapler staple "dist/$NAME.dmg"
        xcrun stapler staple "$APP"
        spctl --assess --type exec --verbose "$APP"
        spctl --assess --type open --context context:primary-signature --verbose "dist/$NAME.dmg"
        NOTARIZED=1
    fi
fi
if [ -z "$NOTARIZED" ]; then
    if [ -n "${REQUIRE_NOTARIZATION:-}" ]; then
        echo "error: REQUIRE_NOTARIZATION is set but no signing identity or notarization credentials were given" >&2
        exit 1
    fi
    echo "note: the macOS app is not notarized (see the comments at the top of this script)"
fi
ditto -c -k --keepParent "$APP" "dist/$NAME.zip"

OUT="dist/$NAME.dmg dist/$NAME.zip"

# Windows: one self-contained .exe (it needs only DLLs that ship with
# Windows 10 and 11), with the icon and version info built in. CI builds it
# natively on Windows instead (.github/workflows/build.yml).
if [ -z "${SKIP_WINDOWS:-}" ] && command -v x86_64-w64-mingw32-gcc >/dev/null; then
    WIN=x86_64-pc-windows-gnu
    WNAME="Stepper-$VERSION-Windows-x64"
    rustup target add "$WIN" >/dev/null
    cargo build --release -p stepper --target "$WIN"
    WSTAGE=$(mktemp -d)
    x86_64-w64-mingw32-strip -o "$WSTAGE/Stepper.exe" "target/$WIN/release/stepper.exe"
    rm -f "dist/$WNAME.zip"
    (cd "$WSTAGE" && zip -q -X "$OLDPWD/dist/$WNAME.zip" Stepper.exe)
    rm -rf "$WSTAGE"
    OUT="$OUT dist/$WNAME.zip"
elif [ -z "${SKIP_WINDOWS:-}" ]; then
    echo "note: MinGW-w64 not found, skipping the Windows build (brew install mingw-w64)"
fi

ls -l $OUT
shasum -a 256 $OUT
