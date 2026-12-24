#!/bin/sh
# Pack an app into a disk image that opens as a "drag to Applications" window.
#   scripts/dmg.sh dist/Stepper.app out.dmg
# The window's look is in packaging/dmg (see packaging/make_dmg_layout.py). It
# only holds for this volume name, so the version is not part of it.
set -eu
HERE=$(cd "$(dirname "$0")/.." && pwd)
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
ditto "$1" "$STAGE/Stepper.app"
ln -s /Applications "$STAGE/Applications"
cp "$HERE/packaging/dmg/background.tiff" "$STAGE/.background.tiff"
cp "$HERE/packaging/dmg/DS_Store" "$STAGE/.DS_Store"
rm -f "$2"
hdiutil create -quiet -volname Stepper -fs HFS+ -srcfolder "$STAGE" -format UDZO "$2"
