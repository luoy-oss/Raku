<div align="center">

# 洛玖机器人

_✨ 一个专注于高效、跨平台的 QQ 机器人 ✨_

</div>

### 插件开发SDK

| 项目 | 简介 | 状态 |
| :--- | :--- | :--- |
| [luo9_sdk_rust](https://github.com/luo9-bot/luo9_sdk_rust) | 高性能 Rust SDK，提供底层 API 封装 | ✅️ 已完成 |
| [luo9_sdk_cpp](https://github.com/luo9-bot/luo9_sdk_cpp) | C++ SDK | ✅️ 已完成 |
| [luo9_sdk_java](https://github.com/luo9-bot/luo9_sdk_java)| Java SDK | 🚧 开发中 |
| [luo9_sdk_kotlin](https://github.com/luo9-bot/luo9_sdk_kotlin)| Kotlin SDK | 🚧 开发中 |
| [luo9_sdk_python](https://github.com/luo9-bot/luo9_sdk_python)| Python SDK | 🚧 开发中 |
| [luo9_sdk_go](https://github.com/luo9-bot/luo9_sdk_go)| Go SDK | 🚧 开发中 |

### 示例插件

| 项目 | 简介 | 状态 |
| :--- | :--- | :--- |
| [luo9_plugin_rust](https://github.com/luo9-bot/plugin-rust-example) | Rust 示例插件 | ✅ 已发布 |
| [luo9_plugin_cpp](https://github.com/luo9-bot/plugin-cpp-example) | C++ 示例插件 | ✅ 已发布 |
| [luo9_plugin_java](https://github.com/luo9-bot/plugin-java-example)| Java SDK | 🚧 开发中 |
| [luo9_plugin_kotlin](https://github.com/luo9-bot/plugin-kotlin-example)| Kotlin SDK | 🚧 开发中 |
| [luo9_plugin_python](https://github.com/luo9-bot/plugin-python-example)| Python SDK | 🚧 开发中 |
| [luo9_plugin_go](https://github.com/luo9-bot/plugin-go-example)| Go SDK | 🚧 开发中 |




### NapCat 对接

API 连接使用单个后台读任务，按唯一 `echo` 分派响应，并将事件送入独立通道。
并发调用不持有全局 Sender 锁或写锁等待响应。`retcode`/`status` 失败会返回
`LNErr::Api`；超时和取消均清理等待者，断线立即唤醒请求并在后台持续重连。
连接日志不记录 Token。

`config/example.toml` 新增 `napcat.event_source`：

```toml
[napcat]
event_source = "reverse"
ws_server_host = "127.0.0.1"
ws_server_port = 3000
timeout_seconds = 10
token = "your_token"
ws_client_host = "0.0.0.0"
ws_client_port = 7000
```

`forward` 直接消费正向 API WebSocket 上的事件，不启动反向事件监听。
`reverse` 使用原有反向连接，保持旧配置行为；API 连接上的事件仍会被正常分流。
两种来源只选择一种，避免 NapCat 同时上报的消息被重复处理。
反向连接各自独立读取，闲置连接不会阻塞其他客户端。

核心与 Rust SDK 共用 `SendRequest` / `SendAction` 线协议。SDK 消息段发送和带返回值的
强类型查询均已接入；查询结果通过 `luo9_api_response` 定向回传。
成功发送后仍发布 `luo9_sent` 回执，结构化消息附带 `message_format` 和 `segments`。
接收消息优先解析数组消息段并构造正确转义的 CQ，保留图片 URL、有符号消息 ID
和 `message_sent` 标记；通知额外保存 `raw_event`，避免新版字段丢失。

`Sender` 直接提供 58 个常用的强类型 NapCat 方法，例如 `get_group_info`、
`set_group_ban`、`get_image` 和 `send_group_notice`；底层请求函数只供核心内部桥接，
插件无需传递 action 字符串。旧文本发送和登录信息方法仍可用，现会检查错误。
SDK 同步查询请在插件工作线程使用 `luo9_sdk::napcat::ApiClient`。

验证覆盖 WebSocket 并发/乱序/心跳、请求取消/超时/迟到响应、SDK 总线到 WebSocket
的完整查询链路，以及错误回传和消息段兼容。真实 QQ 权限及 NapCat 版本行为仍需
在实际部署环境确认。参考 [NapCat 官方文档](https://napneko.github.io/onebot/api)。

### 统一日志

Rust SDK 提供统一的日志接口（`luo9_sdk::log` 模块与 `log_info!` 等宏），插件把
`{"level":"...","source":"...","message":"..."}` 发布到 `luo9_log`；宿主后台接收器
解析后按同一 tracing 格式重放，控制台、WebUI「日志」页与日志文件因此同时显示本体和插件日志：

```text
[14:30:45.123] [W] plugin: [来源模块] 消息
```

行内只保留本地时间 `HH:MM:SS.mmm` 和单字母级别 `[E/W/I/D/T]`，不再重复日期；宿主启动时
在 `[logging].dir`（默认 `logs`）下生成 `luo9-YYYYMMDD-HHMMSS-毫秒.log`，日期时间由文件名
携带。单文件超过 `[logging].max_bytes`（默认 32 MiB，0 = 不轮转）后轮转为 `.1` 并新建同名
文件；日志文件不可用时降级为控制台与 WebUI 缓冲。`plugin_ai_chat` 已通过一层 tracing 转发层
接入，原有插件日志文件继续保留；未接入新接口的插件行为不变，发布失败静默忽略。
WebUI「日志」页除了实时缓冲，还能从来源下拉框回看 `[logging].dir` 里的历史日志文件
（含轮转备份与当前文件标记），只显示文件末尾并保留级别/关键词筛选与复制。

### 插件存活巡检

插件线程可能在没有任何告警的情况下结束：`plugin_main` 自己返回，或者嵌入式运行时的 panic 被 `catch_unwind` 捕获
（原生插件的 panic 会按 Rust 的 C ABI 规则直接 abort，进程退出前由 panic hook 记下位置）。
宿主每 5 秒对账一次（`src/plugin/watchdog.rs`），把已经没人消费的插件取消订阅、摘出优先级分发列表——
否则消息会继续堆进它的无界队列，它的 `block_enabled` 还会继续截断后面的插件。

日志会点名退出的插件；WebUI「已安装」页对这种插件显示「⚠ 未运行」，点「重载」即可拉起新实例。
插件代码不需要改，宿主也不会自动重启插件（崩溃循环比插件退出更难排查）。

另一类情况是**从来没跑起来**：动态库没导出 `plugin_main`、`.py`/`.jar`/`.js` 对应的
运行时 feature 没编译进当前构建、或者 `auto_load = false` 却没列进白名单。这些原因现在不再是
日志里的一行：WebUI 会列出目录里的每个插件文件，并在条目上直接写明「ⓘ 加载失败」和具体原因，
上传区也接受这五种插件文件。

### 插件换版不再卡住列表

插件商店的更新、安装、删除、重载统一走 `PluginLifecycle` 事务：宿主先在管理器锁内把运行实例标记为未运行并摘出分发列表，
再在锁外阻塞等待线程退出。普通禁用最多等 500ms；替换文件前最多等 5s。更新/安装即使旧线程未退出也会重命名旧文件并加载新实例（旧线程后台收尾，建议重启清理）；删除/重载超时则中止并保留旧文件。
等待期间 WebUI「已安装」列表照常可刷新，不再因为管理器锁被占住而消失；插件代码零修改。

手动上传也走同一条换版写路径：WebUI「已安装」页接受 `.dll` / `.so` / `.py` / `.jar` / `.js`（以及 `.disabled` 禁用态文件），上传后先停止同名旧实例、原子替换文件并立即加载新实例，不再需要重启或手动点「重载」；加载失败时文件保留并在条目上写明原因。

### 宿主快捷更新

WebUI 右上角新增「更新」按钮，直接检查 GitHub Release（`luo9-bot/luo9_bot`）中比当前版本更新的发布：
预发布版本可以升级到更新的预发布/稳定版，稳定版只看稳定发布；只选择带当前平台产物的版本。
确认后复用插件商店的 release 镜像并行下载与进度面板，下载 `luo9_bot.exe`（Windows）或 `luo9_bot`（Linux），
校验更新包大小与可执行文件魔数后暂存为当前程序同目录的 `<程序名>.new`，再调用重启完成替换：
Linux 原子覆盖后 exec 新进程，Windows 把旧程序改名为 `.old`、换入新文件并拉起新进程。
失败时不会改动旧程序也不重启；当前只支持 x86_64 Windows/Linux。无需拉仓库或重新编译。

### 消息流水

WebUI 新增「💬 消息」页：宿主把最近收到和发出的各 200 条消息保存在内存环形缓冲里
（`src/message/history.rs`），页面可以按方向筛选、搜索 QQ 号或文本、开自动刷新。
排查「消息发出去了吗 / 机器人到底收到没有」不用再翻进程 stdout。

记录点只有两处：`handler/message.rs` 在分发前记一条收到，`plugin/sender.rs` 在发送回执处记一条发出。
不落盘、不新增配置项，重启清空；插件代码与分发优先级都不受影响。

### 注册表来源校验

插件商店、安装/更新与启动时的测试版预加载会并行请求当前可用镜像和 GitHub 直连。
每个来源的正文都要先校验：注册表必须能解析为 JSON，空正文或代理错误页会被丢弃并继续等下一个来源。
单个镜像超时或限流只写 trace 日志，全部来源都失败时才输出一条 WARN 汇总；
raw 镜像健康检查也会校验注册表正文，返回 200 但内容是错误页的代理不会进入可用列表。

### 参与贡献

我们欢迎任何形式的贡献！

如果您有兴趣，可以通过邮箱联系组织管理员：luoy-oss@qq.com

---

<sub>© 2026 luo9-bot. Built with ❤️ by the community.</sub>

