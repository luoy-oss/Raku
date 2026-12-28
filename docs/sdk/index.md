# 插件开发概述

## 选择你的语言

| 语言 | 状态 | 说明 |
|---|---|---|
| [Rust](/sdk/rust/) | ✅ 已完成 | 官方 SDK，文档完善 |
| [C++](/sdk/cpp/) | ✅ 已完成 | 宿主用原生 DLL/SO 运行时加载，SDK 已发布（`luo9_sdk_cpp`），文档持续补充中 |
| [Python](/sdk/python/) | 🚧 开发中 | 宿主已有 `python-plugin` 运行时（pyo3 嵌入 CPython），SDK 文档编写中 |
| Java | 🚧 开发中 | 宿主已有 `java-plugin` 运行时（jni 嵌入 JVM），入口是 `com.luo9.plugin.PluginMain` |
| Kotlin | 🚧 开发中 | 与 Java 共用 JVM 运行时，入口是 `com.luo9.plugin.PluginMain` |
| Go | 🚧 开发中 | 走原生 DLL/SO 运行时，官方 SDK 仓库 `luo9_sdk_go` 尚在开发 |

> 状态口径与仓库 README 的「插件开发 SDK」表一致。宿主还内置 `quickjs-plugin` 运行时，可直接运行 JavaScript 插件（入口为全局 `plugin_main()`）；官方 SDK 仓库列表暂未为 JavaScript 单列条目。

## 整体结构

洛玖的插件系统分三层：

```
┌─────────────────────────────────────────┐
│              你的插件                     │
├─────────────────────────────────────────┤
│              SDK                         │
├─────────────────────────────────────────┤
│              luo9_core（FFI 层）          │
├─────────────────────────────────────────┤
│              宿主（luo9_bot）             │
└─────────────────────────────────────────┘
```

**宿主**负责连接 Napcat、接收消息、分发给插件、发送回复。

**核心库luo9_core**是一个 C 动态库，提供消息总线和命令解析的底层函数。它不关心你用什么语言，只暴露 `extern "C"` 接口。

**SDK** 是核心库的语言封装。它把 C 接口包装成你熟悉的 API —— 在 Rust 里是 `Bus::topic("luo9_message")`，在 Python 里是 `Bus.topic("luo9_message")`。

**插件**是你写的代码。它通过 SDK 订阅消息、处理逻辑、发送回复。

## 消息怎么流动

所有通信都通过**消息总线（Bus）**进行。你可以把它想象成一个邮局：

- **Topic** 是信箱的名字，比如 `luo9_message`、`luo9_send`
- **Subscriber** 是每个插件在每个信箱上的专属格子
- **Publish** 是往信箱里投信
- **Pop** 是从格子里取信

宿主收到 QQ 消息后，把它投进 `luo9_message` 信箱。插件从自己的格子里取出消息，处理后把回复投进 `luo9_send` 信箱。宿主再从 `luo9_send` 取出来发给 Napcat。

## Topic 一览

| Topic | 方向 | 用途 |
|---|---|---|
| `luo9_message` | 宿主 → 插件 | QQ 消息 |
| `luo9_meta_event` | 宿主 → 插件 | 心跳、生命周期 |
| `luo9_notice` | 宿主 → 插件 | 好友/群变动通知 |
| `luo9_request` | 宿主 → 插件 | 好友/群请求 |
| `luo9_task` | 宿主 → 插件 | 定时任务触发 |
| `luo9_task_miso` | 插件 → 宿主 | 创建/取消定时任务 |
| `luo9_send` | 插件 → 宿主 | 请求发送消息或查询 |
| `luo9_sent` | 宿主 → 插件 | 发送成功回执（`{"Sent": {...}}`） |
| `luo9_api_response` | 宿主 → 插件 | NapCat API 查询结果（`{"ApiResponse": {...}}`） |
| `luo9_log` | 插件 → 宿主 | 统一日志（`{"level":"...","source":"...","message":"..."}`） |
| `luo9_version` | 宿主 → 插件 | 版本查询 |
| `luo9_version_reply` | 插件 → 宿主 | 版本响应 |

## 插件入口

每个插件都要提供名为 `plugin_main` 的入口。原生插件导出 `extern "C" fn()`，Python 写模块级函数，Java 是 `com.luo9.plugin.PluginMain` 里的静态方法，JavaScript 写全局函数：

```rust
#[unsafe(no_mangle)]
pub extern "C" fn plugin_main() {
    // 你的代码从这里开始
}
```

宿主会在独立线程里调用它。原生插件的入口是 `extern "C"` 函数，Rust 在 C ABI 边界遇到 panic 会直接 abort 进程——宿主会先把 panic 位置和消息写进日志，但**不会**把机器人拉回来，所以 `plugin_main` 里该自己兜住错误。
Python / Java / JavaScript 插件跑在宿主嵌入的运行时里，Rust 侧的 panic 会被 `catch_unwind` 捕获、线程结束，再由存活巡检摘出分发链。

## 下一步

- **想写插件？** 选择你的语言：[Rust](/sdk/rust/) | [C++](/sdk/cpp/) | [Python](/sdk/python/)
- **想了解底层？** 看看 [FFI 接口规范](/sdk/ffi-interface)
- **想开发新语言的 SDK？** 参考 [开发新 SDK](/sdk/dev-new-sdk)
