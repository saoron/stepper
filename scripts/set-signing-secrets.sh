#!/bin/sh
# Store the macOS signing and notarization secrets in the GitHub repository,
# for .github/workflows/build.yml. Run it yourself in a terminal: it asks for
# the passwords, which go straight to GitHub (`gh secret set`) and are not
# saved anywhere else.
#
#   scripts/set-signing-secrets.sh path/to/DeveloperID.p12
#
# The .p12: in Keychain Access, under login > My Certificates, select
# "Developer ID Application: ...", choose File > Export Items, save as .p12
# and set a password.
# The app-specific password: https://account.apple.com > Sign-In and
# Security > App-Specific Passwords. Use an Apple ID in the certificate's team.
set -eu
P12=${1:?usage: $0 path/to/DeveloperID.p12}
REPO=$(cd "$(dirname "$0")/.." && gh repo view --json nameWithOwner --jq .nameWithOwner)
CHECK=$(mktemp -d)
cleanup() {
    stty echo 2>/dev/null || true
    security delete-keychain "$CHECK/check.keychain" 2>/dev/null || true
    rm -rf "$CHECK"
}
trap cleanup EXIT INT TERM

ask() { # ask VAR "prompt" [silent]
    printf '%s' "$2"
    if [ -n "${3:-}" ]; then stty -echo; fi
    IFS= read -r value
    if [ -n "${3:-}" ]; then stty echo; echo; fi
    eval "$1=\$value"
}

ask P12_PASSWORD "Password of $(basename "$P12"): " silent
ask APPLE_ID "Apple ID for notarization (email): "
ask APP_PASSWORD "App-specific password for $APPLE_ID: " silent

echo "Checking the certificate..."
security create-keychain -p check "$CHECK/check.keychain" >/dev/null
security import "$P12" -k "$CHECK/check.keychain" -P "$P12_PASSWORD" >/dev/null
ID=$(security find-identity -p codesigning "$CHECK/check.keychain" | sed -n 's/.*"\(Developer ID Application: .*\)"$/\1/p' | head -1)
if [ -z "$ID" ]; then
    echo "error: no Developer ID Application certificate with a private key in $P12" >&2
    exit 1
fi
echo "Found: $ID"

base64 -i "$P12" | gh secret set MACOS_CERTIFICATE_P12 -R "$REPO"
printf '%s' "$P12_PASSWORD" | gh secret set MACOS_CERTIFICATE_PASSWORD -R "$REPO"
printf '%s' "$APPLE_ID" | gh secret set APPLE_ID -R "$REPO"
printf '%s' "$APP_PASSWORD" | gh secret set APPLE_APP_PASSWORD -R "$REPO"
echo "Saved 4 secrets in $REPO. You can delete $P12 now."
