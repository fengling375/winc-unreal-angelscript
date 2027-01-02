# Unreal AngelScript for Winc

English · [简体中文](README.zh-CN.md)

Pure-Rust, zero-dependency all-in-one Winc `code` plugin for **Unreal Engine AngelScript**
(`Hazelight/UnrealEngine-Angelscript`).

Supported platforms: **Windows (x64 / arm64)** and **macOS (x64 / arm64)**.

## Features

- **Native `.syntax` Highlighting**: Full Unreal AngelScript syntax (`UCLASS`, `USTRUCT`, `UENUM`, `UFUNCTION`, `UPROPERTY`, `UMETA`, `event`, `mixin`, `default`, `access`, `f"..."`, `n"..."`).
- **Built-in Pure-Rust LSP (`winc-unreal-as lsp`)**:
  - Offline workspace `.as` indexing (completion, hover, go-to-definition, references, scope-aware rename, document/workspace symbols, signature help, syntax diagnostics).
  - Live TCP `127.0.0.1:27099` bridge to running Unreal Editor (merges C++ reflection `DebugDatabase` & live compile `Diagnostics`).
- **Built-in Pure-Rust DAP Debugger (`winc-unreal-as dap`)**: Breakpoints, pause/continue/step, call stack, locals/`this` inspection, and expression evaluation over port `27099`.
- **Native Winc Code Plugin Host (`winc-unreal-as plugin`)**:
  - Status bar indicator for Unreal Editor connection state & indexed symbol counts.
  - Native **Unreal AS Explorer** panel with live search and click-to-jump navigation.
- **Unreal AS Snippets & `.as` File Icon** with English and Simplified Chinese locales.

## Requirements & installation

- Winc `>=0.4.0`.
- **No `PATH` setup, no Node.js and no external downloads.** Winc downloads the release archive listed in
  `main.binaries`, checks its size and SHA-256, unpacks it into this plugin folder's `.winc-bin/`
  directory and runs `.winc-bin/winc-unreal-as` (`.winc-bin/winc-unreal-as.exe` on Windows) directly
  from there for the plugin host, the language server and the debugger. The plugin never writes to,
  replaces or deletes files in `~/.local/bin`, `~/.winc-unreal-as/bin`, `%USERPROFILE%\.local\bin`,
  `%LOCALAPPDATA%` or changes your `PATH`; files it did not create are left alone.
- **Local development / portable Winc**: run `bash scripts/build-local.sh` from the repository root.
  It produces `plugins/unreal-angelscript/.winc-bin/winc-unreal-as` and touches nothing outside the
  repository. Then load the folder in Winc (**Settings → Plugins → Add Plugin → Folder** →
  `plugins/unreal-angelscript`) or through `plugins.dev`, and set `serverPath` in the plugin
  settings to that `.winc-bin/winc-unreal-as` (`.exe` on Windows) file. When left empty, `serverPath`
  auto-resolves to Winc's verified registry `.winc-bin/` path and never looks up `PATH`.

## Debugging

- Debug configurations of type `angelscript` connect to the Unreal Editor AngelScript debug server at
  `unrealHost:unrealPort` (default `127.0.0.1:27099`); Winc passes these as `--host` and `--port` to
  `winc-unreal-as dap`.
- A `.winc/run.json` run configuration may also specify `hostname` and `port` in its launch/attach
  arguments to connect to an Unreal AngelScript debug server running on **another host**; these
  override the settings for that run.
- Stack frame paths reported by the debug server are only forwarded to Winc if they are local regular
  files inside the workspace. Network paths (Windows UNC `\\server\share`, `\\?\...`, POSIX
  `//server/share`), device paths and `..` traversal are rejected, and the frame is shown without
  `source.path`.

## Data & Privacy

- **Files read**: only `.as` files inside the workspace folder open in Winc, read for indexing,
  diagnostics, hover, symbols and search.
- **Files written**: only the local offline UE reflection cache under `~/.winc-unreal-as/cache/` (or
  `$WINC_UE_AS_CACHE_DIR` when set). No binary is installed into the user's home directory or `PATH`.
- **Network**: only connects to the user-configured `unrealHost:unrealPort` (default
  `127.0.0.1:27099`), the Unreal Editor AngelScript server on the same machine unless the setting (or a
  `.winc/run.json` run configuration's `hostname`/`port`) points elsewhere. It never uploads data to
  any third-party server and makes no other network requests.
- **Debug source paths**: stack frame `source.path` values come from the debug server; only existing
  local files under the workspace root are shown, and network / UNC / device paths and `..` traversal
  are dropped from frames and from Unreal `Diagnostics` local paths.
- **Accounts, telemetry, analytics**: none.

## Local Build & Install in Winc

```bash
bash scripts/build-local.sh
```

Then in Winc: **Settings → Plugins → Add Plugin → Folder** → select `plugins/unreal-angelscript`.

## License

[MITNC-1.1 (MIT + No Capture)](LICENSE) (`LicenseRef-MITNC-1.1`) © 2027 fengling375

Third-party components are listed in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
