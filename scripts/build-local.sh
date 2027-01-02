#!/usr/bin/env bash
# Build the release binary and place it in the plugin's own `.winc-bin/` folder for local use.
# Only files inside this repository are written: nothing in the user's home directory or
# `PATH` (`~/.local/bin`, `~/.winc-unreal-as/bin`, ...) is created, replaced or removed.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "=== Building release binary (winc-unreal-as) ==="
cargo build --release

BIN_SRC="$ROOT/target/release/winc-unreal-as"
BIN_DST="$ROOT/plugins/unreal-angelscript/.winc-bin/winc-unreal-as"
mkdir -p "$(dirname "$BIN_DST")"
cp "$BIN_SRC" "$BIN_DST"
chmod +x "$BIN_DST"
ls -lh "$BIN_DST"

echo "Done! In Winc: Settings -> Plugins -> Add Plugin -> Folder -> $ROOT/plugins/unreal-angelscript"
echo "The plugin runs its bundled .winc-bin/winc-unreal-as directly; your PATH is not modified."
