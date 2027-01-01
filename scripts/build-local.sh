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

# Keep the user's login PATH (~/.local/bin) and the legacy plugin bin directory
# pointing at the plugin binary, so Winc's `winc-unreal-as` LSP/DAP resolve without PATH warnings.
for link in "$HOME/.local/bin/winc-unreal-as" "$HOME/.winc-unreal-as/bin/winc-unreal-as"; do
  mkdir -p "$(dirname "$link")"
  ln -sf "$BIN_DST" "$link"
done

"$BIN_DST" install-local
ls -lh "$BIN_DST"
ls -l "$HOME/.local/bin/winc-unreal-as" "$HOME/.winc-unreal-as/bin/winc-unreal-as"
echo "Done! In Winc: Settings -> Plugins -> Add Plugin -> Folder -> $ROOT/plugins/unreal-angelscript"
