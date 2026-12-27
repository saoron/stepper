#!/bin/sh
# Print the id of a CI run that passed on exactly this commit and whose
# packages can be released as they are; print nothing if there is none.
# The packages must be for this version, and the macOS app notarized.
#
#   scripts/tested-run.sh <commit> <owner/repo>      (needs gh and unzip)
set -eu
SHA=$1
REPO=$2
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$(dirname "$0")/../Cargo.toml" | head -1)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

# Not pull requests: those build a merge with main, not the commit itself.
RUNS=$(gh api "repos/$REPO/actions/workflows/build.yml/runs?head_sha=$SHA&status=success&per_page=50" \
    --jq '.workflow_runs[] | select(.event == "push" or .event == "workflow_dispatch") | .id')
for RUN in $RUNS; do
    DIR=$TMP/$RUN
    if ! gh run download "$RUN" -R "$REPO" -n packages-macos -n packages-windows -D "$DIR" >&2; then
        echo "run $RUN: no packages" >&2
        continue
    fi
    ZIP=$DIR/packages-macos/Stepper-$VERSION-macOS.zip
    if [ ! -f "$ZIP" ] || [ ! -f "${ZIP%.zip}.dmg" ] ||
        [ ! -f "$DIR/packages-windows/Stepper-$VERSION-Windows-x64.zip" ]; then
        echo "run $RUN: packages for $VERSION are missing" >&2
        continue
    fi
    # Where stapler puts Apple's ticket. release.sh staples only after
    # notarization succeeds, and checks the signature with spctl.
    if ! unzip -Z1 "$ZIP" | grep -qx 'Stepper.app/Contents/CodeResources'; then
        echo "run $RUN: the macOS app is not notarized" >&2
        continue
    fi
    echo "run $RUN: tested, notarized packages for $VERSION" >&2
    echo "$RUN"
    exit 0
done
echo "no reusable run for $SHA" >&2
