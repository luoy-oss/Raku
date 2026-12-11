# 2026-12-11 定时任务控制台（插件 cron 任务可视化与手动管理）

## 方向判定

本日是「功能拓展」轮次。仓库最近三天（`4b59987`、`5c2e6ff`、`dba9ef6`）都在做重构、文档与生命周期收口，
WebUI 的五个标签页（已安装 / 插件商店 / 配置 / 镜像 / 日志）已经稳定，但**宿主唯一的一等运行时能力——cron 调度器——在 WebUI 里完全不可见**。

证据链：

- `src/plugin/task.rs:368-447`：调度器把任务存在 `tokio::spawn` 内部的 `Vec<ScheduledTask>` 里，外部没有任何读取入口。
- 插件通过 `luo9_task_miso` 注册任务后，宿主只在 `info!` 日志里打印一行；任务是否注册成功、cron 是否写错、现在有多少个任务在跑，
  运维只能翻日志，且日志会被后面的消息冲掉。
- `cancel` 只能由插件自己发 `luo9_task_miso` 完成。插件禁用/重载后旧任务仍留在调度器里——因为根本没人看得见它。

所以本轮补的是「操作可见性」：让调度器里的任务清单成为宿主的一等状态，并在 WebUI 里能看、能手动触发、能取消。

## 候选切片

### 候选 A：定时任务控制台（选中）

- 用户可见行为：
  1. WebUI 新增「⏰ 定时任务」标签页，列出当前调度器里的全部任务：任务名、6 字段 cron、payload 摘要。
  2. 每个任务两个操作：「立即触发」向 `luo9_task` 发布一条与到期 tick 完全同构的事件；「取消」把任务从调度器移除。
  3. 任务数、空态提示、操作结果 toast 与现有插件页一致。
- 涉及文件：`src/plugin/task.rs`（调度器状态外露 + 命令通道合并）、新增 `src/webui/tasks.rs`、`src/webui/mod.rs`（路由 + mod）、
  `src/webui/index.html`、`src/webui/app.js`、`src/webui/style.css`、`CLAUDE.md`、`docs/api/webui.md`、`PLUGIN_GUIDE.md`。
- 配置项变化：无。不新增配置段，插件侧线协议（`schedule`/`cancel`/`tick`）一字不改。
- 预计改动量：后端约 160 行（task.rs 重写调度状态 + tasks.rs 新模块），前端约 120 行，文档约 40 行，合计 < 400 行。
- 风险：中。调度器状态要外露就必须解决「谁写谁读」：本轮把 `Vec<ScheduledTask>` 收进 `TaskRegistry`，
  调度器是唯一写入者（持写锁），WebUI 只读快照；手动触发与取消走命令通道回到调度器线程执行，
  避免出现第二份任务清单。风险点是 `SCHEDULER_TX`/`CANCEL_TX` 两个 `OnceLock` 合并成一个命令通道后，
  旧的 `schedule`/`cancel` 行为必须逐字保持。

### 候选 B：宿主级消息过滤（群/用户/关键词黑名单）

- 用户可见行为：`[filter]` 段配置屏蔽的群号、QQ 号、关键词，命中后消息不再进入插件总线（可在日志里看到「已屏蔽」）。
- 涉及文件：新增 `src/filter.rs`、`src/config.rs`、`src/handler/message.rs`、`config/example.toml`、`src/webui/index.html`、
  `src/webui/app.js`（配置表单）、docs。
- 配置项变化：新增 `[filter]`（enabled/groups/users/keywords），需要同步 example.toml 与配置页表单。
- 风险：中高。它改的是分发前的主链路，屏蔽错一个群号就是「机器人装死」；配置页表单是手写字段映射，
  与 `src/config.rs` 的漂移正是上一轮才修掉的坑（T2）。要做得稳，需要把表单改成通用 JSON 编辑器，超出本轮 400 行预算。

### 候选 C：插件崩溃守护（自动重启）

- 用户可见行为：插件线程意外退出或 panic 后，宿主按退避策略自动重新加载，WebUI 显示「重启 N 次」。
- 涉及文件：`src/plugin/manager.rs`、`src/plugin/runtime.rs`、`src/plugin/native_runtime.rs`、`src/plugin/embedded/*`、WebUI 插件卡片。
- 风险：高。要动插件生命周期与 `dlclose` 时序，与「插件代码零修改」原则贴得最近；崩溃循环会让宿主反复 dlopen 同一个坏插件，
  没有可靠的退避与熔断就会把宿主拖死。这类改动必须配压测，单轮做不完。

## 目标

把 cron 调度器里的任务清单变成宿主可读状态，提供三个 WebUI 端点与一个标签页，
让运维不翻日志就能知道「有哪些定时任务、cron 写的是什么、能不能手动跑一次」。

## 用户可见行为

1. 打开 WebUI 的「⏰ 定时任务」标签页，看到所有已注册任务（名称、cron、payload 摘要），无任务时显示空态。
2. 点「立即触发」：宿主立刻向 `luo9_task` 发布 `{"event":"tick","task_name":...,"payload":...}`，插件像到期一样收到。
3. 点「取消」：任务从调度器移除，列表刷新后消失；对不存在的任务返回 404 与中文提示。
4. 插件照旧用 `luo9_task_miso` 注册/取消任务，行为不变。

## 配置项

不新增配置。任务来自插件运行时注册，不进配置文件；WebUI 端点沿用现有 token 鉴权。

## 涉及模块

- `src/plugin/task.rs`：`TaskRegistry`（唯一写者=调度器线程）、`TaskCommand` 单命令通道、
  `task_snapshots()` / `trigger_task()` / `cancel_task()` 三个公开入口；`CronExpr` 与解析器不动。
- `src/webui/tasks.rs`（新增）：`GET /api/tasks`、`POST /api/tasks/{name}/trigger`、`DELETE /api/tasks/{name}`。
- `src/webui/mod.rs`：注册路由与 `mod tasks;`。
- `src/webui/index.html` / `app.js` / `style.css`：标签页、列表渲染、两个操作按钮，复用现有 `btn`/`section`/`empty` 样式。
- 文档：`CLAUDE.md` 端点表、`docs/api/webui.md`、`PLUGIN_GUIDE.md` 定时任务段补「可在 WebUI 里查看与手动触发」。

## 语义决定

- **同名任务覆盖而不是追加**：插件重载后重新注册同名任务时，旧条目被替换。原来的「追加」会让重载过的插件同一任务触发两次，
  且「取消」按名字删全部条目，语义本就不对称。本轮统一为「名字是任务的主键」，并在单测里固定。
- **手动触发与到期触发共用同一条发布路径**：`publish_tick` 只有一个实现，避免两处 JSON 拼装漂移。
- **调度器仍是唯一写者**：WebUI 的取消/触发都只是向命令通道投递命令，读操作拿快照，不存在第二份任务表。

## 验收标准

1. `cargo check --all-targets` 通过，0 warning。
2. `cargo test` 全绿，新增 3 个 `TaskRegistry` 单测：同名覆盖、按名取消、到期匹配与快照顺序。
3. `cargo clippy --all-targets` 无新增警告。
4. 手工核对路由：`/api/tasks`、`/api/tasks/{name}/trigger`、`/api/tasks/{name}` 均在鉴权层内。
5. `cd docs && npm run docs:build` 通过。
6. `git status` 只包含本轮文件，commit message 用中文。


## 实施记录

- **后端**：`task.rs` 把原来藏在 `tokio::spawn` 里的 `Vec<ScheduledTask>` 收进 `TaskRegistry`；
  `SCHEDULER_TX` / `CANCEL_TX` 两个 `OnceLock` 合并成一条 `TASK_COMMAND_TX`（`Mutex<UnboundedSender<TaskCommand>>`，
  进程内重启可替换，顺带修掉「第二次初始化后 `set` 失败、命令发进死通道」的隐患）；
  到期触发与手动触发共用 `ScheduledTask::publish_tick`。
- **接口**：`GET /api/tasks`、`POST /api/tasks/{name}/trigger`、`DELETE /api/tasks/{name}`，挂在既有的
  `auth_middleware` 之后，与其它 API 同样需要 token。
- **前端**：index.html 新增「⏰ 定时任务」标签页，app.js 复用现有 `.plugin-item` / `.btn` / `showToast` / `showConfirm`，
  只补了 7 行 CSS，无新依赖。
- **文档**：CLAUDE.md（端点表 + 模块结构）、docs/api/webui.md、PLUGIN_GUIDE.md 定时任务段。
- **行为变化**：同名任务从「追加」改为「覆盖」。原因是插件重载后重新注册会让同一任务触发两次，而 cancel 本来就按名字删全部。

## 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，0 warning |
| `cargo test` | 46 passed（新增 3 个 `plugin::task::tests::*`） |
| `cargo clippy --all-targets` | 0 warning（`cargo clean -p luo9_bot` 后复跑确认，避开 cargo 的旧诊断重放） |
| `cd docs && npm run docs:build` | 构建成功 |

## 改动量说明

实际 436 行新增 / 58 行删除（含文档 43 行、单测 86 行），比 400 行指导线多 36 行。
没有未完成的剩余部分可缩减：再削只能砍掉「刷新按钮」与 7 行 CSS 这类边角，为凑行数牺牲可用性不划算，
因此按实测规模记录在此。

## 已知取舍

- 手动触发/取消是「先查任务表，再投递命令」两步；若两步之间任务被并发取消，WebUI 会返回成功而调度器只打一条
  「未找到」warn。单管理员控制台场景下接受，没有为此引入 oneshot 应答通道。
- 调度器未启动（`[plugins] enabled = false`）时，`GET /api/tasks` 返回空列表而不是报错。

## 刻意不做

- 不做「下次触发时间」预测：`CronExpr` 只有 `matches`，没有 `next_after`，要逐秒试算 30 天窗口，属于另一个功能（顺延）。
- 不做任务来源（哪个插件注册的）：`luo9_task_miso` 的 payload 里没有插件标识，补它要改线协议，违反「插件代码零修改」。
- 不做插件禁用时自动清理它的任务：需要先解决「任务归属」，见上一条。
- 不改 cron 解析器，不新增配置项，不动 `docs/package-lock.json`。
