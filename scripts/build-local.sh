#!/usr/bin/env bash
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
"$BIN_DST" install-local
ls -lh "$BIN_DST"
echo "Done! In Winc: Settings -> Plugins -> Add Plugin -> Folder -> $ROOT/plugins/unreal-angelscript"
