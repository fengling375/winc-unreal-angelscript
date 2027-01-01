# Winc Unreal AngelScript 插件

纯 Rust 编写、零外部运行依赖的 **Unreal Engine AngelScript**（Hazelight Fork）一体化 Winc `code` 插件。

## 核心特性

- **原生 `.syntax` 语法高亮**：完整支持 `UCLASS`、`USTRUCT`、`UENUM`、`UFUNCTION`、`UPROPERTY`、`UMETA`、`event`、`mixin`、`default`、`access`、`f"..."`、`n"..."` 等 UE AngelScript 语法。
- **内嵌纯 Rust LSP（`winc-unreal-as lsp`）**：
  - 离线索引工作区全部 `.as` 文件：补全、悬停、跳转定义、查找引用、重命名、文档/工作区符号、签名提示与基础语法诊断。
  - 实时连接运行中的 Unreal Editor `127.0.0.1:27099` 端口：自动合并 C++ 反射类型库（`DebugDatabase`）与引擎实时编译诊断（`Diagnostics`）。
- **内嵌纯 Rust DAP 调试器（`winc-unreal-as dap`）**：通过 `27099` 端口支持断点、暂停/继续/单步、调用栈、局部变量/`this` 查看与表达式求值。
- **原生 Winc Code 插件宿主（`winc-unreal-as plugin`）**：
  - 启动时自动注册到 `~/.winc-unreal-as/bin/winc-unreal-as`，无需安装 Node.js 或任何外部 LSP。
  - 状态栏实时显示 Unreal Editor 连接状态与索引计数，点击即可刷新/重连。
  - 原生 **Unreal AS 符号浏览器** 面板：搜索脚本类与 UE 反射类型，点击直跳源码行。
- **高频 UE AS 代码片段、`.as` 图标与中英双语界面**。

## 本地构建与在 Winc 加载

```bash
bash scripts/build-local.sh
```

在 Winc 中打开 **设置 → 插件 → 添加插件 → 文件夹**，选择 `plugins/unreal-angelscript` 目录即可。
