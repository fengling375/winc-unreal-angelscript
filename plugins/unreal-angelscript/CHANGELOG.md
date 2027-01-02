# Changelog

All notable changes to **winc-unreal-as** / the Winc **Unreal AngelScript** plugin
(`fengling.unreal-angelscript`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.2] - 2027-01-02

### Fixed

- **No external files are written or replaced**: removed the startup installer and the `install-local`
  command; the plugin never creates, overwrites or deletes `~/.local/bin/winc-unreal-as`,
  `~/.winc-unreal-as/bin/...` or Windows equivalents, and `scripts/build-local.sh` only writes
  `plugins/unreal-angelscript/.winc-bin/`.
- **LSP / DAP run only the bundled binary**: `plugin.json` language servers and debuggers invoke
  `${setting:serverPath}` (whose `discover.auto` resolves directly to Winc's verified `.winc-bin/`
  binary instead of `PATH`), so a different program named `winc-unreal-as` on `PATH` cannot run in
  place of the verified download.
- **Debugger honors configured host/port**: `winc-unreal-as dap` accepts `--host` / `--port`
  (default `127.0.0.1:27099`); `launch` / `attach` fall back to those defaults when the run
  configuration omits `hostname` / `port` (or leaves a `${...}` placeholder), and
  `contributes.debuggers[].arguments` no longer passes unexpanded `${setting:...}` text.
- **Explorer page renders**: `winc/render` payloads include `"page": "explorer"` alongside
  `tab` and `nodes`.
- **Parser / protocol hardening**: truncated Unreal macros and unclosed delimiters at EOF no
  longer panic; `FrameDecoder` rejects frames over 64 MiB, `read_string` validates lengths
  against the remaining payload, and record parsers cap record counts / preallocation.
- **Scope-aware rename**: `textDocument/prepareRename` / `textDocument/rename` resolve the
  identifier under the cursor to a local/parameter, a script class member (matched by receiver
  type across the inheritance family), an enum value, or a script global; unrelated classes with
  the same member name are untouched, and Unreal C++ reflection members are never renamed.
- **Debug source paths are validated**: DAP stack frames only expose existing local files under
  the workspace root (UNC / network / device / `..` traversal paths are dropped and only the file
  name is kept); LSP diagnostics reject the same unsafe `local_path` values.
- **Third-party notices in release archives**: added `THIRD_PARTY_NOTICES.txt` at the repo root
  and in the plugin folder; `release.yml` packages it together with `LICENSE` in all four
  platform archives.
- **Connection backoff**: when the Unreal DebugServer closes immediately, the LSP bridge now
  waits with exponential backoff (500 ms up to 5 s) instead of reconnecting in a tight loop.
- **Manifest permissions**: removed the unused `commands` permission and the bare
  `winc-unreal-as` PATH command from `permissions`.

## [0.1.1] - 2027-01-02

### Fixed

- **LSP multi-frame UE DebugDatabase accumulation**: Real UE-AS 5.9 streams thousands of `DebugDatabase` chunks followed by `DebugDatabaseFinished`; accumulate all chunks in memory and flush once instead of overwriting the offline `.ue-db.json` cache per frame (verified on 6,650 frames / 21,205 types).
- **LSP `__Namespace` struct merge**: Merge static `__TypeName` namespace chunks into existing `TypeName` struct/class entries instead of overwriting struct members (`FVector` now preserves all 94 struct + static members).
- **DAP v2 `Variables` binary decoding**: Read `FAngelscriptVariable::ValueSize` as `uint8` (1 byte) instead of `i32` (4 bytes) to match real UE-AS 5.9 `AngelscriptDebugServer.h`, restoring full `Locals` and `this` variable inspection during PIE breakpoint pauses.

### Added

- Offline completion for enum members via both `EDamageElement::` and `EDamageElement.`
  (`kind: 20` EnumMember, detail `EnumName::Member`), plus hover and go-to-definition for
  `EnumName::Value` / `EnumName.Value`.
- Completion, hover and go-to-definition for class members inherited from the base class chain,
  including `default UHealthComponent HealthComp;` and `UPROPERTY(DefaultComponent)` fields.
- Local / parameter / return-value type inference for `Type Var = ...;`, `const T& Name`,
  `T&out Name`, `auto Var = Cast<T>(...)`, `auto Var = FnReturningT(...)` and `TArray<T>` locals.
- Explorer buttons **Reconnect UE** (`reconnect`) and **Clear UE Cache** (`clear_cache`), plus
  bilingual status bar / Explorer cache state (`UE cache: N types from <file>`).
- `TypeDatabase::clear_unreal_database_cache(workspace_root)` to delete the workspace's
  offline UE reflection cache and reset `unreal_types` to built-in seeds.
- UE AngelScript syntax highlighting for `UCLASS` / `USTRUCT` / `UENUM` / `UPROPERTY` /
  `UFUNCTION` / `UMETA`, `BlueprintOverride`, `BlueprintEvent`, `BlueprintCallable`,
  `DefaultComponent`, `Attach`, `EditAnywhere`, `BlueprintReadOnly`, `BlueprintReadWrite` and
  `TArray` / `TMap` / `TSet` / `TSubclassOf` / `FVector` / `FRotator` / `FTransform` /
  `FName` / `FString` / `FText`.
- `CHANGELOG.md` at the repository root and inside the plugin folder.
- Chained receiver completion / hover / go-to-definition through field chains
  (`SpawnedHero.HealthComp.ApplyHit`, `Hit.RawDamage`) and `GetOwner().GetActorLocation`-style
  call results.
- `EnumName::Member` / `EnumName.Member` hover and go-to-definition resolve the enum value.

### Changed

- `UPROPERTY(...)` and `UFUNCTION(...)` declarations are parsed across the macro line and the
  following member declaration (including `UPROPERTY(DefaultComponent)`).
- `default` / `access` member declarations (`default UHealthComponent HealthComp;`) are now
  indexed as properties instead of being skipped as initializers.
- Enum values with explicit values (`Fire = 1`) and multi-line declarations are parsed correctly.

### Fixed

- `EDamageElement.` completion returned no items (enums were only completed after `::`).
- `auto` locals and return-value expressions (`SpawnActor(...)`, `Cast<T>(...)`) resolved to
  no receiver type, so `SpawnedHero.`-style completion was empty.
- English status bar no longer prints a malformed cache suffix.

## [0.1.0] - 2027-01-01

### Added

- **Pure-Rust all-in-one architecture**: a single `winc-unreal-as` binary provides
  `plugin` (Winc code plugin host), `lsp` (std Language Server Protocol server),
  `dap` (Debug Adapter Protocol debugger), `install-local` and `--version`, with zero
  third-party runtime dependencies.
- **Winc v1 code plugin** under `plugins/unreal-angelscript/` (`plugin.json`, `syntax/`,
  `snippets/`, `icons/`, `locales/en-US.json`, `locales/zh-CN.json`, READMEs).
- **MITNC-1.1 (MIT + No Capture)** license (`LicenseRef-MITNC-1.1`), applied to the repository
  and the plugin folder.
- **Windows + macOS Release builds** for four targets: `macos-arm64`, `macos-x64`,
  `windows-x64`, `windows-arm64`, built by `.github/workflows/release.yml` and published as
  `unreal-angelscript-<target>.zip` with `main.binaries` URLs/sha256/size.
- **Live Unreal Editor TCP 27099 bridge**: requests the `DebugDatabase` reflection payload,
  merges C++-reflected classes/properties/methods, and receives live `Diagnostics`.
- **Offline UE reflection cache** (`<cache_dir>/<fnv1a16>.ue-db.json`, default
  `~/.winc-unreal-as/cache/`): atomically persisted when UE is connected and restored on
  later offline launches, isolated per workspace root.
- **Offline workspace indexing & LSP features**: completion, hover, go-to-definition,
  find-references, rename, document/workspace symbols, signature help and syntax diagnostics
  for `.as` files.
- **Offline type inference & completion** for enum members (`Enum::` / `Enum.`), class
  members and inherited members, method parameters (`const T&`, `T out`), explicit local
  variables, `auto` variables initialized from `Cast<T>` or function return values.
- **Native Unreal AS Explorer panel**: symbol search, click-to-jump, status bar indicator,
  and **Reconnect UE** / **Clear UE Cache** / **Refresh** buttons with bilingual
  (English / Simplified Chinese) cache status text.
- **DAP debugger**: breakpoints, pause/continue/step, call stack, `this`/locals inspection and
  expression evaluation over the same port 27099.
- **Unreal AngelScript snippets** and `.as` file icon.
- **PATH self-install**: on startup the plugin host links the binary into `~/.local/bin`
  (macOS/Linux) or `%USERPROFILE%\.local\bin` (Windows), keeping `~/.winc-unreal-as/bin` and
  `%LOCALAPPDATA%\winc-unreal-as\bin` copies.

### Fixed

- Syntax highlighting for UE-specific keywords, macros and core UE types.
- Deterministic unit/integration test suite (mock Unreal 27099 TCP server, offline cache
  round-trip, plugin host Explorer end-to-end).

[Unreleased]: https://github.com/fengling375/winc-unreal-angelscript/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/fengling375/winc-unreal-angelscript/releases/tag/v0.1.0
