# Winc Unreal AngelScript 插件

[English](README.md) · 简体中文

纯 Rust 编写、零外部运行依赖的 **Unreal Engine AngelScript**（Hazelight Fork）一体化 Winc `code` 插件。

支持平台：**Windows (x64 / arm64)** 与 **macOS (x64 / arm64)**。

## 核心特性

- **原生 `.syntax` 语法高亮**：完整支持 `UCLASS`、`USTRUCT`、`UENUM`、`UFUNCTION`、`UPROPERTY`、`UMETA`、`event`、`mixin`、`default`、`access`、`f"..."`、`n"..."` 等 UE AngelScript 语法。
- **内嵌纯 Rust LSP（`winc-unreal-as lsp`）**：
  - 离线索引工作区全部 `.as` 文件：补全、悬停、跳转定义、查找引用、按作用域精准重命名、文档/工作区符号、签名提示与基础语法诊断。
  - 实时连接运行中的 Unreal Editor `127.0.0.1:27099` 端口：自动合并 C++ 反射类型库（`DebugDatabase`）与引擎实时编译诊断（`Diagnostics`）。
- **内嵌纯 Rust DAP 调试器（`winc-unreal-as dap`）**：通过 `27099` 端口支持断点、暂停/继续/单步、调用栈、局部变量/`this` 查看与表达式求值。
- **原生 Winc Code 插件宿主（`winc-unreal-as plugin`）**：
  - 状态栏实时显示 Unreal Editor 连接状态与索引计数，点击即可刷新/重连。
  - 原生 **Unreal AS 符号浏览器** 面板：搜索脚本类与 UE 反射类型，点击直跳源码行。
- **高频 UE AS 代码片段、`.as` 图标与中英双语界面**。

## 运行要求与安装方式

- Winc `>=0.4.0`。
- **无需配置 `PATH`，也无需 Node.js 或任何外部下载。** Winc 会下载 `main.binaries` 声明的发布压缩包、校验大小与 SHA-256，解压到本插件目录下的 `.winc-bin/`，并直接运行其中的 `.winc-bin/winc-unreal-as`（Windows 为 `.winc-bin/winc-unreal-as.exe`）作为插件宿主、语言服务器与调试器。插件不会写入、替换或删除 `~/.local/bin`、`~/.winc-unreal-as/bin`、`%USERPROFILE%\.local\bin`、`%LOCALAPPDATA%` 中的任何文件，也不会修改你的 `PATH`；不是插件创建的文件一律不碰。
- **本地开发 / 便携版 Winc**：在仓库根目录运行 `bash scripts/build-local.sh`。它只生成 `plugins/unreal-angelscript/.winc-bin/winc-unreal-as`，不触碰仓库之外的任何位置。随后在 Winc 中打开 **设置 → 插件 → 添加插件 → 文件夹**，选择 `plugins/unreal-angelscript`（或通过 `plugins.dev` 加载），并在插件设置 `serverPath` 中指向该 `.winc-bin/winc-unreal-as`（Windows 为 `.exe`）。留空时 `serverPath` 会自动指向 Winc 官方安装并校验过的 `.winc-bin/` 路径，绝不从 `PATH` 查找同名程序。

## 调试

- 类型为 `angelscript` 的调试配置连接 `unrealHost:unrealPort`（默认 `127.0.0.1:27099`）上的 Unreal Editor AngelScript 调试服务器；Winc 会通过 `--host`、`--port` 把它传给 `winc-unreal-as dap`。
- `.winc/run.json` 运行配置也可以在 launch/attach 参数中填写 `hostname` 与 `port`，用于连接**其他主机**上的 Unreal AngelScript 调试服务器；对该次运行而言，这两个值优先于插件设置。
- 调试服务器上报的堆栈帧路径只有是工作区内的本地常规文件时才会传给 Winc 打开；网络路径（Windows UNC `\\server\share`、`\\?\...`、POSIX `//server/share`）、设备路径与 `..` 路径穿越一律拒绝，对应堆栈帧不提供 `source.path`（仍显示函数名）。

## Data & Privacy（数据读写与网络说明）

- **读取的文件**：仅读取 Winc 打开工作区内的 `.as` 文件，用于索引、诊断、悬停、符号和搜索。
- **写入的文件**：仅读写本地离线 UE 反射缓存 `~/.winc-unreal-as/cache/`（若设置了 `$WINC_UE_AS_CACHE_DIR` 则使用该目录）。不会向用户主目录或 `PATH` 安装任何二进制。
- **网络连接**：仅连接用户配置的 `unrealHost:unrealPort`（默认 `127.0.0.1:27099`），即本机运行的 Unreal Editor AngelScript 服务；除非用户修改设置，或 `.winc/run.json` 运行配置通过 `hostname`/`port` 指定了其他主机。绝不向任何第三方服务器上传数据，也不发起其他网络请求。
- **账号、遥测、统计**：无。

## 本地构建与在 Winc 加载

```bash
bash scripts/build-local.sh
```

在 Winc 中打开 **设置 → 插件 → 添加插件 → 文件夹**，选择 `plugins/unreal-angelscript` 目录即可。

## 许可证

[MITNC-1.1（MIT + No Capture）](LICENSE)（`LicenseRef-MITNC-1.1`）© 2027 fengling375

第三方组件声明见 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。
