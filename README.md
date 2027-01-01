# Winc Unreal AngelScript

All-in-one [Winc](https://winc.si) code plugin for **Unreal Engine AngelScript**
([Hazelight/UnrealEngine-Angelscript](https://github.com/Hazelight/UnrealEngine-Angelscript)),
written in pure Rust with no external runtime dependencies.

- **Windows (x64 / arm64)** and **macOS (x64 / arm64)** are supported.
- Plugin directory: [`plugins/unreal-angelscript`](plugins/unreal-angelscript) (the folder Winc Registry installs).
- Documentation: [English](plugins/unreal-angelscript/README.md) · [简体中文](plugins/unreal-angelscript/README.zh-CN.md).
- License: [MITNC-1.1 (MIT + No Capture)](LICENSE) (`LicenseRef-MITNC-1.1`), © 2027 fengling375.

## Repository layout

```text
plugins/unreal-angelscript/   Winc plugin folder (plugin.json, syntax, snippets, icons, locales, READMEs)
src/                          Plugin host, LSP server, DAP debugger, parser and type database (`winc-unreal-as`)
tests/                        Integration tests (mock Unreal TCP 27099 server)
scripts/build-local.sh        Build a release binary and link it into ~/.local/bin for local Winc use
scripts/update-binaries.py    Backfill main.binaries in plugin.json from a GitHub Release
.github/workflows/ci.yml      cargo fmt / clippy / test on push and pull request
.github/workflows/release.yml Builds unreal-angelscript-<target>.zip for 4 targets and publishes a GitHub Release
```

## Features

- Native `.syntax` highlighting for Unreal AngelScript.
- Built-in pure-Rust LSP (`winc-unreal-as lsp`): offline workspace `.as` indexing and a live TCP bridge
  to the Unreal Editor on the configured `unrealHost:unrealPort` (default `127.0.0.1:27099`).
- Built-in pure-Rust DAP debugger (`winc-unreal-as dap`) over the same Unreal Editor TCP port.
- Native Winc code plugin host (`winc-unreal-as plugin`): status bar indicator and an **Unreal AS Explorer**
  panel with search and click-to-jump.
- Snippets, `.as` file icon, English and Simplified Chinese locales.

## PATH requirement

`winc-unreal-as` must be resolvable through `PATH` for Winc's `languageServers` and `debuggers`
entries to start. On first launch the plugin host automatically installs itself into the user's
login `PATH` directory, and `scripts/build-local.sh` creates the same links:

- macOS: `~/.local/bin/winc-unreal-as` (and keeps `~/.winc-unreal-as/bin/winc-unreal-as`)
- Windows: `%USERPROFILE%\.local\bin\winc-unreal-as.exe` (and keeps `%LOCALAPPDATA%\winc-unreal-as\bin\winc-unreal-as.exe`)

If Winc still reports that `winc-unreal-as` is missing on Windows, add `%USERPROFILE%\.local\bin`
to your user `PATH` and restart Winc.

## Data & Privacy

Data access (data read and written by `winc-unreal-as`):

- **Reads**: `.as` files under the workspace folder open in Winc (for indexing, diagnostics and symbols).
- **Writes**: the local offline UE reflection cache under `~/.winc-unreal-as/cache/`
  (or `$WINC_UE_AS_CACHE_DIR` when set); installs its own binary into `~/.local/bin/winc-unreal-as`
  and `~/.winc-unreal-as/bin/winc-unreal-as` on macOS, and `%USERPROFILE%\.local\bin\winc-unreal-as.exe`
  and `%LOCALAPPDATA%\winc-unreal-as\bin\winc-unreal-as.exe` on Windows.
- **Network**: only connects to the user-configured `unrealHost:unrealPort` (default `127.0.0.1:27099`),
  which is the Unreal Editor on the same machine unless the user changes the setting. It never uploads
  data to any third-party server and makes no other network requests.
- **Telemetry / accounts**: none. No usage data, credentials or analytics are collected or sent.

## Local build

```bash
bash scripts/build-local.sh
```

Then in Winc: **Settings → Plugins → Add Plugin → Folder** → select `plugins/unreal-angelscript`.

## Release and registry publishing

Pushing a `v*` tag (or running the **Release** workflow manually) builds four archives on GitHub
Actions: `unreal-angelscript-macos-arm64.zip`, `unreal-angelscript-macos-x64.zip`,
`unreal-angelscript-windows-x64.zip`, `unreal-angelscript-windows-arm64.zip`, plus
`binaries-manifest.json`. After the release is published, backfill `main.binaries` in
`plugins/unreal-angelscript/plugin.json`:

```bash
python3 scripts/update-binaries.py --repo fengling375/winc-unreal-angelscript --tag v0.1.0
```

## Development

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI runs the same checks on every push to `main` and every pull request.
