#!/bin/sh
# Size-optimized release build (build-std + immediate-abort panic).
# Needs: rust-src component, MinGW-w64 linker on PATH.
set -e
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"
export RUSTC_BOOTSTRAP=1
RUSTFLAGS="-C link-arg=-static -Zlocation-detail=none -Zfmt-debug=none -Zunstable-options -Cpanic=immediate-abort" \
cargo build --release --target x86_64-pc-windows-gnu \
  -Z build-std=std,panic_abort -Z build-std-features=optimize_for_size
cp target/x86_64-pc-windows-gnu/release/nvup.exe ./nvup.exe
ls -la nvup.exe
