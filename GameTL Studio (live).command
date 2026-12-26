#!/bin/bash
# Run GameTL Studio (the GPUI window) from source on an Apple Silicon Mac.
# Its library: GAMETL_HOME, else the folder chosen in the app, else ~/.local/share/GameTL.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
if ! command -v cargo >/dev/null; then echo "Rust is needed: https://rustup.rs"; exit 1; fi
echo "Checking the engine and window (only rebuilt after their code changed)..."
cargo build --release --manifest-path engine/Cargo.toml
cargo build --locked --release --manifest-path gpui_ui/Cargo.toml
exec target/release/gametl-studio
