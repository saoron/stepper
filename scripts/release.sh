#!/bin/sh
# Build release artifacts: a universal (Apple silicon + Intel) Stepper.app,
# stripped and signed, as a DMG and a zip in dist/.
#
#   scripts/release.sh
#   gh release create vX.Y.Z dist/Stepper-X.Y.Z-macOS.dmg dist/Stepper-X.Y.Z-macOS.zip
#
# Signs ad hoc by default. Set SIGN_ID to a "Developer ID Application"
# identity to sign for distribution (hardened runtime; notarize separately).
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Stepper.app
NAME="Stepper-$VERSION-macOS"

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
ditto -c -k --keepParent "$APP" "dist/$NAME.zip"
rm -rf "$STAGE"

ls -l "dist/$NAME.dmg" "dist/$NAME.zip"
shasum -a 256 "dist/$NAME.dmg" "dist/$NAME.zip"
