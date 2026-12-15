# 2026-12-15 · 插件商店更新不再卡住已安装列表（停止等待移出管理器锁）

## 一、三个候选切片

### 候选 A：插件换版等待退出时不再持有管理器锁（本次选中）

- **用户可见行为**：在插件商店点「更新」或「一键更新」时，即使某个插件线程迟迟不退出，更新最多等待 5 秒就返回明确错误，旧插件文件与版本记录保持不变；等待期间刷新页面，「已安装」列表仍能正常显示，不会因为管理器锁被占住而消失。插件在等待开始时立即停止接收消息并从分发列表摘除。
- **涉及文件**：`src/plugin/manager.rs`（拆分停止的两阶段状态变更）、新增 `src/plugin/lifecycle.rs`（串行换版事务、在锁外等待退出、有界超时）、`src/plugin/mod.rs`、`src/webui/update.rs`、`src/webui/registry.rs`、`src/webui/plugins.rs`、`src/lib.rs`、`src/plugin/runtime.rs` 相关测试、`notes/features/2026-12-15-plugin-update-lifecycle.md`。
- **配置项变化**：无。超时是宿主内部常量（普通禁用 500ms、替换/删除前强制停止 5s），不新增配置段，不改 `config/example.toml` 与 WebUI 配置页。
- **预计改动量**：生产代码约 180-220 行，单测约 80 行，文档约 35 行。
- **风险**：中。停止等待不再持有 `GLOBAL_PLUGIN_MANAGER` 锁后，需要一条显式的生命周期事务锁保证「停止→替换文件→重新加载」不与另一个启停/换版操作交叉；插件代码零修改。

### 候选 B：插件列表接口在管理器锁被占用时返回最近一次快照

- **用户可见行为**：即使后台正在执行耗时的插件操作，刷新「已安装」页也能看到上一次的插件列表，而不是空白或一直转圈。
- **涉及文件**：`src/webui/plugins.rs`、`src/webui/mod.rs`、单测。
- **配置项变化**：无。
- **预计改动量**：约 70-100 行。
- **风险**：低，但只是把挂起表现盖住：更新请求本身仍会永久卡住，旧问题依然存在，且快照可能短暂显示过期的 `active` 状态。按流水线要求不选打补丁方案。

### 候选 C：前端刷新插件列表失败时保留上次列表并提示错误

- **用户可见行为**：`GET /api/plugins` 请求失败时，页面不清空已有列表，只显示一条错误提示。
- **涉及文件**：`src/webui/app.js`、`src/webui/style.css`、`src/webui/index.html`。
- **配置项变化**：无。
- **预计改动量**：约 60-90 行。
- **风险**：低，但同样不解决更新请求卡住的根因，只改善表现；本轮优先修复后端生命周期。

## 二、选型结论

选 **候选 A**。现有 `update.rs` 已完成「先完整下载、再禁用、原子替换」的改造，但 `disable_plugin(name, true)` 仍在持有 `GLOBAL_PLUGIN_MANAGER` 锁时无限期等待插件线程退出，`api_plugins` 和 `api_plugin_stats` 又要抢同一把锁，页面刷新因此拿不到列表。本次不复刻下载与原子替换，只补「停止等待不占管理器锁 + 有界超时」这个未覆盖点，并把它做成所有启停/换版路径共用的生命周期事务。

候选 B、C 先不做：它们只改变表现，不能阻止更新请求永久挂起，也不能保证超时后旧插件文件不被破坏。

## 三、设计

### 目标

把插件停止拆成「管理器内摘出」与「管理器外等待」两段：管理器锁只保护状态变更，等待插件线程退出在阻塞线程池里执行且有上限；通过独立的生命周期事务锁串行化启停/换版，保证等待期间刷新 WebUI 不受影响，超时后文件替换流程安全中止。

### 用户可见行为

1. 插件商店更新或一键更新时，插件先从分发列表摘除并标记为未运行，随后在管理器锁之外等待线程退出；等待期间「已安装」页可以正常刷新出完整列表。
2. 普通禁用最多等 500ms；替换、删除、重载前的强制停止最多等 5s。超时不会继续替换或删除文件，接口返回中文错误，日志说明插件已标记为 inactive、线程仍在后台收尾。
3. 更新、安装、删除、重载共用同一条生命周期事务，不会出现两个操作同时替换同一个插件文件。
4. 插件代码不需要修改；FFI 总线、分发优先级与线协议不变。

### 接口与配置

- `GET /api/plugins`、`GET /api/plugins/stats` 响应结构不变；它们不再被长时间的停止等待阻塞。
- `POST /api/plugins/{name}/update` 在插件线程 5 秒内未退出时返回 500 与中文错误，旧插件文件与 `.versions.json` 保持原样。
- 不新增配置项；`config/example.toml`、WebUI 配置页无需改动。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/plugin/manager.rs` | 删除在锁内等待的 `disable_plugin` 与 `reload_plugin`；新增 `begin_stop`（取消订阅、标记 inactive、摘出句柄并立即刷新分发列表）与 `detach_for_reload`（解析路径并取出运行句柄）。 |
| `src/plugin/lifecycle.rs` | 新增 `PluginLifecycle` 事务：生命周期串行锁、管理器外阻塞等待、500ms/5s 超时语义、替换前严格停止与重载编排。 |
| `src/plugin/mod.rs` | 导出 `PluginLifecycle`，保留 `enable_plugin` / `reload_plugin` 顶层入口并委托给事务；新增 `disable_plugin` 入口。 |
| `src/webui/update.rs`、`registry.rs`、`plugins.rs` | 在生命周期事务内执行停止、原子替换、删除、重命名与重新加载；强制停止超时则中止文件改动。 |
| `src/lib.rs` | 重启释放资源时复用生命周期事务循环禁用插件，不再在管理器锁内等待。 |
| 文档 | 同步 `PLUGIN_GUIDE.md`、`docs/guide/plugin-system.md`、`docs/guide/webui.md`、`docs/api/webui.md`、`README.md`、`CLAUDE.md` 的生命周期与模块说明。 |

## 四、验收标准

1. `cargo check --all-targets` 通过，0 warning。
2. `cargo test` 全绿；新增单测验证：等待插件退出期间管理器锁可获取、插件已立即摘出分发列表并标记 inactive、超时结果明确。
3. `cargo fmt --check` 通过；`cargo clippy --all-targets -- -D warnings` 通过。
4. `cd docs && npm run docs:build` 通过。
5. 不新增配置项，旧配置无需改动即可启动；插件代码零修改。
6. `git status` / `git diff --stat` 确认只包含本轮文件，提交信息使用中文。

## 五、实施后记

### 实际改动

| 文件 | 改动量 | 说明 |
|---|---|---|
| `src/plugin/manager.rs` | +53 / -79 | 删除锁内等待的 `disable_plugin` / `reload_plugin`；拆出 `begin_stop` 与 `detach_for_reload`，管理器锁内只做取消订阅、标记 inactive、摘出句柄和刷新分发列表。 |
| `src/plugin/lifecycle.rs`（新增） | +318（含单测约 160 行） | `PluginLifecycle` 事务：生命周期串行锁、管理器外 `spawn_blocking` 等待、普通禁用 500ms / 强制停止 5s 上限、`stop_for_replace` 超时错误与重载编排；单测验证等待期间管理器锁可获取与超时结果明确。 |
| `src/plugin/mod.rs` | +14 / -5 | 导出生命周期事务；启用/禁用/重载顶层入口委托给事务。 |
| `src/webui/update.rs` | +30 / -17 | 换版在生命周期事务内重新确认文件与版本、强制停止、原子替换、按原状态重载；超时中止，旧文件与版本记录不变。 |
| `src/webui/registry.rs` | +14 / -14 | 安装复用同一强制停止与事务边界。 |
| `src/webui/plugins.rs` | +25 / -25 | 启用/禁用/删除改为生命周期事务；删除前强制停止超时则中止。 |
| `src/lib.rs` | +18 / -10 | 重启释放资源时在生命周期事务内逐个禁用，不在管理器锁内等待。 |
| 文档（`README.md`、`CLAUDE.md`、`PLUGIN_GUIDE.md`、`docs/guide/plugin-system.md`、`docs/guide/webui.md`、`docs/api/webui.md`） | +26 / -12 | 同步生命周期上限、超时中止与 WebUI 列表不阻塞的说明。 |

源码合计新增约 472 行（其中生命周期单测约 160 行）、删除旧实现约 150 行，净增约 322 行；本次切片已完整交付，没有剩余未实现部分。

### 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，0 warning |
| `cargo test` | 通过，77 passed（新增 `plugin::lifecycle::tests::waiting_for_exit_does_not_hold_manager_lock` 与 `stop_timeout_is_reported_explicitly`，改写 `plugin::manager::tests::begin_stop_never_loaded_plugin_is_not_an_error`） |
| `cargo fmt --check` | 通过 |
| `cargo clippy --all-targets -- -D warnings` | 通过，0 warning |
| `cd docs && npm run docs:build` | 通过（5.20s） |

### 已知取舍

- **强制停止上限 5s 是宿主内部常量**：不新增配置项；插件清理超过 5s 时本次更新/安装/删除/重载返回中文错误，旧文件与版本记录保持原样，稍后可重试。
- **超时插件已停止分发但线程还在收尾**：超时后插件已被标记 inactive 并摘出分发列表，后台线程继续收尾；在旧线程退出前立刻重载或替换可能因动态库仍被占用而失败（Windows 更明显），但不会再丢失旧文件或版本记录。
- **生命周期事务锁是进程级串行**：更新、安装、删除、重载会彼此串行，避免两个请求同时改同一个插件；WebUI 的只读列表与统计接口不拿事务锁，也不拿管理器锁等待线程退出。

### 刻意没做的部分

- 不新增前端刷新失败兜底或插件列表快照（候选 B、C）：根因已由后端生命周期事务解决，避免把表现层补丁混进这一轮。
- 不尝试强杀插件线程，也不自动重启插件：Rust 无法安全强杀线程，崩溃/卡死循环交给人工重载。
- 不改 FFI 总线、优先级分发、插件线协议与插件代码，不新增配置项，不改 `app.js`。
- 未连接真实 NapCat 与 GitHub 做页面手工更新验证：本轮通过单测验证锁释放与摘除时序，通过构建、clippy、全量测试和文档构建验收。
