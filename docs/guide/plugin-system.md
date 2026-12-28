# 插件系统

::: tip
想直接写插件？跳到 [Rust 插件入门](/sdk/rust/)，四种运行时的打包与配置细节见仓库根目录的 `PLUGIN_GUIDE.md`。
:::

## 一句话概括

宿主负责收发消息，插件负责处理逻辑。它们之间通过 FFI 消息总线通信，插件不直接连 NapCat。

## 插件是怎么加载的

宿主启动后：

1. 读取 `[plugins]` 段，取 `plugin_dir`（默认 `plugins`）。`enabled = false` 时整个插件系统不启动。
2. 扫描目录，按扩展名识别插件文件；feature flag 决定对应运行时是否可用（未启用时文件仍会被列出并标记加载失败）：

| 文件 | 运行时 | Feature flag |
|---|---|---|
| `.dll` / `.so` | `NativeRuntime`（libloading） | 无需 |
| `.py` | `PythonRuntime`（pyo3 嵌入 CPython） | `python-plugin` |
| `.jar` | `JvmRuntime`（jni 嵌入 JVM） | `java-plugin` |
| `.js` | `QuickjsRuntime`（rquickjs 嵌入 QuickJS） | `quickjs-plugin` |

3. `auto_load = false` 时只加载 `[[plugins.plugins]]` 里列过名字的插件，其余跳过。
4. 为每个插件在 `luo9_message`、`luo9_notice`、`luo9_meta_event`、`luo9_request`、`luo9_task`、`luo9_send` 上各建一个 subscriber。
5. 把预分配的 subscriber ID 交给运行时，然后在独立线程里调用插件的 `plugin_main()`。Native、Python、QuickJS 运行时都使用这些预分配 ID；**Java 运行时目前是例外**：`jvm.rs` 里的 `run_jvm_plugin` 还没有把预分配 ID 注入插件（见 `PLUGIN_GUIDE.md`），Java 插件自行 `subscribe` 拿到的是新订阅，收不到宿主按预分配 ID 定向推送的消息。

原生插件的入口是导出的 `plugin_main` 符号，Python 是模块里的 `plugin_main()`，Java 是主类 `com.luo9.plugin.PluginMain` 的静态方法，JavaScript 是全局 `plugin_main()`。

插件名由文件名推导：原生去 `.dll`/`.so` 和 `lib` 前缀，嵌入式去扩展名。这个名字同时用于 WebUI、配置和版本查询。

## 消息怎么分发

宿主收到 QQ 消息后，不会广播给所有插件。它按优先级从高到低，一个一个定向推送：

```
插件 A（优先级 100）→ 收到消息
    ↓ 如果 A 没有设置阻断
插件 B（优先级 50）→ 收到消息
    ↓ 如果 B 没有设置阻断
插件 C（优先级 0）→ 收到消息
```

如果插件 A 设置了 `block_enabled = true`，消息到 A 就停了，B 和 C 收不到。

这个机制让你可以做"消息拦截器"——比如一个安全插件，检查消息内容，觉得有问题就阻断，后面的插件就看不到了。

定向推送用的是宿主预分配的 subscriber ID，所以插件代码什么都不用改：正常 `subscribe`、正常 `pop` 即可，SDK 会拿到那个预分配 ID。Java 运行时目前还没接上这条链路，见上文说明。

## 插件怎么回复

插件通过 `luo9_send` topic 发送回复：

```rust
Bot::send_group_msg(group_id, CString::new("你好！").unwrap());
```

宿主会从 `luo9_send` 取出请求，调用 Napcat API 发送。发送类 API 成功后，宿主向 `luo9_sent` 发布一条 `{"Sent": {...}}` 回执，带 `message_id`、`message_format` 和 `segments`。

查询类 API 的结果发到 `luo9_api_response`。发请求时指定了 `response_subscriber` 的，结果只回给那个 subscriber。

## 定时任务

插件可以创建定时任务，让宿主在指定时间通知它：

```
插件 → luo9_task_miso: {"action":"schedule","task_name":"my_task","cron":"0 */5 * * * *"}
                                    ↓
                           宿主的 cron 调度器
                                    ↓ 定时触发
插件 ← luo9_task: {"event":"tick","task_name":"my_task"}
```

Cron 表达式是 6 字段格式：`秒 分 时 日 月 周`，支持 `? L W #` 等特殊字符。

`luo9_task` 有 latch 机制：topic 上发布过的消息，后来的订阅者也会收到最后一条。所以要先发布任务请求，再订阅事件，否则插件会收到自己刚发的请求。

## 版本查询

宿主在插件加载完成后向 `luo9_version` 发布 `{"action":"query"}`，插件在 `luo9_version_reply` 回 `{"action":"response","name":"...","version":"..."}`。宿主等 5 秒，没响应的插件在 WebUI 里显示 `Unknown`。

## 插件日志

插件把结构化日志发布到 `luo9_log` topic，宿主后台接收器把它按同一格式并入自己的日志管线（控制台与 WebUI「日志」页）：

```json
{"level":"info","source":"my_plugin::worker","message":"任务启动"}
```

Rust SDK 提供 `luo9_sdk::log` 模块与 `log_info!` 等宏，`source` 默认取调用点 `module_path!()`。宿主输出 `[HH:MM:SS.mmm] [W] plugin: [source] message`（级别为 `E/W/I/D/T`），并继续使用 `[logging].level` 过滤；宿主日志文件按启动时刻命名 `luo9-YYYYMMDD-HHMMSS-毫秒.log`，行内不重复日期。无法解析的载荷只记 debug；不使用该接口的插件不受影响。`plugin_ai_chat` 的 tracing 订阅通过转发层自动接入，原有文件日志保留。

## 热重载

更新插件不用停机器人：

1. 在管理器锁内禁用插件 → 对所有 topic `unsubscribe`，插件收到哨兵消息；宿主立即标记 inactive 并摘出分发列表
2. 在管理器锁之外等待线程退出 → 替换、删除、重载前最多等 5 秒；更新/安装超时仍继续重命名旧文件并加载新实例，删除/重载超时则取消并保留旧文件
3. 替换 DLL/SO 文件
4. 启用插件 → 宿主重新加载，创建新 subscriber，spawn 新线程

普通禁用最多等 500ms，超时后线程留在后台收尾。不响应退订的旧线程会在后台继续运行，建议更新后重启宿主清理。等待期间 WebUI 的插件列表接口不再被管理器锁阻塞；
更新、安装、删除、重载共用同一生命周期事务，不会并发修改同一个插件。

整个过程对用户透明，插件代码也不需要做任何特殊处理。

## 插件存活巡检

`plugin_main` 意外返回、或者线程 panic 被捕获时，插件线程就结束了，而宿主不会收到任何通知。
原生插件（`extern "C"` 入口）的 panic 按 Rust 规则在 C ABI 边界直接 abort，不走这条路；
能走到这里的只有正常返回，以及嵌入式运行时（`.py` / `.jar` / `.js`）被 `catch_unwind` 兜住的 panic。
不管它，会连着出三件事：

1. 分发层继续把消息投给这个插件的 subscriber，但已经没人 `pop`，消息只进不出（总线是无界队列）；
2. 如果它还开着 `block_enabled`，后面的插件全部被截断，机器人表现为「装死」；
3. WebUI 仍显示「运行中」，看不出问题出在哪个插件。

宿主每 5 秒对账一次（`src/plugin/watchdog.rs`）：线程已结束却仍标记为 active 的插件会被
取消订阅、移出分发列表，并在日志里点名。

- 插件代码零修改。
- 句柄保留，所以 WebUI 的「重载」仍能按原路径拉起新实例；徽章显示「⚠ 未运行」。
- 宿主**不会**自动重启插件：崩溃循环比插件退出更难排查，恢复交给人。

## 插件为什么没在跑

「⚠ 未运行」之外还有一种更常见的情况：文件从来没加载成功过。宿主把这类原因也做成了状态，
WebUI 的插件条目会直接写明：

| 原因 | 说明 | 处置 |
|---|---|---|
| 未导出 `plugin_main` | 动态库没有入口符号 | 检查插件是否按 SDK 导出 `plugin_main` |
| 当前构建未启用 xxx feature | `.py` / `.jar` / `.js` 存在，但宿主没编译对应运行时 | 用 `--features` 重新编译宿主 |
| auto_load = false 且未列入 `[[plugins.plugins]]` | 白名单模式没登记这个名字 | 加配置条目，或打开 `auto_load` |
| 运行时初始化失败: …… | 动态库加载失败、解释器启动失败等，末尾是底层错误 | 按错误信息排查 |

这四种文件都会被列出来（feature 未启用也不会被悄悄跳过），插件名口径与宿主加载时完全一致，
所以禁用、启用、重载、删除都能直接用。

## 下一步

- [写个插件](/sdk/rust/) — 实际动手
- [配置说明](/guide/configuration) — 了解优先级和阻断的配置
