#!/bin/sh
# Build the WebAssembly module behind daisy.express/stepper/online:
#   scripts/web.sh [out.wasm]
# Needs `rustup target add wasm32-wasip1`.
set -e
cd "$(dirname "$0")/.."
out=${1:-dist/stepper.wasm}
export CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS="-C target-feature=+simd128 -C link-arg=-zstack-size=8388608"
CARGO_PROFILE_RELEASE_STRIP=true CARGO_PROFILE_RELEASE_DEBUG=false \
  cargo build --release -p stepper-web --target wasm32-wasip1
mkdir -p "$(dirname "$out")"
cp target/wasm32-wasip1/release/stepper_web.wasm "$out"
ls -l "$out"
