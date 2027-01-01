# Unreal AngelScript for Winc

Pure-Rust, zero-dependency all-in-one Winc `code` plugin for **Unreal Engine AngelScript** (`Hazelight/UnrealEngine-Angelscript`).

## Features

- **Native `.syntax` Highlighting**: Full Unreal AngelScript syntax (`UCLASS`, `USTRUCT`, `UENUM`, `UFUNCTION`, `UPROPERTY`, `UMETA`, `event`, `mixin`, `default`, `access`, `f"..."`, `n"..."`).
- **Built-in Pure-Rust LSP (`winc-unreal-as lsp`)**:
  - Offline workspace `.as` indexing (completion, hover, go-to-definition, references, rename, document/workspace symbols, signature help, syntax diagnostics).
  - Live TCP `127.0.0.1:27099` bridge to running Unreal Editor (merges C++ reflection `DebugDatabase` & live compile `Diagnostics`).
- **Built-in Pure-Rust DAP Debugger (`winc-unreal-as dap`)**: Breakpoints, pause/continue/step, call stack, locals/`this` inspection, and expression evaluation over port `27099`.
- **Native Winc Code Plugin Host (`winc-unreal-as plugin`)**:
  - Automatically links itself to `~/.winc-unreal-as/bin/winc-unreal-as` on startup so LSP & DAP work out of the box without Node.js or external downloads.
  - Status bar indicator for Unreal Editor connection state & indexed symbol counts.
  - Native **Unreal AS Explorer** panel with live search and click-to-jump navigation.
- **Unreal AS Snippets & `.as` File Icon** with English and Simplified Chinese locales.

## Local Build & Install in Winc

```bash
bash scripts/build-local.sh
```

Then in Winc: **Settings → Plugins → Add Plugin → Folder** → select `plugins/unreal-angelscript`.
