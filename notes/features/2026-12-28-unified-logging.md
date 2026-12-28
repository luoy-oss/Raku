# 2026-12-28 · 统一日志系统：插件日志经 SDK 统一接口接入宿主日志管线

## 一、三个候选切片

### 候选 A：统一日志通道 `luo9_log` + SDK 日志接口 + 插件转发层（本次选中）

- **用户可见行为**：插件通过 SDK 新增的 `luo9_sdk::log` 接口（或已有 tracing 的转发层）输出日志后，宿主控制台与 WebUI「日志」页会像本体日志一样显示同一格式的行：`时间 级别 目标: [来源模块] 消息`。`plugin_ai_chat` 现有的 tracing 日志自动同步到宿主，排查问题不必再分别翻插件日志文件与宿主 WebUI。日志级别仍由宿主 `[logging].level` 统一过滤，WebUI 日志游标、自动刷新、复制全部沿用现有链路。
- **涉及文件**：SDK 新增 `src/log.rs` 并导出（`luo9_sdk_rust`）；宿主 `src/plugin/bus.rs`、新增 `src/plugin/log_bridge.rs`、`src/plugin/mod.rs` 接入后台接收器，文档同步 `CLAUDE.md` / `README.md` / `PLUGIN_GUIDE.md` / `docs/`；插件 `plugin_ai_chat/src/logging.rs` 新增转发层并在日志订阅中挂载。
- **配置项变化**：无。不新增配置段或字段，`config/example.toml` 与 WebUI 配置页不改；不新增 feature flag 与依赖。
- **预计改动量**：宿主约 150 行（含单测），SDK 约 130 行（含单测与文档），插件约 110 行（含单测）。
- **风险**：低到中。插件日志走总线广播与宿主 tracing，可能增加少量锁竞争；转发层只监听插件线程自己的 tracing，不会把宿主的日志再发回宿主形成回环；坏载荷只记 debug，不会刷屏；发布失败静默忽略，日志不会反向导致插件失败。

### 候选 B：宿主日志结构化解析与 WebUI 按级别筛选

- **用户可见行为**：`/api/logs` 返回 `seq` 之外的 `level` / `target` / `message` 结构化字段，WebUI 日志页可按级别筛选与着色。
- **涉及文件**：`src/utils/logger.rs`、`src/webui/config_api.rs`、`src/webui/app.js`、`src/webui/index.html`。
- **配置项变化**：无。
- **预计改动量**：约 250 行。
- **风险**：中。需要解析 tracing 文本格式并兼容历史半行，改 WebUI 单文件脚本；但它只改善读日志体验，不解决「插件日志与本体日志各写各的」这一方向核心缺口，因此先不做。

### 候选 C：`luo9_core` 新增 `luo9_log_write` FFI 函数

- **用户可见行为**：插件通过新的 C 级日志函数直接写入宿主日志器。
- **涉及文件**：`luo9_core` 仓库（不在本工作区）与所有语言 SDK 绑定。
- **配置项变化**：无。
- **预计改动量**：跨仓库 FFI 变更，本工作区无法编译验证 `luo9_core`。
- **风险**：高。需要修改并发布 `luo9_core.dll`，且破坏旧核心库兼容；现有总线已经能承载 `luo9_log` topic，无需新增 FFI 符号，因此先不做。

## 二、选型结论

现有实现已覆盖：宿主 tracing + 全局日志环形缓冲 + WebUI 日志页（`src/utils/logger.rs`、`src/webui/config_api.rs`）；`plugin_ai_chat` 自己的 tracing 文件/控制台管线（`src/logging.rs`）与管理台日志页；SDK 只有 Bus/Command/Payload/NapCat 等模块，**没有任何日志接口**，宿主也没有把插件日志并入自身日志链路的通道。

选 **候选 A**：补齐「SDK 统一日志接口 → `luo9_log` 结构化日志 topic → 宿主日志桥 → 现有控制台/WebUI 日志缓冲」这条垂直链路，并让 `plugin_ai_chat` 现有的 tracing 日志透明接入；不改 FFI 符号、不改插件生命周期/分发优先级，一套实现即可在一轮内完整验收。

## 三、设计

### 目标

1. SDK 提供统一的 Rust 日志接口：`luo9_sdk::log` 模块与 `log_trace!` / `log_debug!` / `log_info!` / `log_warn!` / `log_error!` 宏；
2. 插件与宿主日志共用同一套结构：`{"level":"info|debug|warn|error|trace","source":"模块路径","message":"文本"}`，宿主统一按 tracing 格式输出到控制台并进入 WebUI 日志缓冲；
3. `plugin_ai_chat` 保持现有 tracing 调用与文件日志不变，仅加一层转发，把插件线程日志同步到宿主；
4. 不新增配置、不改 FFI 符号、不引入新依赖、不破坏未使用新日志接口的插件。

### 线协议（`luo9_log`）

插件向 topic `luo9_log` 发布一条 JSON（`Bus::publish` 广播，宿主后台接收器订阅）：

```json
{"level":"warn","source":"plugin_ai_chat::conversation::handler","message":"历史写入失败"}
```

- `level` 只接受 `trace` / `debug` / `info` / `warn` / `error`（大小写不敏感由实现解析，SDK 输出小写）；
- `source` 为来源模块路径（SDK 宏取调用点 `module_path!()`，插件转发层取 tracing target），空字符串视为无效载荷；
- `message` 为日志正文；
- 宿主解析失败或级别未知时只记一条 debug，不进入正常日志行，避免坏插件刷屏。

### 宿主转发格式

宿主用 `tracing` 在 `target = "plugin"` 上重放日志，消息前缀 `[source] `，输出与本体日志同构：

```text
[05:10:27.123] [W] plugin: [plugin_ai_chat::conversation] 历史写入失败
```

### 涉及模块

| 仓库/模块 | 改动 |
|---|---|
| `luo9_sdk_rust/src/log.rs`（新增） | `TOPIC_LOG`、`LogLevel`、`LogRecord`、`emit` 与五个级别函数、五个日志宏；只依赖已有 `serde`/`serde_json` 与 `Bus` |
| `luo9_sdk_rust/src/lib.rs` | 导出 `pub mod log;` |
| `luo9_bot/src/plugin/bus.rs` | 新增 `TOPIC_LOG` 常量 |
| `luo9_bot/src/plugin/log_bridge.rs`（新增） | 解析 `luo9_log` 载荷、校验级别/来源、按级别转发到 tracing；`start()` 返回 `TopicReceiver` |
| `luo9_bot/src/plugin/mod.rs` | 注册 `log_bridge` 模块，在 `start_background_tasks` 中启动接收器，先于插件加载 |
| `luo9_bot` 文档 | `CLAUDE.md` 总线 topic 表、`docs/sdk/bus.md`、`docs/sdk/index.md`、`docs/guide/plugin-system.md`、`docs/sdk/rust/api.md`、`PLUGIN_GUIDE.md`、`README.md` |
| `plugin_ai_chat/src/logging.rs` | 新增 `ForwardLayer`（实现 `tracing_subscriber::Layer`），在 `build()` 的订阅栈中挂载；不改变文件/控制台层与配置 |

### 兼容性与边界

- 不新增 FFI 函数：复用既有 `luo9_bus_subscribe` / `luo9_bus_wait_pop` / `luo9_bus_publish`；
- 不新增预分配 subscriber：日志接收器是宿主自己的独立订阅，插件不需要知道日志 topic 的 subscriber ID；
- SDK 日志发布失败（总线未初始化等）静默忽略，日志不能反向影响插件；
- 插件转发层只在插件线程的 tracing 订阅里生效，不接触宿主全局 dispatcher；插件原有 `ai_chat.log` 文件日志保留；
- 宿主 `[logging].level` 继续作为统一过滤级别：插件 debug 在宿主 info 配置下不会进入控制台/WebUI。

## 四、验收标准

1. `cargo check --all-targets`（宿主、插件、SDK）通过；
2. `cargo test`（宿主、插件、SDK）通过：覆盖 SDK 记录序列化与真实总线发布、宿主载荷解析/转发格式/无效载荷处理、插件转发层生成线协议并发布到 `luo9_log`；
3. 联调：临时插件 DLL 使用 SDK `log_info!` → 宿主实际启动并加载 → 宿主控制台/日志缓冲出现 `plugin: [来源] 消息`；
4. `cd docs && npm run docs:build` 通过；
5. 不新增配置字段，旧配置/旧插件可直接运行；`git status` / `git diff --stat` 每仓库只包含本轮文件。

## 五、刻意不做

- 不做候选 B 的 WebUI 结构化解析与级别筛选：本轮先打通日志来源统一链路，页面结构化筛选留待后续。
- 不做候选 C 的 `luo9_core` 新 FFI 符号：当前总线已足够，避免跨仓库核心库发布风险。
- 不改 `plugin_ai_chat` 的日志文件布局、管理台 `/api/logs` 与配置项：插件自有的文件日志继续保留。
- 不做 Python/Java/QuickJS SDK 的日志绑定：本轮只交付 Rust SDK 接口与宿主协议，其他语言后续按同一线协议接入。

## 六、实施后记

### 实际改动

| 仓库 / 文件 | 改动量 | 说明 |
|---|---|---|
| `luo9_sdk_rust/src/log.rs`（新增） | 约 200 行（含 4 个单测） | `TOPIC_LOG`、`LogLevel`、`LogRecord`、`emit` 与五级函数、`log_trace!` 等宏；发布失败静默忽略 |
| `luo9_sdk_rust/src/lib.rs` | +1 | 导出 `pub mod log;` |
| `luo9_sdk_rust/README.md` / `README-CN.md` | +30 行 | 说明统一日志用法、线协议与模块表 |
| `luo9_bot/src/plugin/bus.rs` | +1 | 新增 `TOPIC_LOG = "luo9_log"` |
| `luo9_bot/src/plugin/log_bridge.rs`（新增） | 约 200 行（含 3 个单测） | 解析校验载荷，按级别重放到 `target = "plugin"` 的 tracing 输出 |
| `luo9_bot/src/plugin/mod.rs` | +6 | 注册模块并在 `start_background_tasks` 中启动日志接收器（先于插件加载） |
| `luo9_bot` 文档 | 约 45 行 | `CLAUDE.md` 总线 topic/模块/日志说明与测试数，`README.md`、`PLUGIN_GUIDE.md`、`docs/sdk/` 与 `docs/guide/` 同步 |
| `plugin_ai_chat/src/log_forward.rs`（新增） | 约 137 行（含 1 个单测） | `ForwardLayer` 把插件 tracing 事件（含字段）整理为统一线协议并发布到 `luo9_log` |
| `plugin_ai_chat/src/lib.rs`、`src/logging.rs` | +2 | 声明模块并在插件订阅栈挂载转发层 |

### 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets`（宿主） | 通过（仅链接器 `linker_messages` 提示，无代码 warning） |
| `cargo test --lib`（宿主） | 97 passed；新增 `plugin::log_bridge` 3 个测试 |
| `cargo test --lib`（SDK） | 21 passed；新增 `log` 4 个测试（含真实总线发布与宏来源） |
| `cargo check --all-targets`（插件） | 通过 |
| `cargo test --lib log_forward`（插件） | 1 passed：tracing 事件经转发层发布到 `luo9_log` 且字段/级别/来源正确 |
| `cargo test --lib logging`（插件） | 3 passed：原有线程日志订阅行为不变 |
| 联调（临时原生插件 DLL 使用 SDK `log::info` / `log_warn!` → 宿主启动加载） | 通过：宿主控制台按 `时间 级别 plugin: [来源] 消息` 输出 `[integration_plugin::联调] 统一日志联调开始` 与 `[integration_log_plugin] 统一日志联调宏 N` |
| `cd docs && npm run docs:build` | 通过（8.09s） |
| `rustfmt --check`（本轮新增 Rust 文件） | 通过；插件 `src/logging.rs` 其余行存在仓库既有格式差异，未顺手改动无关行 |

### 已知取舍

- `plugin_ai_chat` 的转发层直接按 SDK 约定线协议向 `luo9_log` 发布 JSON：插件 `Cargo.toml` 固定依赖 crates.io 的 `luo9_sdk 0.8.0-beta.4`（尚未包含新 `log` 模块），不把未发布 SDK 的 path 依赖写进插件清单；SDK 发布后可直接换用 `luo9_sdk::log`。
- 宿主按固定 `target = "plugin"` 重放并在消息前保留 `[来源模块]`，因为 tracing 的 target 必须是静态字符串；时间、级别、缓冲和过滤与本体共用同一条管线。
- 未在 `plugin_ai_chat` 进程中真实加载其 DLL 做端到端：插件侧用转发层单测覆盖 `tracing → Bus`，宿主侧用临时 SDK 插件 DLL 真实加载覆盖 `SDK → Bus → 宿主 tracing`，两段共享同一线协议。
- 无效日志载荷在宿主只记 debug，避免坏插件刷屏；插件发布失败静默忽略，日志不反向影响业务。

### 刻意没做

- 不做 WebUI 日志结构化解析与按级别筛选（候选 B）；
- 不在 `luo9_core` 新增日志 FFI 函数（候选 C）；
- 不修改 `plugin_ai_chat` 的日志文件格式、保留策略、管理台 `/api/logs` 或配置项；
- 不提供 Python/Java/QuickJS SDK 的日志绑定，后续可按 `luo9_log` 线协议接入。

## 七、后续修订：按参考 `log.c` 对齐日志文件命名与精简行格式

反馈：行内的 `2026-12-28` 这类日期信息可以不要，日期应体现在日志文件自身的名称里。
参考 `nc/code/src/log/log.c` 取长补短后的调整：

1. **行格式**：统一为 `[HH:MM:SS.mmm] [E/W/I/D/T] 目标: 消息`（本地时间只保留时分秒毫秒，级别用单字母标签）；控制台按级别着色，非终端输出自动去掉 ANSI；内存缓冲与日志文件保存去色纯文本；WebUI 的日志级别筛选同步适配单字母标签。
2. **日志文件命名**：宿主新增日志落盘（`src/utils/log_file.rs`、`src/utils/log_format.rs`，重写 `src/utils/logger.rs` 接入）。启动时在 `[logging].dir` 下创建 `luo9-YYYYMMDD-HHMMSS-<epoch_ms>.log`，日期时间只体现在文件名里；启动日志打印实际文件路径。
3. **落盘可靠性（取自 `log.c`）**：逐行直写，半行缓冲拼接；文件被现场删除/挪走时自动重建；超过 `[logging].max_bytes` 后轮转为 `.1` 并新建同名文件继续写（改名失败则继续追加，宁超限不丢旧内容）；创建/打开失败只向 stderr 提示一次并降级为控制台与 WebUI 缓冲，不影响主流程。
4. **配置同步**：`[logging]` 新增 `dir`（默认 `logs`）与 `max_bytes`（默认 `33554432`，`0` 表示不轮转），均带 serde 缺省值兼容旧配置；同步 `config/example.toml`、WebUI 配置表单（`src/webui/index.html` / `src/webui/app.js`）与配置/WebUI/插件指南文档；`.gitignore` 忽略 `logs/`。
5. **刻意未照搬**：参考里的无锁 MPSC 队列与丢弃计数面向高频嵌入式写入，宿主现有 tracing 同步写规模不同，本轮不引入；插件自有 `ai_chat.log` 文件格式与管理台不变，宿主统一日志文件同时收录插件经 `luo9_log` 转发的日志。

### 后续修订验收结果

| 命令 / 场景 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，无代码 warning |
| `cargo test --lib` | 102 passed；新增 `config::logging_config_tests` 1、`utils::log_file` 2、`utils::log_format` 2 |
| 联调（临时 SDK 插件 → 宿主） | 控制台、日志文件与 `/api/logs` 均为 `[14:05:41.433] [I] plugin: [integration_plugin::联调] 统一日志联调开始` 等新格式，行内无日期 |
| 联调日志文件 | `target/integration_logs2/luo9-20261228-140540-1798437940415.log`，文件名携带日期时间与毫秒，内容为去色纯文本 |
| `cd docs && npm run docs:build` | 通过 |

### 后续修订刻意没做

- 不采用 `log.c` 的无锁 MPSC 队列、丢弃计数与 `date_dir` 日期子目录；
- 不修改 `plugin_ai_chat` 自己的 `ai_chat.log` 文件命名/行格式与管理台日志页；
- 不新增 `console` 开关或环境变量覆盖，继续沿用现有 `[logging].level` 与 stdout/WebUI/文件三路输出。
