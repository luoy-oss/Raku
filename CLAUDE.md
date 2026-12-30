# CLAUDE.md — luo9_bot (Rust)

洛玖机器人：基于 Napcat (OneBot v11) 协议的 QQ 机器人，通过 FFI 消息总线支持原生 DLL/SO 插件，并通过嵌入式运行时支持 Python/Java/Kotlin/JavaScript 多语言插件。

## 构建与运行

```bash
# 开发构建
cargo build

# 首次运行先复制示例配置（之后按需修改 config/default.toml）
cp config/example.toml config/default.toml

# 运行
cargo run

# Release 构建（Cargo.toml [profile.release]：opt-level = 3、lto = "thin"、codegen-units = 16）
cargo build --release

# 嵌入式运行时 feature flags（按需启用，未启用不增加依赖）
cargo build --features python-plugin      # 嵌入 CPython (pyo3)
cargo build --features java-plugin        # 嵌入 JVM (jni)
cargo build --features quickjs-plugin     # 嵌入 QuickJS
```

配置搜索顺序（`src/config.rs`）：`LUO9_CONFIG` 环境变量 → `~/.luo9/config/default.toml` → `config/default.toml`（向后兼容），找不到会直接报错；首次使用务必先 `cp config/example.toml config/default.toml`。

## 架构概览

```
Napcat ──WebSocket──> Receiver（监听 ws_client_port，示例 :7000）
                          │
                     handler/core.rs  ← JSON 路由
                     ├── handler/message.rs
                     ├── handler/event.rs
                     └── handler/notice.rs
                          │
                     plugin::dispatch_*()
                          │
                     FFI Bus (luo9_core.dll)
                     ├── topic: luo9_message
                     ├── topic: luo9_meta_event
                     ├── topic: luo9_notice
                     ├── topic: luo9_request
                     ├── topic: luo9_task
                     ├── topic: luo9_task_miso
                     ├── topic: luo9_sent
                     ├── topic: luo9_version
                     ├── topic: luo9_version_reply
                     ├── topic: luo9_api_response
                     ├── topic: luo9_log
                     └── topic: luo9_send ──> plugin/sender.rs ──> Sender（连接 ws_server_port，示例 :3000） ──> Napcat API
                          │
                     插件 (PluginRuntime trait)
                     ├── NativeRuntime (DLL/SO，独立线程)
                     ├── PythonRuntime (嵌入 CPython，feature gated)
                     ├── JvmRuntime (嵌入 JVM，feature gated)
                     └── QuickjsRuntime (嵌入 QuickJS，feature gated)
```

> 图中列出全部总线 topic，方向与用途见下方「总线 Topic 一览」。

### 三层架构

| 层 | 位置 | 职责 |
|---|---|---|
| 宿主 (Host) | `src/` | WebSocket 连接、事件路由、插件生命周期管理 |
| 核心库 (Core) | 独立仓库 `luo9_core` → `luo9_core.dll` | FFI 消息总线、命令解析，暴露 `extern "C"` 函数 |
| SDK | 独立仓库（Rust/C++/Python 等，见 README 链接） | 各语言对 Core FFI 的惯用封装 |

### 关键设计决策

1. **FFI 消息总线而非 trait 对象**：插件是原生共享库（非 Rust trait），通过 `luo9_core` 的 `extern "C"` 函数进行进程内 pub/sub 通信。这样任何语言（Rust/C++/Python）都能写插件。
2. **PluginRuntime trait 抽象**：`PluginHandle` 持有 `Box<dyn PluginRuntime>`，支持 NativeRuntime（DLL/SO）、PythonRuntime（PyO3）、JvmRuntime（JNI）、QuickjsRuntime（QuickJS）等多种运行时，分发层无需感知具体类型。
2. **插件运行在独立 OS 线程**：每个插件的 `plugin_main()` 在自己的 `std::thread` 中执行，阻塞调用不会影响 tokio 运行时。
3. **总线接收器使用 `spawn_blocking` + `wait_pop`**：避免阻塞 tokio worker 线程，同时不用轮询（无 POLL_INTERVAL）。
4. **无界队列**：Bus 不丢消息，`Bus::init()` 无容量参数。
5. **Per-topic 并发**：Bus 内部使用 `RwLock<HashMap>` + per-topic `Mutex` + per-topic `Condvar`，不同 topic 的 publish/pop 互不阻塞，避免 thundering herd。
6. **`PluginData` 统一序列化格式**：`{"Message": {...}}` / `{"MetaEvent": {...}}` / `{"Notice": {...}}` / `{"Request": {...}}`，SDK 端通过 `BusPayload::parse()` 反序列化。
7. **轻量 cron 调度器**：手写 6 字段解析器（无外部 cron crate），支持 `* ? - , / L W #` 及月/周名称，`OnceLock<UnboundedSender>` + `tokio::select!`（mpsc recv + 1s interval），调度器运行在独立 tokio task 中。
8. **优先级定向分发 + 消息阻断**：宿主通过 `Bus::publish_to()` 向指定 subscriber 定向推送消息（而非广播），按优先级降序遍历插件，若高优先级插件启用 `block_enabled` 则停止分发。**插件代码零修改**——SDK 内部透明使用预分配的 subscriber_id（Java 运行时目前例外，见「插件生命周期与热重载」）。
9. **Sentinel + 可选退出回调实现热重载**：`unsubscribe()` 将 subscriber 标记为 dead 并唤醒阻塞线程，`wait_pop()` 识别到哨兵 `__luo9_unsubscribed__` 后返回 `Err(BusError::Unsubscribed)`。原生插件还可以导出可选的 `plugin_exit()`（与 `plugin_main()` 相同的 `extern "C" fn()` ABI）：宿主在停止前调用它并等待 `plugin_main` 线程退出；没有导出 `plugin_exit` 的插件视为无需处理退出，宿主直接完成卸载而不等待线程。
10. **存活巡检兜住线程退出**：插件线程可能在宿主不知情时结束（`plugin_main` 正常返回，或嵌入式运行时的 panic 被 `catch_unwind` 捕获；原生插件 panic 会在 C ABI 边界直接 abort）。`plugin/watchdog.rs` 每 5 秒用 `PluginRuntime::is_alive()` 对账，把「线程已结束但仍标记为 active」的插件取消订阅并摘出分发列表，避免消息继续堆进无人消费的无界队列、也避免它的 `block_enabled` 继续截断后续插件。不自动重启（崩溃循环比退出更难排查），恢复交给人点「重载」。

### 总线 Topic 一览

| Topic | 方向 | 用途 |
|---|---|---|
| `luo9_message` | Host → Plugin | QQ 消息（私聊/群聊） |
| `luo9_meta_event` | Host → Plugin | 元事件（心跳/生命周期） |
| `luo9_notice` | Host → Plugin | 通知事件（好友/群变动等） |
| `luo9_request` | Host → Plugin | 请求事件（好友请求/群请求） |
| `luo9_task` | Host → Plugin | 定时任务触发（tick） |
| `luo9_task_miso` | Plugin → Host | 定时任务请求（schedule/cancel） |
| `luo9_send` | Plugin → Host | 消息发送请求 |
| `luo9_sent` | Host → Plugin | 发送成功回执 |
| `luo9_api_response` | Host → Plugin | NapCat API 查询结果（`{"ApiResponse": {...}}`） |
| `luo9_log` | Plugin → Host | 统一日志（`{"level":"...","source":"...","message":"..."}`），由 `plugin/log_bridge.rs` 接入宿主 tracing |
| `luo9_version` | Host → Plugin | 插件版本查询 |
| `luo9_version_reply` | Plugin → Host | 插件版本响应 |

### Task 协议

插件把 task 请求发到 `luo9_task_miso` topic，宿主接收并调度（`luo9_task` 只承载宿主下发的触发事件）：

```json
{"action": "schedule", "task_name": "my_task", "cron": "0 */5 * * * *", "payload": "任意数据"}
```

取消任务同样走 `luo9_task_miso`：`{"action": "cancel", "task_name": "my_task"}`。

宿主内含轻量 cron 调度器，到期后向 `luo9_task` 发布事件：

```json
{"event": "tick", "task_name": "my_task", "payload": "任意数据"}
```

插件通过订阅 `luo9_task` 接收事件。请求带 `action` 字段，事件带 `event` 字段。

**Cron 表达式**：6 字段格式 `秒 分 时 日 月 周`，每秒检查。支持的特殊字符：

| 字符 | 说明 | 示例 |
|---|---|---|
| `*` | 所有值 | `* * * * * *` |
| `?` | 不指定（日/周互斥） | `0 0 12 15 * ?` |
| `-` | 范围 | `0 0 9-17 * * *` |
| `,` | 列表 | `0 0 0 1,15 * *` |
| `/` | 步长 | `0 */5 * * * *` |
| `L` | 最后（日: 月末; 周: 最后周X） | `0 0 0 L * *` / `0 0 0 * * 5L` |
| `W` | 最近工作日（不跨月） | `0 0 0 15W * *` |
| `#` | 第N个星期X | `0 0 0 * * 2#3`（第3个周一） |

月字段支持 `JAN-DEC`，周字段支持 `SUN-SAT`（0 和 7 都是周日）；范围可带步长（`a-b/step`），月/周名称可写范围与列表，日与周都写具体值时匹配任一（任一方为 `*`/`?` 时只看另一方），越界字段在解析阶段直接拒绝。

**注意**：`luo9_task` 有 latch 机制——topic 上发布过的最后一条消息会被新订阅者立刻收到。插件收 tick 时要按 `task_name` 判断是不是自己关心的任务，不要把 latch 重放的旧 tick 当成新触发。

### 插件生命周期与热重载

插件支持运行时启用/禁用/热重载，**插件代码零修改**：

1. **加载**：宿主为每个插件预创建 subscriber（各 topic），通过 `luo9_init_subscribers` FFI 传递 ID，插件的 SDK 内部透明使用预分配 ID。注意：预分配 subscriber ID 目前只真正注入 Python 与 QuickJS 运行时；Java 运行时（`src/plugin/embedded/jvm.rs` 中 `run_jvm_plugin` 的参数 `_subscriber_ids` 未使用）目前不使用预分配 subscriber ID，Java 插件自行 `subscribe` 得到的是新订阅、收不到宿主按预分配 ID 定向推送的消息（见 `PLUGIN_GUIDE.md`）
2. **优先级分发**：宿主按 priority 降序遍历插件，使用 `publish_to` 定向推送，若插件启用 `block_enabled` 则停止分发
3. **禁用**：`PluginLifecycle` 事务内调用 `PluginManager::begin_stop()`：调用 `unsubscribe_all()` 标记 dead + 唤醒线程，立即标记 inactive、摘出句柄并刷新分发列表；随后在管理器锁之外调用可选的 `plugin_exit` 回调：有回调时阻塞等待线程退出（普通禁用最多 500ms，替换/删除/重载前最多 5s），没有回调时视为无需处理退出并直接完成卸载
4. **热重载**：`PluginLifecycle::reload()` 在锁内解析路径并摘出句柄，锁外调用退出回调并按回调有无等待退出（有回调且超时则取消并保留旧文件），再重新加载 .dll/.so，创建新 subscriber，spawn 新线程
5. **存活巡检**：`PluginManager::reap_dead_plugins()` 每 5 秒被 watchdog 驱动一次，线程已结束的插件标记 inactive 并重建分发列表；句柄保留，所以「重载」仍能按原路径拉起新实例，WebUI 对该状态显示「⚠ 未运行」
6. **加载失败是一等状态**：`PluginLoader::load_all()` 返回 `LoadReport`（成功项 + `LoadFailure`），失败原因按类型记录（缺 `plugin_main`、feature 未启用、白名单未列、运行时初始化失败）；`PluginManager` 按插件名保存，重载成功后清除，WebUI 显示「ⓘ 加载失败」并就地写明原因
7. **换版不阻塞列表**：调用退出回调与等待线程退出期间不持有 `GLOBAL_PLUGIN_MANAGER`，WebUI 的 `/api/plugins` 与 `/api/plugins/stats` 仍可正常返回；更新、安装、上传、删除、重载共用独立生命周期事务锁串行。有退出回调且停止超时后，更新/安装/上传仍会重命名旧文件并加载新实例（旧线程后台收尾，建议重启清理），删除/重载则中止并保留旧文件。手动上传在落盘后立即加载，`.disabled` 文件只保存不加载。

配置通过主配置文件 `[[plugins.plugins]]` 持久化，包含 `name`、`priority`、`block_enabled` 字段。

## 模块结构

```
src/
├── main.rs              # 入口：初始化 LNContext，启动消息循环
├── lib.rs               # LNContext { config, rx, tx }，initialize() / run()
├── config.rs            # LNConfig，按 LUO9_CONFIG → ~/.luo9/config/default.toml → config/default.toml 顺序加载
├── error.rs             # LNErr (thiserror)，crate 级 Result<T> 别名
├── sub_type.rs          # SubType 枚举（34 个 OneBot 子类型变体，含 None/GroupName/GrayTip/Disband），手动 serde 实现
├── self_update.rs       # 宿主二进制自更新：更新包校验、暂存与重启时替换
├── connection/
│   ├── receiver.rs      # WebSocket 服务端，接收 Napcat 推送
│   └── sender/
│       ├── mod.rs       # WebSocket 客户端：连接、请求等待、断线重连
│       └── api.rs       # 强类型 NapCat API 方法（只做参数拼装）
├── handler/
│   ├── core.rs          # 顶层路由：PostType → message/event/notice/request handler
│   ├── message.rs       # 消息处理 → plugin::dispatch_message()
│   ├── event.rs         # 元事件处理 → plugin::dispatch_meta_event()
│   ├── notice.rs        # 通知处理 → plugin::dispatch_notice()
│   └── request.rs       # 请求处理 → plugin::dispatch_request()
├── event/napcat.rs      # PostType, MetaEvent, Status 类型定义
├── message/napcat.rs    # MsgType, Message, Sender, Anonymous, MessageSegment 完整定义
├── message/history.rs   # 收发消息的内存环形缓冲（最近 200 条，供 WebUI 增量读取）
├── notice/napcat.rs     # NoticeType, Notice, FileInfo, HonorType 完整定义
├── request/napcat.rs    # RequestType, GroupRequestSubType, Request 定义
├── plugin/
│   ├── mod.rs           # 插件系统入口：initialize(), priority_dispatch_*()
│   ├── bus.rs           # FFI 总线封装，topic 常量，TopicReceiver（可停止的接收循环）
│   ├── manager.rs       # PluginManager：状态管理、启用、禁用阶段一与摘除已退出插件
│   ├── lifecycle.rs     # PluginLifecycle 事务：串行启停/换版，在管理器锁外有界等待线程退出
│   ├── handle.rs        # PluginHandle：运行时句柄（Box<dyn PluginRuntime>）
│   ├── loader.rs        # PluginLoader：扫描 .dll/.so/.py/.jar/.js，返回 LoadReport（成功项 + LoadFailure），插件名口径的唯一来源
│   ├── log_bridge.rs    # 统一日志桥：订阅 luo9_log，把插件日志按宿主 tracing 格式重放
│   ├── runtime.rs       # PluginRuntime trait：start/stop(timeout)/is_alive 抽象
│   ├── native_runtime.rs # NativeRuntime：DLL/SO 运行时（libloading + plugin_main 线程）
│   ├── embedded/
│   │   ├── mod.rs       # 嵌入式运行时模块（feature gated）
│   │   ├── python.rs    # PythonRuntime：PyO3 嵌入 CPython
│   │   ├── jvm.rs       # JvmRuntime：JNI 嵌入 JVM
│   │   └── quickjs.rs   # QuickjsRuntime：嵌入 QuickJS
│   ├── dispatch.rs      # 优先级分发：DISPATCH_LIST + publish_to 定向推送 + 阻断
│   ├── watchdog.rs      # 插件存活巡检：线程退出即取消订阅并摘出分发列表（5s）
│   ├── version.rs       # 插件版本查询：luo9_version → luo9_version_reply（5s 超时）
│   ├── data.rs          # PluginData 枚举（Message | MetaEvent | Notice | Request）
│   ├── sender.rs        # luo9_send 接收器，路由发送请求到 Sender
│   ├── task.rs          # luo9_task_miso 请求接收器 + 6 字段 cron 调度器（支持 ? L W #）+ TaskRegistry（快照含下次触发时间）
│   └── task_cron.rs     # 6 字段 cron 解析辅助：字段/名称归一化、日期修饰符与下次触发时间
├── webui/
│   ├── mod.rs           # WebUI 入口：状态、路由表、鉴权中间件、静态资源
│   ├── mirrors.rs       # 镜像健康检查、镜像选择、镜像 URL 拼装
│   ├── registry.rs      # 注册表解析、插件安装与商店列表
│   ├── download.rs      # 并行下载竞争、进度推送与来源实测速度排序
│   ├── semver.rs        # 语义化版本比较、测试版版本转换与平台识别
│   ├── beta.rs          # GitHub Release 测试版查询、缓存与类型化限流错误
│   ├── host_update.rs   # 宿主更新检查与下载：Release 筛选、魔数校验暂存并复用重启
│   ├── plugins.rs       # 插件扫描、启停/热重载、删除、优先级与阻断
│   ├── update.rs        # 换版写路径：单插件更新、一键批量更新、商店安装、待更新筛选
│   ├── upload.rs        # 手动上传写路径：文件名校验、替换旧文件并立即加载
│   ├── config_api.rs    # 配置读写与运行日志查询
│   ├── system.rs        # 下载进度 SSE 与进程重启
│   ├── tasks.rs         # 定时任务列表、手动触发与取消
│   ├── messages.rs      # 最近收发消息的增量读取（/api/messages）
│   ├── logs.rs          # 历史日志文件列表与尾部读取（/api/logs/files、/api/logs/file）
│   ├── tests.rs         # WebUI 核心单元测试
│   ├── tests_http.rs    # HTTP / 下载竞争 / 注册表解析测试
│   ├── index.html       # WebUI 主页面
│   ├── style.css        # 可爱风格样式（粉彩配色 + 动效）
│   └── app.js           # 前端逻辑（标签切换/插件管理/日志查看/消息流水）
├── utils/
│   ├── log_file.rs      # 按启动时刻命名的日志文件（轮转/重建），日期时间在文件名里
│   ├── log_format.rs    # 紧凑行格式 `[HH:MM:SS.mmm] [E/W/I/D/T] 目标: 消息`
│   ├── logger.rs        # tracing-subscriber 初始化 + 全局日志缓冲区（供 WebUI）
│   └── number.rs        # OneBot 事件数字字段统一解析（JSON 数字与十进制字符串）
```

## 开发规范

- **语言**：代码注释、commit message、日志输出、错误信息均使用中文
- **Commit 风格**：部分遵循 conventional commits（`refactor(plugin):`, `feat(...):`, `fix(...):`），中文描述为主
- **错误处理**：主体使用 `thiserror` 的 `LNErr` + `Result<T>` 别名；插件系统用 `Box<dyn std::error::Error>` 和 `String`
- **全局状态**：使用 `lazy_static!` + `tokio::sync::Mutex`（如 `GLOBAL_PLUGIN_MANAGER`, `GLOBAL_SENDER`）
- **异步运行时**：tokio (full features)，WebSocket 用 tokio-tungstenite
- **日志**：tracing + tracing-subscriber (env-filter)，通过自定义 `MakeWriter` 同时写入 stdout、全局缓冲区与按启动时刻命名的日志文件（`[logging].dir` / `max_bytes`）；行格式 `[HH:MM:SS.mmm] [E/W/I/D/T] 目标: 消息`，插件经 SDK 日志接口发布到 `luo9_log`，由 `plugin/log_bridge.rs` 并入同一管线；WebUI 日志页除内存缓冲外，可通过 `/api/logs/files` 与 `/api/logs/file` 回看该目录中的历史日志文件（只读文件末尾）

## WebUI

默认端口 27080，配置见 `[webui]` 段；示例配置用 `host = "127.0.0.1"`（仅本机可访问），省略 `[webui].host` 时代码缺省 `0.0.0.0`（所有网卡）；端口被占用时自动 +1 重试，最多 20 次，实际端口以启动日志输出的访问地址为准（日志按配置 host 原样打印）。多文件结构（`include_str!` 嵌入），可爱粉彩风格 + 动效。

### Token 鉴权

WebUI 支持 token 鉴权保护：

- **配置 token**：在 `[webui]` 段设置 `token = "your_token"`，该 token 永久有效
- **自动生成**：若未配置 token（默认为空），每次启动时自动生成随机 token
- **访问方式**：`http://host:port?token=xxxxx`
- **Cookie 持久化**：首次通过 URL 参数验证后，token 保存到 cookie，后续访问无需重复携带
- **启动日志**：启动时会输出完整访问地址（含 token）

示例输出：
```
INFO  WebUI 启动于 http://127.0.0.1:27080?token=a1b2c3d4e5f67890
```

### 重启与操作按钮状态

- 点击右上角「重启」后，前端展示重启进度并每秒轮询 `/api/status` 的 `instance_id`（每次 WebUI 启动生成的毫秒时间戳），旧实例退出期间连接失败自动重试，检测到新实例后自动刷新页面，无需手动 F5；60 秒超时则保留错误提示并恢复重启按钮
- `[webui].token` 为空时重启会生成新 token，轮询收到 401 后提示改用启动日志中的新访问地址
- 插件商店「安装中... / 更新中...」只作用于被点击的安装或更新按钮，失败或请求异常会恢复原按钮文案；确认弹窗按钮保持固定文案
- 右上角「更新」调用 `/api/host-update/check` 与 `/api/host-update/apply`：检查 GitHub Release 并下载当前平台二进制，校验大小与可执行文件魔数后暂存为 `<程序名>.new`，再复用重启流程应用；Linux 覆盖后 exec，Windows 把旧程序改名为 `.old`、换入新文件并拉起新进程（新进程启动延时 800ms 避开端口占用）。`src/self_update.rs` 负责校验/暂存/替换，`src/webui/host_update.rs` 负责发布筛选与下载接口；无新增配置项

### API 端点

| 端点 | 方法 | 功能 | 鉴权 |
|---|---|---|---|
| `/` | GET | 主页面（index.html） | 否 |
| `/style.css` | GET | 样式文件 | 否 |
| `/app.js` | GET | 前端脚本 | 否 |
| `/api/status` | GET | 运行时间、WebUI 实例标识、插件数量、插件目录 | 是 |
| `/api/plugins` | GET | 已安装插件列表（含 priority、block_enabled、active） | 是 |
| `/api/plugins/upload` | POST | 上传插件文件并立即加载（multipart；`.disabled` 只保存） | 是 |
| `/api/plugins/{name}` | DELETE | 删除插件文件 | 是 |
| `/api/plugins/{name}/enable` | POST | 启用已禁用的插件 | 是 |
| `/api/plugins/{name}/disable` | POST | 禁用插件（运行时退出 + 文件重命名） | 是 |
| `/api/plugins/{name}/reload` | POST | 热重载插件（禁用后重新启用） | 是 |
| `/api/plugins/stats` | GET | 各插件运行时统计（次数与耗时） | 是 |
| `/api/plugins/{name}/update` | POST | 更新插件到稳定版或指定测试版（`?version=`） | 是 |
| `/api/plugins/update-all` | POST | 一键更新全部已安装插件到最新稳定版 | 是 |
| `/api/plugins/{name}/beta-releases` | GET | 插件在 GitHub 上的预发布版本列表 | 是 |
| `/api/plugins/{name}/priority` | PUT | 设置插件优先级（JSON body: `{priority: N}`） | 是 |
| `/api/plugins/{name}/block` | PUT | 设置消息阻断开关（JSON body: `{block_enabled: bool}`） | 是 |
| `/api/plugins/install/{name}` | POST | 从注册表下载安装插件 | 是 |
| `/api/registry` | GET | 获取可用插件列表（含 tags、sdk_version） | 是 |
| `/api/logs` | GET | 增量获取日志（`?after=N`） | 是 |
| `/api/logs/files` | GET | 列出 `[logging].dir` 中的历史日志文件（含当前文件标记与大小） | 是 |
| `/api/logs/file` | GET | 回看历史日志文件末尾（`?name=&lines=`） | 是 |
| `/api/messages` | GET | 最近收到与发出的消息（`?after=N`） | 是 |
| `/api/tasks` | GET | 调度器中的定时任务列表（含 next_run 下次触发时间） | 是 |
| `/api/tasks/{name}/trigger` | POST | 立即触发一次定时任务 | 是 |
| `/api/tasks/{name}` | DELETE | 取消定时任务 | 是 |
| `/api/config/path` | GET | 当前使用的配置文件路径 | 是 |
| `/api/config` | GET | 获取当前配置（JSON 格式） | 是 |
| `/api/config` | PUT | 更新配置（JSON body 合并更新） | 是 |
| `/api/config/raw` | GET | 获取原始 TOML 配置文本 | 是 |
| `/api/config/raw` | PUT | 更新原始 TOML 配置文本 | 是 |
| `/api/download-progress` | GET | 下载进度 SSE 推送（Server-Sent Events） | 是 |
| `/api/mirrors` | GET | 镜像健康状态（可用镜像列表、延迟） | 是 |
| `/api/mirrors/select` | PUT | 手动指定镜像（JSON body: `{mirror, mirror_type}`，`mirror_type` 取 `raw`/`release`；`mirror` 传空串恢复自动选择，清空时仍需提供 `mirror_type`） | 是 |
| `/api/host-update/check` | GET | 检查宿主是否有新 Release（当前平台产物） | 是 |
| `/api/host-update/apply` | POST | 下载并暂存宿主更新（重启后生效） | 是 |
| `/api/restart` | POST | 请求进程重启 | 是 |
| `/api/restart-progress` | GET | 重启进度 SSE 推送 | 是 |

### 插件商店镜像

注册表获取、插件列表、测试版 API 与插件下载都支持镜像健康检查 + 自动最快来源：

- **分类型健康检查**：raw 镜像探测注册表 JSON 并校验正文可解析，release 镜像探测 GitHub 归档并校验 ZIP 魔数，按延迟排序
- **缓存可用镜像**：每 5 分钟刷新；单轮探测结果为空时保留上次可用列表，缓存为空时自动回退默认镜像列表
- **自动并行竞争**：注册表、测试版 API、插件列表与下载同时向当前可用镜像和 GitHub 直连发起请求，最先成功且正文校验通过的来源胜出，不再固定只等 GitHub 直连
- **下载自动选优**：下载前按各来源实测吞吐排序（成功来源按速度降序，失败来源降到未尝试来源之后，记录 10 分钟过期），健康检查顺序作为无历史记录的基准；同时只跑最快的 4 个来源，任一来源失败立刻由下一快来源补位，不再整批等待
- **失败日志聚合**：单个来源失败只写 trace 日志（debug 输出不再被逐一来源失败刷屏），全部来源都失败时输出一条中文 WARN 汇总；后台预加载拿不到注册表时只记 INFO
- **回退策略**：缓存已过期仍沿用上次排序并在后台刷新；自动模式在镜像后附加 GitHub 直连兜底，用户手动选定镜像时只尝试该镜像，不回退到其他镜像或直连
- **错误保留**：WebUI 进度面板保留失败记录直到用户手动关闭，后续成功进度不会自动收起含错误的面板
- **下载超时**：插件下载只限制建连超时与单次读取超时，不设置整个请求的总时长；持续有数据的慢镜像不会被掐断，卡死的来源仍会超时淘汰
- **所有 URL 均使用 HTTPS**

### 下载进度推送

插件下载支持实时进度推送（SSE）：

- **SSE 端点**：`/api/download-progress?token=xxxxx`
- **进度事件**：`DownloadProgress { plugin_name, status, message, progress, source }`；`source` 为空表示插件操作整体，非空表示某个并行来源
- **status 值**：`downloading`（下载中）、`success`（成功）、`error`（失败）；重启进度共用通道，使用 `restarting`
- **progress 范围**：0.0 - 1.0，`null` 表示不确定
- **前端显示**：右下角浮动面板按插件分组，每个并行来源单独一行显示进度条、主机和已下载大小；单来源失败不影响其他来源继续显示

## 技术债务

1. **测试覆盖不均**：宿主侧共 126 个单元测试（`src/` 下 `#[test]` / `#[tokio::test]` 统计），集中在 webui（58 个：tests.rs 32、tests_http.rs 18、logs.rs 3、upload.rs 3、host_update.rs 2，含历史日志文件名校验、列表排序与尾部读取、上传目标校验与落盘加载、状态响应实例标识、宿主 Release 筛选与通道过滤）、self_update（2 个，更新包魔数校验与暂存路径）、plugin/task（9 个，同名覆盖、按名取消、到期匹配、下次触发时间、日期修饰符与字段边界/范围步长校验）、plugin/loader（6 个，命名、失败原因与文件定位）、plugin/log_bridge（3 个，日志载荷解析与宿主格式重放）、message/napcat（5 个）、notice/napcat（2 个，字符串数字字段与戳一戳分类）、request/napcat（1 个）、event/napcat（1 个）、plugin/manager（5 个，存活巡检、加载失败记录、未加载插件禁用与重载路径）、message/history（4 个，摘要与增量游标）、connection/sender（4 个）、plugin/lifecycle（4 个，等待退出不持有管理器锁、超时结果明确、退出回调超时、无回调不等待）、plugin/sender（2 个）、plugin/runtime（2 个）、config（3 个）、connection/receiver（1 个）、plugin/bus（1 个）、plugin/dispatch（1 个）、plugin/version（1 个）、utils（9 个：logger 3、log_file 3、log_format 2、number 1）等；handler 仍无测试
2. **错误处理不统一**：三种模式并存——`LNErr`/`Box<dyn Error>`/`String`，应统一为 `LNErr`
3. **无 rustfmt/clippy 配置文件**：仓库已移除自动 CI 检查工作流（`.github/workflows/ci.yml`），保留 `.github/workflows/build.yml` 与 `.github/workflows/publish.yml` 用于 tag 构建与注册表发布；质量检查需本地手动执行 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`（当前基线全绿），也还没有 `rustfmt.toml` / `clippy.toml` 去固定细粒度规则

## FFI 接口约定

插件必须导出 `plugin_main` 函数：

```c
extern "C" fn plugin_main()  // 在独立线程中运行；panic 跨 C ABI 边界直接 abort，由 panic hook 记位置
extern "C" fn plugin_exit()  // 可选导出；宿主卸载前调用，未导出视为无需处理退出
```

`luo9_core` 暴露的核心 FFI 函数：

| 函数 | 用途 |
|---|---|
| `luo9_bus_init()` | 初始化总线单例 |
| `luo9_bus_subscribe(topic)` | 订阅 topic，返回 subscriber_id |
| `luo9_bus_unsubscribe(topic, sub_id)` | 取消订阅，唤醒阻塞线程（sentinel 机制） |
| `luo9_bus_publish(topic, payload)` | 广播消息给所有 subscriber |
| `luo9_bus_publish_to(topic, payload, ids, len)` | 定向推送消息给指定 subscriber |
| `luo9_bus_pop(topic, sub_id)` | 非阻塞取消息 |
| `luo9_bus_wait_pop(topic, sub_id)` | 阻塞取消息（dead subscriber 返回 sentinel） |
| `luo9_bus_free_string(ptr)` | 释放 bus 返回的字符串 |

命令解析（`luo9_command_*`）、版本（`luo9_version`）与插件初始化（`luo9_init_subscribers`）等其余 FFI 函数见 [FFI 接口规范](docs/sdk/ffi-interface.md)。

## 依赖关系

```
luo9_bot (宿主)
  └── luo9_sdk = "0.8.0-beta.6"（crates.io）  ← 提供 Bus、Bot、Command 与 NapCat 封装
        └── 链接 luo9_core（cdylib，仅依赖 libc）  ← FFI 实现层
```

Core 层极简：仅 `libc` 一个依赖。`serde`/`serde_json`/`libloading` 等业务依赖由宿主自行引入。

`luo9_sdk` 从 crates.io 依赖 `0.8.0-beta.6`（见 `Cargo.toml`）；SDK 与示例插件的源码在独立仓库，不在本仓库内。

## 多语言 SDK

| 语言 | SDK 仓库 | 插件样例 | 状态 |
|---|---|---|---|
| Rust | `luo9-bot/luo9_sdk_rust` | `luo9-bot/plugin-rust-example` | 完整（Bus + Command + Payload + Bot + Msg） |
| C++ | `luo9-bot/luo9_sdk_cpp` | `luo9-bot/plugin-cpp-example` | 完成（Bus + Command + Payload + Bot + CommandMatcher） |
| Python | `luo9-bot/luo9_sdk_python` | `luo9-bot/plugin-python-example` | 开发中（Bus + Command + Payload + Bot） |
| Java | `luo9-bot/luo9_sdk_java` | `luo9-bot/plugin-java-example` | 开发中 |
| Kotlin | `luo9-bot/luo9_sdk_kotlin` | `luo9-bot/plugin-kotlin-example` | 开发中 |
| Go | `luo9-bot/luo9_sdk_go` | `luo9-bot/plugin-go-example` | 开发中 |

所有 SDK 封装同一份 `luo9_core.dll` / `libluo9_core.so` 的 FFI 接口。插件样例均实现 `/echo`、`/task start`、`/task end` 指令。

宿主还内置 `quickjs-plugin` 运行时，可直接运行 JavaScript 插件（入口为全局 `plugin_main()`）；官方 SDK 仓库列表暂未为 JavaScript 单列条目。以上状态口径与 README 的「插件开发 SDK」表一致。

## OneBot v11 事件支持

本项目全量适配 Napcat OneBot v11 协议，支持以下事件类型：

### 消息事件 (PostType::Message / PostType::MessageSent)

`Message` 结构体字段（见 `src/message/napcat.rs`）：

| 字段 | 类型 | 说明 |
|---|---|---|
| `time` | u64 | 事件时间戳（秒） |
| `self_id` | u64 | 机器人 QQ 号 |
| `post_type` | String | 原始 `post_type`（`message` / `message_sent` 等） |
| `message_type` | MsgType | `Private` / `Group` / `Other` |
| `sub_type` | SubType | 子类型（见下方 SubType 完整列表） |
| `message_id` | u64 | 消息 ID |
| `message_seq` | Option<u64> | 消息序列号 |
| `real_id` | Option<u64> | 真实消息 ID |
| `real_seq` | Option<String> | 真实序列号 |
| `user_id` | u64 | 发送者 QQ 号 |
| `group_id` | Option<u64> | 群号（群消息时存在） |
| `message` | String | CQ 码原文（由 `segments` 重新拼出，或直接取字符串消息） |
| `font` | u32 | 字体 |
| `sender` | Sender | 发送者信息（含 user_id、nickname、card、sex、age、area、level、role、title） |
| `anonymous` | Option<Anonymous> | 匿名信息（id、name、flag） |
| `message_format` | String | 消息格式（array/string） |
| `segments` | Vec<Segment> | 结构化消息段（`type` + `data`），未知段类型与参数原样保留 |
| `signed_message_id` | Option<i64> | 有符号原始消息 ID（保留负数 ID） |
| `target_id` | Option<u64> | 目标 QQ 号（发送对象等） |
| `raw_event` | serde_json::Value | 完整原始事件（含 `message` 数组原文与未建模字段） |

> 结构体没有 `raw_message` 字段：CQ 原文在 `message`，协议原始的 `raw_message` 保留在 `raw_event.raw_message`，原始 `message` 数组保留在 `raw_event.message`。

### 通知事件 (PostType::Notice)

| NoticeType | 触发场景 | 关键字段 |
|---|---|---|
| `FriendAdd` | 好友添加 | `user_id` |
| `FriendRecall` | 好友消息撤回 | `user_id`, `message_id` |
| `FriendPoke` | 好友戳一戳 | `user_id`, `target_id` |
| `GroupAdmin` | 群管理员变动 | `group_id`, `user_id`, `sub_type`(Set/Unset) |
| `GroupBan` | 群禁言 | `group_id`, `user_id`, `operator_id`, `duration`, `sub_type`(Ban/LiftBan) |
| `GroupIncrease` | 群成员增加 | `group_id`, `user_id`, `operator_id`, `sub_type`(Approve/Invite) |
| `GroupDecrease` | 群成员减少 | `group_id`, `user_id`, `operator_id`, `sub_type`(Leave/Kick/KickMe) |
| `GroupCard` | 群名片修改 | `group_id`, `user_id`, `card_new`, `card_old` |
| `GroupRecall` | 群消息撤回 | `group_id`, `user_id`, `operator_id`, `message_id` |
| `GroupUpload` | 群文件上传 | `group_id`, `user_id`, `file`(FileInfo) |
| `GroupTitle` | 群头衔变更 | `group_id`, `user_id`, `title` |
| `Honor` | 群荣誉变更 | `group_id`, `user_id`, `honor_type`(Talkative/Performer/Emotion) |
| `Essence` | 精华消息 | `group_id`, `user_id`, `message_id` |
| `Poke` | 戳一戳（群内） | `group_id`, `user_id`, `target_id` |
| `LuckyKing` | 运气王 | `group_id`, `user_id`, `target_id` |
| `GroupMsgEmojiLike` | 表情回应（NapCat扩展） | `group_id`, `user_id`, `message_id` |
| `Notify` | 其他通知 | 根据 `sub_type` 区分 |

### 请求事件 (PostType::Request)

| RequestType | 字段 | 说明 |
|---|---|---|
| `Friend` | `user_id`, `comment`, `flag` | 好友请求 |
| `Group` | `group_id`, `user_id`, `comment`, `flag`, `sub_type`(Add/Invite) | 群请求 |

### 元事件 (PostType::MetaEvent)

| MetaEventType | 字段 | 说明 |
|---|---|---|
| `Lifecycle` | `sub_type`(Enable/Disable/Connect) | 生命周期事件 |
| `Heartbeat` | `status`(online, good), `interval` | 心跳事件 |

### SubType 完整列表

**Lifecycle**: Enable, Disable, Connect
**Message**: Friend, GroupTemp, GroupSelf, Other, Normal, Anonymous, Notice
**Notice 管理**: Set, Unset
**Notice 禁言**: Ban, LiftBan, Unban
**Notice 成员**: Leave, Kick, KickMe, Approve, Invite, Add
**Notice 互动**: Poke, LuckyKing
**Notice 荣誉**: Talkative, Performer, Emotion, Honor
**Notice 其他**: InputStatus, Title, ProfileLike
**其他/扩展**: GroupName, GrayTip, Disband
**兜底**: None（未知或缺失的子类型）

以上共 34 个变体；`SubType` 为手写 serde，序列化为小写/下划线字符串，无法识别的值反序列化为 `None`。
