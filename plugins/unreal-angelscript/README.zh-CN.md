# Winc Unreal AngelScript 插件

[English](README.md) · 简体中文

纯 Rust 编写、零外部运行依赖的 **Unreal Engine AngelScript**（Hazelight Fork）一体化 Winc `code` 插件。

支持平台：**Windows (x64 / arm64)** 与 **macOS (x64 / arm64)**。

## 核心特性

- **原生 `.syntax` 语法高亮**：完整支持 `UCLASS`、`USTRUCT`、`UENUM`、`UFUNCTION`、`UPROPERTY`、`UMETA`、`event`、`mixin`、`default`、`access`、`f"..."`、`n"..."` 等 UE AngelScript 语法。
- **内嵌纯 Rust LSP（`winc-unreal-as lsp`）**：
  - 离线索引工作区全部 `.as` 文件：补全、悬停、跳转定义、查找引用、重命名、文档/工作区符号、签名提示与基础语法诊断。
  - 实时连接运行中的 Unreal Editor `127.0.0.1:27099` 端口：自动合并 C++ 反射类型库（`DebugDatabase`）与引擎实时编译诊断（`Diagnostics`）。
- **内嵌纯 Rust DAP 调试器（`winc-unreal-as dap`）**：通过 `27099` 端口支持断点、暂停/继续/单步、调用栈、局部变量/`this` 查看与表达式求值。
- **原生 Winc Code 插件宿主（`winc-unreal-as plugin`）**：
  - 启动时自动安装到用户登录 `PATH` 目录（macOS 为 `~/.local/bin/winc-unreal-as`，Windows 为 `%USERPROFILE%\.local\bin\winc-unreal-as.exe`），无需安装 Node.js 或任何外部 LSP。
  - 状态栏实时显示 Unreal Editor 连接状态与索引计数，点击即可刷新/重连。
  - 原生 **Unreal AS 符号浏览器** 面板：搜索脚本类与 UE 反射类型，点击直跳源码行。
- **高频 UE AS 代码片段、`.as` 图标与中英双语界面**。

## 运行要求

- Winc `>=0.4.0`。
- `winc-unreal-as` 需能从 `PATH` 找到。插件首次启动会自动尝试写入 `~/.local/bin`（macOS）或 `%USERPROFILE%\.local\bin`（Windows）。若 Windows 上 Winc 仍提示找不到 `winc-unreal-as`，请将 `%USERPROFILE%\.local\bin` 加入用户 `PATH` 并重启 Winc。

## Data & Privacy（数据读写与网络说明）

- **读取的文件**：仅读取 Winc 打开工作区内的 `.as` 文件，用于索引、诊断、悬停、符号和搜索。
- **写入的文件**：读写本地离线 UE 反射缓存 `~/.winc-unreal-as/cache/`（若设置了 `$WINC_UE_AS_CACHE_DIR` 则使用该目录）；安装后的二进制位于 `~/.local/bin/winc-unreal-as` 与 `~/.winc-unreal-as/bin/winc-unreal-as`，Windows 上另写入 `%USERPROFILE%\.local\bin\winc-unreal-as.exe` 与 `%LOCALAPPDATA%\winc-unreal-as\bin\winc-unreal-as.exe`。
- **网络连接**：仅连接用户配置的 `unrealHost:unrealPort`（默认 `127.0.0.1:27099`），即本机运行的 Unreal Editor AngelScript 服务（除非用户修改设置指向其他主机）。绝不向任何第三方服务器上传数据，也不发起其他网络请求。
- **账号、遥测、统计**：无。

## 本地构建与在 Winc 加载

```bash
bash scripts/build-local.sh
```

在 Winc 中打开 **设置 → 插件 → 添加插件 → 文件夹**，选择 `plugins/unreal-angelscript` 目录即可。

## 许可证

[MITNC-1.1（MIT + No Capture）](LICENSE)（`LicenseRef-MITNC-1.1`）© 2027 fengling375
