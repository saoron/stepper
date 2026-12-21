#!/bin/sh
# Build Stepper.app into dist/. Usage: scripts/bundle.sh [--universal]
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Stepper.app

if [ "${1:-}" = "--universal" ]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
    cargo build --release -p stepper --target aarch64-apple-darwin
    cargo build --release -p stepper --target x86_64-apple-darwin
    BIN=target/stepper-universal
    lipo -create -output "$BIN" \
        target/aarch64-apple-darwin/release/stepper \
        target/x86_64-apple-darwin/release/stepper
else
    cargo build --release -p stepper
    BIN=target/release/stepper
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/stepper"
sed "s/__VERSION__/$VERSION/g" packaging/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# Icon: packaging/icon.png (1024x1024) -> Stepper.icns
if [ -f packaging/icon.png ]; then
    ICONSET=$(mktemp -d)/Stepper.iconset
    mkdir -p "$ICONSET"
    for s in 16 32 128 256 512; do
        sips -z $s $s packaging/icon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
        d=$((s * 2))
        sips -z $d $d packaging/icon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
    done
    iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Stepper.icns"
fi

# Ad-hoc signature so Gatekeeper and LaunchServices accept the local build.
codesign --force --sign - "$APP" >/dev/null 2>&1 || true
# Register document types with LaunchServices.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" >/dev/null 2>&1 || true

echo "Built $APP ($VERSION)"
