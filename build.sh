#!/bin/sh
# Zero-dependency build: rustc only, no Cargo.toml / crates.io needed.
# Local build:
#   sh build.sh
# Cross-compile for a box:
#   TARGET=aarch64-unknown-linux-musl OUT=dist/pigallery2_rust_hinas_aarch64 sh build.sh
set -e
RUSTC=${RUSTC:-rustc}
SRC=src/main.rs
OUT=${OUT:-pigallery2-rust}
TARGET=${TARGET:-}

if [ -n "$TARGET" ]; then
    mkdir -p "$(dirname "$OUT")"
    case "$TARGET" in
        *-linux-musl*)
            "$RUSTC" --edition 2021 -O -C strip=symbols \
                -C linker=rust-lld -C link-self-contained=yes \
                --target "$TARGET" "$SRC" -o "$OUT"
            ;;
        *)
            "$RUSTC" --edition 2021 -O -C strip=symbols \
                --target "$TARGET" "$SRC" -o "$OUT"
            ;;
    esac
else
    "$RUSTC" --edition 2021 -O -C strip=symbols "$SRC" -o "$OUT"
fi

# Required rustup targets for the three boxes:
#   rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf
# Windows:
#   rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc i686-unknown-linux-musl x86_64-unknown-linux-musl
#
# Run unit tests:
#   rustc --edition 2021 --test src/main.rs -o pigallery2-rust_tests && ./pigallery2-rust_tests
