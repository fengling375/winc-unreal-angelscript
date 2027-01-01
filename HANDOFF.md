# HANDOFF.md · winc-unreal-angelscript

> 同步规则：默认 `git pull --rebase`，推送回局域网裸仓 `origin`（`/Volumes/共享文件夹/GitRemotes/winc-unreal-angelscript.git`）。全程禁止代理/VPN；未获用户确认不推 GitHub。

## 当前状态（2027-01-01）
- 已完成纯 Rust 三合一插件首版（`winc-unreal-as`：`plugin` / `lsp` / `dap` / `install-local`）与标准 Winc v1 插件目录 `plugins/unreal-angelscript/`。
- 含完整单元测试与 Mock Unreal 27099 TCP Server 端到端 LSP/DAP/Code Host 集成测试。

## 后续迭代方向（按需推进）
1. **深度类型推导与语义分析增强**：增强表达式链式调用（如 `GetOwner().GetActorLocation().Size()`）、模板参数实例化（`TArray<FVector>`）、`auto` 局部变量推导与增量文本同步（`TextDocumentSyncKind::Incremental`）。
2. **Unreal 资产库与 CodeLens**：接入 `MessageType::AssetDatabase`、`GoToDefinition`（跳 C++ / 蓝图）与 `CreateBlueprint` 命令。
3. **跨平台发布打包**：后续如需向 `DEEIX-AI/winc-registry` 提交社区 `code` 插件，增加 GitHub Actions 产出 `macos-{arm64,x64}` / `windows-{x64,arm64}` / `linux-{x64,arm64}` ZIP 并在 `plugin.json` 的 `main.binaries` 写入 `url`/`sha256`/`size`。
