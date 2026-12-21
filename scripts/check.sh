#!/usr/bin/env bash
# Quality gates: run before declaring any milestone done.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check

if [[ "$(uname -s)" == Linux ]] && ! pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
  # D10: a Linux host without webkit2gtk (home-server) can't build the desktop shell.
  # Everything but the Tauri crates runs on the host; those are linted for the Android target.
  ndk="${NDK_HOME:-$HOME/android-sdk/ndk/30.0.16248370}"
  tc="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
  export CC_x86_64_linux_android="$tc/x86_64-linux-android24-clang"
  export AR_x86_64_linux_android="$tc/llvm-ar"
  cargo clippy --workspace --exclude pulse-app --exclude tauri-plugin-secrets --exclude tauri-plugin-scanner --all-targets -- -D warnings
  cargo clippy -p pulse-app -p tauri-plugin-secrets -p tauri-plugin-scanner --target x86_64-linux-android -- -D warnings
  cargo test --workspace --exclude pulse-app --exclude tauri-plugin-secrets --exclude tauri-plugin-scanner
else
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
fi
cargo run -q -p licences -- --check
