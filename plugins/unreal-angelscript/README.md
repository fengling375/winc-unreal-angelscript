# Unreal AngelScript for Winc

English · [简体中文](README.zh-CN.md)

Pure-Rust, zero-dependency all-in-one Winc `code` plugin for **Unreal Engine AngelScript**
(`Hazelight/UnrealEngine-Angelscript`).

Supported platforms: **Windows (x64 / arm64)** and **macOS (x64 / arm64)**.

## Features

- **Native `.syntax` Highlighting**: Full Unreal AngelScript syntax (`UCLASS`, `USTRUCT`, `UENUM`, `UFUNCTION`, `UPROPERTY`, `UMETA`, `event`, `mixin`, `default`, `access`, `f"..."`, `n"..."`).
- **Built-in Pure-Rust LSP (`winc-unreal-as lsp`)**:
  - Offline workspace `.as` indexing (completion, hover, go-to-definition, references, rename, document/workspace symbols, signature help, syntax diagnostics).
  - Live TCP `127.0.0.1:27099` bridge to running Unreal Editor (merges C++ reflection `DebugDatabase` & live compile `Diagnostics`).
- **Built-in Pure-Rust DAP Debugger (`winc-unreal-as dap`)**: Breakpoints, pause/continue/step, call stack, locals/`this` inspection, and expression evaluation over port `27099`.
- **Native Winc Code Plugin Host (`winc-unreal-as plugin`)**:
  - Installs itself on startup into the user's login `PATH` (`~/.local/bin/winc-unreal-as` on macOS, `%USERPROFILE%\.local\bin\winc-unreal-as.exe` on Windows) so LSP & DAP work out of the box without Node.js or external downloads.
  - Status bar indicator for Unreal Editor connection state & indexed symbol counts.
  - Native **Unreal AS Explorer** panel with live search and click-to-jump navigation.
- **Unreal AS Snippets & `.as` File Icon** with English and Simplified Chinese locales.

## Requirements

- Winc `>=0.4.0`.
- `winc-unreal-as` must be resolvable through `PATH`. On first launch the plugin host automatically
  tries to install itself into `~/.local/bin` (macOS) or `%USERPROFILE%\.local\bin` (Windows). If
  Winc reports that `winc-unreal-as` is not on `PATH` on Windows, add `%USERPROFILE%\.local\bin` to
  your user `PATH` and restart Winc.

## Data & Privacy

- **Files read**: only `.as` files inside the workspace folder open in Winc, read for indexing,
  diagnostics, hover, symbols and search.
- **Files written**: the local offline UE reflection cache under `~/.winc-unreal-as/cache/` (or
  `$WINC_UE_AS_CACHE_DIR` when set), the installed binary in `~/.local/bin/winc-unreal-as` and
  `~/.winc-unreal-as/bin/winc-unreal-as`, and on Windows `%USERPROFILE%\.local\bin\winc-unreal-as.exe`
  and `%LOCALAPPDATA%\winc-unreal-as\bin\winc-unreal-as.exe`.
- **Network**: only connects to the user-configured `unrealHost:unrealPort` (default
  `127.0.0.1:27099`), the Unreal Editor AngelScript server on the same machine unless the setting
  points elsewhere. It never uploads data to any third-party server and makes no other network
  requests.
- **Accounts, telemetry, analytics**: none.

## Local Build & Install in Winc

```bash
bash scripts/build-local.sh
```

Then in Winc: **Settings → Plugins → Add Plugin → Folder** → select `plugins/unreal-angelscript`.

## License

[MITNC-1.1 (MIT + No Capture)](LICENSE) (`LicenseRef-MITNC-1.1`) © 2027 fengling375
