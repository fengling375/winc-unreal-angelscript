# Winc Unreal AngelScript

All-in-one [Winc](https://winc.si) code plugin for **Unreal Engine AngelScript**
([Hazelight/UnrealEngine-Angelscript](https://github.com/Hazelight/UnrealEngine-Angelscript)),
written in pure Rust with no external runtime dependencies.

- **Windows (x64 / arm64)** and **macOS (x64 / arm64)** are supported.
- Plugin directory: [`plugins/unreal-angelscript`](plugins/unreal-angelscript) (the folder Winc Registry installs).
- Documentation: [English](plugins/unreal-angelscript/README.md) · [简体中文](plugins/unreal-angelscript/README.zh-CN.md).
- License: [MITNC-1.1 (MIT + No Capture)](LICENSE) (`LicenseRef-MITNC-1.1`), © 2027 fengling375.
- Third-party notices: [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

## Repository layout

```text
plugins/unreal-angelscript/   Winc plugin folder (plugin.json, syntax, snippets, icons, locales, READMEs, THIRD_PARTY_NOTICES.txt)
src/                          Plugin host, LSP server, DAP debugger, parser and type database (`winc-unreal-as`)
tests/                        Integration tests (mock Unreal TCP 27099 server)
scripts/build-local.sh        Build a release binary into plugins/unreal-angelscript/.winc-bin/ for local Winc use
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

## Installation

No manual setup and no `PATH` changes are needed:

- **From the Winc Registry**: Winc downloads the release archive declared in `main.binaries`, verifies
  its size and SHA-256, unpacks it into the plugin's own `.winc-bin/` folder and runs
  `.winc-bin/winc-unreal-as` (`.exe` on Windows) directly from there for the plugin host, the language
  server and the debugger. Nothing is installed into `~/.local/bin`, `~/.winc-unreal-as/bin`,
  `%USERPROFILE%\.local\bin` or `%LOCALAPPDATA%`; files in those folders that the plugin did not create
  are never touched.
- **From a local checkout (development / portable Winc)**: run `bash scripts/build-local.sh`. It
  builds the release binary and copies it to `plugins/unreal-angelscript/.winc-bin/winc-unreal-as`
  only. Then in Winc open **Settings → Plugins → Add Plugin → Folder** and select
  `plugins/unreal-angelscript` (or use `plugins.dev`), and point the plugin's `serverPath` setting
  to that `.winc-bin/winc-unreal-as` (`.exe` on Windows) file. By default `serverPath` resolves
  directly to Winc's verified registry install path under `.winc-bin/` without consulting `PATH`.

## Debugging

- Configurations of type `angelscript` connect to the Unreal Editor debug server on
  `unrealHost:unrealPort` (default `127.0.0.1:27099`), which Winc passes to `winc-unreal-as dap` as
  `--host` / `--port`.
- A `.winc/run.json` run configuration can also set `hostname` and `port` in its launch/attach
  arguments to connect to an Unreal AngelScript debug server on **another host**; those values take
  precedence over the settings.
- Stack frame source paths reported by the debug server are only passed to Winc when they are local
  regular files inside the workspace; network (UNC / `//host/share`), device and `..` traversal paths
  are rejected, and such frames omit `source.path` (the frame name is still shown).

## Data & Privacy

Data access (data read and written by `winc-unreal-as`):

- **Reads**: `.as` files under the workspace folder open in Winc (for indexing, diagnostics and symbols).
- **Writes**: only the local offline UE reflection cache under `~/.winc-unreal-as/cache/`
  (or `$WINC_UE_AS_CACHE_DIR` when set). The plugin never modifies `PATH`, `~/.local/bin` or any other
  user file; Winc itself places the verified binary in the plugin's `.winc-bin/` folder.
- **Network**: only connects to the user-configured `unrealHost:unrealPort` (default `127.0.0.1:27099`),
  which is the Unreal Editor on the same machine unless the user changes the setting (or a
  `.winc/run.json` run configuration names another host). It never uploads data to any third-party
  server and makes no other network requests.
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
`binaries-manifest.json`. Each archive contains the executable, `LICENSE` and
`THIRD_PARTY_NOTICES.txt`. After the release is published, backfill `main.binaries` in
`plugins/unreal-angelscript/plugin.json`:

```bash
python3 scripts/update-binaries.py --repo fengling375/winc-unreal-angelscript --tag v0.1.2
```

## Development

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI runs the same checks on every push to `main` and every pull request.
