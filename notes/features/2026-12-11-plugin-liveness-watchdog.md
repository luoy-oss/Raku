# 2026-12-11 插件存活巡检（线程退出后自动摘出分发链路）

## 方向判定

本日是「功能拓展」轮次。上一轮（`c2aa8fc`）刚把 cron 调度器变成 WebUI 可见状态，
说明仓库缺的不是新协议，而是**运行时状态的可观测性与一致性**。本轮顺着这条线往下查，
发现一个更严重的一致性问题：插件死了，宿主不知道。

证据链：

1. `src/plugin/native_runtime.rs:186-193`：`plugin_main` 被 `catch_unwind` 包住，
   panic 只打一行 `error!` 就返回，线程随之结束——宿主没有任何回调。
2. `src/plugin/handle.rs:39` 的 `is_alive()` 与 `PluginRuntime::is_alive`（`runtime.rs:15`）
   全仓库**没有任何调用方**，四个运行时的实现是死代码。
3. `src/plugin/manager.rs:287-306` 的分发列表只按 `handle.active` 过滤，而 `active`
   只在 `disable_plugin`（`manager.rs:136-183`）里被写成 false。
4. `src/plugin/dispatch.rs:80-110`：每条消息都按列表 `publish_to` 到 subscriber，
   并在 `entry.block_enabled` 处截断后续插件。
5. `src/webui/app.js:261`：WebUI 的运行状态徽章直接读 `p.active`，于是死插件显示「运行中」。

连锁后果：插件崩溃后，宿主继续把消息投进它那个没人消费的无界队列（内存上涨）；
若该插件开着阻断，后面所有插件再也收不到消息，机器人「装死」且没有新日志。

## 候选切片

### 候选 A：插件存活巡检（选中）

- 用户可见行为：
  1. 插件线程退出（`plugin_main` 返回或 panic）后 5 秒内，WebUI「已安装」页的徽章从
     「运行中」变成「⚠ 未运行」，鼠标悬停提示「线程已退出或加载失败，可点重载再试」。
  2. 系统日志出现一行警告，点名退出的插件，并说明已摘出分发链路。
  3. 该插件不再收到任何消息，也不再阻断后续插件；点「重载」即可拉起新实例。
- 涉及文件：新增 `src/plugin/watchdog.rs`；`src/plugin/manager.rs`（`reap_dead_plugins` + 单测）；
  `src/plugin/mod.rs`（后台任务登记与停止）；`src/plugin/dispatch.rs`（测试串行锁）；
  `src/webui/app.js`、`src/webui/style.css`（徽章）。
- 配置项变化：无。巡检间隔是模块内常量（5 秒），不新增配置段，也不改 `config/example.toml`
  与配置页——这一轮刻意不引入需要维护的新字段。
- 预计改动量：后端约 190 行（含单测），前端约 12 行，文档约 80 行。
- 风险：中。核心风险是误判——把还在启动的插件当成死的。四个运行时的 `is_alive()` 都只看
  「线程句柄是否结束」，而 `start()` 在返回前就填好了线程句柄，因此不存在「没起来就判死」的窗口。

### 候选 B：优雅退出（Ctrl-C / SIGTERM → shutdown）

- 用户可见行为：终端 Ctrl-C 或系统 SIGTERM 时，日志打印「正在释放资源」，插件按禁用契约
  依次退出，而不是被进程直接掐断。
- 涉及文件：`src/main.rs`、可能 `src/lib.rs`。
- 配置项变化：无。
- 风险：中。要处理 Windows 控制台信号与 axum 服务的退出顺序（`axum::serve` 没有优雅停机句柄，
  要么 abort 任务要么等待），且用户可见收益只在退出那几秒。**本轮不做**：它不改变任何稳态能力，
  而候选 A 修的是稳态下的错误行为。

### 候选 C：插件加载失败原因可见

- 用户可见行为：WebUI 对「文件在但没加载」的插件显示失败原因（缺 `plugin_main`、
  动态库加载失败、feature 未编译）。
- 涉及文件：`src/plugin/loader.rs`（`load_all` 目前把失败项丢了，只打日志）、
  `src/plugin/manager.rs`、`src/webui/plugins.rs`。
- 风险：中低，但需要把 `load_all` 的返回类型从「成功项」扩成「成功 + 失败」，
  并新增一个 API 字段。**本轮不做**：A 落地后，加载失败的插件同样表现为
  「ⓘ 未运行」，已经能指路到「重载 / 看日志」；单独做失败原因表，收益主要是文案精确，
  下一轮再做更划算。

## 目标

让「插件线程是否真的在跑」成为宿主的一等状态：线程退出后自动取消订阅、移出优先级分发列表、
在日志点名，并让 WebUI 显示真实运行状态；恢复手段沿用已有的「重载」。

## 用户可见行为

1. 插件线程退出后 ≤5 秒，WebUI「已安装」页徽章变为「⚠ 未运行」，悬停有中文说明。
2. 日志出现 `[watchdog] 以下插件线程已退出，已摘出分发链路: <名字>（可在 WebUI 里重载）`。
3. 死插件不再收到消息（其队列不再增长），其 `block_enabled` 不再截断后续插件。
4. 点「重载」后插件以新线程重新加载，徽章回到「运行中」；文件从未被改名，插件代码零修改。

## 配置项

无新增。巡检固定 5 秒（`watchdog::CHECK_INTERVAL`），不写入 `config/example.toml`，
配置页也不需要新控件。`[plugins] enabled = false` 时插件系统不启动，巡检也不启动。

## 涉及模块

- `src/plugin/watchdog.rs`（新增）：`start()` 周期任务、`check_once()` 单次对账。
- `src/plugin/manager.rs`：`PluginManager::reap_dead_plugins()` —— 唯一的状态迁移入口，
  取消订阅、标记 inactive、重建分发列表，返回被摘除的名字；配套两个单测。
- `src/plugin/mod.rs`：把巡检句柄登记进 `BackgroundTasks`，重启/退出时统一 abort。
- `src/plugin/dispatch.rs`：新增测试串行锁，避免管理层测试改写全局分发列表时与分发测试互相踩踏。
- `src/webui/app.js` / `style.css`：三态徽章（运行中 / ⚠ 未运行 / 已停止）。
- 文档：`CLAUDE.md`、`README.md`、`PLUGIN_GUIDE.md`、`docs/guide/plugin-system.md`、`docs/api/webui.md`。

## 语义决定

- **保持句柄、只翻 `active`**：不把死插件从 `handles` 里删掉。这样「重载」仍能从句柄取到文件路径，
  `enable_plugin` 的「已有同名 active」判断也不会挡住恢复。
- **不自动重启**：崩溃循环比插件退出更难排查，自动重启会把它藏起来。诊断与恢复都交给人和 WebUI。
- **取消订阅而不是只改标志位**：只改 `active` 能停掉分发，但插件队列里的历史消息仍占内存；
  取消订阅让 bus 把该 subscriber 标记为 dead，符合既有的禁用契约。
- **巡检在上层做，不进分发热路径**：分发每收一条消息都要读无锁列表，不能为巡检加锁或加判断。
- **「⚠ 未运行」而不是「已崩溃」**：加载失败（缺 `plugin_main`、feature 未编译）与线程退出在
  宿主看来都是「文件在、运行时不在」，徽章只描述事实，原因去日志里查。

## 验收标准

1. `cargo check --all-targets` 通过，0 warning。
2. `cargo test` 全绿；新增 2 个单测：死插件被摘除且不在分发列表里、重跑不再报告；
   一死一活时只摘死的那一个。
3. `cargo clippy --all-targets` 无新增警告。
4. `grep -rn "reap_dead_plugins" src` 只出现在 `manager.rs`（定义 + 测试）与 `watchdog.rs`。
5. `cd docs && npm run docs:build` 通过。
6. `git status` 只包含本轮文件；commit message 用中文。

---

## 实施记录

- **新增模块** `src/plugin/watchdog.rs`：`start()` 起一个 5 秒周期的 tokio 任务，
  错过 tick 时顺延（`MissedTickBehavior::Delay`）而不是补跑；`check_once()` 暴露单次对账，
  供测试与将来的自检入口使用。
- **状态迁移**收敛在 `PluginManager::reap_dead_plugins()` 一个函数里：取消订阅 → 标记 inactive →
  重建分发列表。读侧（`get_dispatch_list`）本来只认 `handle.active`，所以分发路径一行没改。
- **后台任务管理**：`plugin::BackgroundTasks` 增加 `watchdog` 字段，`start_background_tasks()`
  会先 abort 上一轮的巡检再起新的，`shutdown_background()` 一并停止——与总线接收器、cron 调度器
  同一套生命周期，进程内重启不会留下第二份巡检。
- **WebUI**：`app.js` 新增 `runStateBadge()`，三态徽章；`style.css` 补 `.badge-warn`（琥珀色）。
  `enabled && !active` 才显示「⚠ 未运行」，人为禁用会把文件改名成 `.disabled`（`enabled = false`），
  所以两种状态不会混。
- **测试串行**：`dispatch.rs` 里新增 `DISPATCH_TEST_LOCK`。分发列表是进程级全局静态，
  管理层的两个新测试会调 `update_dispatch_list`，与既有的分发测试并行跑会互相覆盖。
- **文档**：CLAUDE.md（设计决策 10、生命周期第 5 步、模块树、技术债务测试数）、README、PLUGIN_GUIDE
  （生命周期表 + WebUI 徽章说明）、docs/guide/plugin-system.md（新增「插件存活巡检」一节）、
  docs/api/webui.md（`active` 与 `enabled` 的语义）。

## 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，0 warning |
| `cargo test` | 48 passed（新增 `plugin::manager::tests::*` 2 个：死插件摘除且只报告一次、一死一活只摘死的） |
| `cargo clippy --all-targets` | 0 warning |
| `node --check src/webui/app.js` | 通过（前端脚本语法） |
| `cd docs && npm run docs:build` | 构建成功（10.00s） |
| `git status` | 仅本轮 10 个改动文件 + 新增 `src/plugin/watchdog.rs` |

## 改动量说明

代码 + 测试 244 行（`manager.rs` 150、`mod.rs` 32、`watchdog.rs` 68、`dispatch.rs` 8、
`app.js` 11、`style.css` 7，含删除的 9 行），文档 42 行，合计约 285 行，未超 400 行指导线。

## 刻意不做

- **不自动重启插件**：崩溃循环会把「插件退出」变成更难排查的「宿主疯狂 dlopen」。诊断与恢复交给人，
  WebUI 的「重载」已经是一键操作。
- **不把巡检间隔做成配置项**：多一个字段就要同步 `config/example.toml`、配置页表单与文档，
  而 5 秒的固定值对所有部署都够用。真要调，改常量比加配置简单。
- **不在分发热路径上探测存活**：每条消息都去问 `is_alive()` 会破坏「分发只读一次无锁列表」的设计，
  巡检放在 5 秒周期任务里做。
- **不做插件加载失败原因表**（本轮候选 C）：它与「⚠ 未运行」高度重叠，单独做是一张纯文案表。
