#!/bin/sh
set -eu

cd "$(dirname "$0")/.."

case "${1:-}" in
    '' | --build-only) ;;
    *)
        echo "Usage: sh web/serve.sh [--build-only]" >&2
        exit 2
        ;;
esac

wasm_target=wasm32-unknown-unknown
target_dir=${CARGO_TARGET_DIR:-target}
playground_dir="$target_dir/playground"

rustup target add "$wasm_target"
rinzu_cargo=$(rustup which cargo)
rinzu_rustc=$(rustup which rustc)
RUSTC="$rinzu_rustc" "$rinzu_cargo" build --locked -p rinzu-compiler-wasm \
    --target "$wasm_target" --profile wasm-release --target-dir "$target_dir"

npm ci --prefix web --no-audit --no-fund --include=dev
node web/build.mjs "$playground_dir"
cp "$target_dir/$wasm_target/wasm-release/rinzu_compiler_wasm.wasm" "$playground_dir/"

if [ "${1:-}" = --build-only ]; then
    exit 0
fi
exec python3 -u -m http.server 8080 --bind 127.0.0.1 --directory "$playground_dir"
