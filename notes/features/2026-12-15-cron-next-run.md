# 2026-12-15 · 定时任务下次触发时间（WebUI「定时任务」页）

## 一、三个候选切片

### 候选 A：定时任务下次触发时间（本次选中）

- **用户可见行为**：WebUI「⏰ 定时任务」页的每条任务新增「下次触发」时间（按浏览器本地时间显示）；调度器仍按宿主本地时间匹配 cron，页面拿到的是 Unix 秒时间戳。`GET /api/tasks` 的每条任务增加 `next_run` 字段；未来 9 年内没有任何匹配时刻（例如 `0 0 0 30 2 *`）时返回 `null`，页面显示「无匹配时间」。
- **涉及文件**：`src/plugin/task.rs`（`CronExpr::next_after`、`TaskSnapshot.next_run`、单测）、`src/webui/app.js`（任务条目展示下次触发）、`docs/api/webui.md`、`docs/guide/webui.md`、`PLUGIN_GUIDE.md`、`notes/features/2026-12-15-cron-next-run.md`。
- **配置项变化**：无。不新增配置段，不改 `config/example.toml` 与 WebUI 配置表单。
- **预计改动量**：约 180 行生产/测试代码（其中单测约 80 行），文档约 25 行。
- **风险**：低。只读展示，不改变任务表写入流程、不改变 `luo9_task_miso` / `luo9_task` 线协议，插件代码零修改。主要风险是稀疏 cron 的搜索成本与非法表达式；通过 9 年搜索上限和预检查时间字段规避。

### 候选 B：WebUI 手动发消息调试台

- **用户可见行为**：在「💬 消息」页选择私聊/群聊、填目标号码与文本，确认后经 NapCat 发一条消息，页面显示 `message_id` 或错误，并把发送结果记入消息流水。
- **涉及文件**：新增 `src/webui/chat.rs`；改动 `src/plugin/sender.rs`（暴露发送入口、复用发送回执与流水记录）、`src/webui/mod.rs`、`src/webui/index.html`、`src/webui/app.js`、`src/webui/style.css`、`docs/api/webui.md`、`docs/guide/webui.md`。
- **配置项变化**：无。
- **预计改动量**：约 250-350 行。
- **风险**：中。这是对 QQ 侧的写操作，误点会真的发出消息；需要额外的确认、节流与未连接提示，并补 mock WebSocket 发送链路测试。暂缓原因：本轮优先交付无副作用、可确定验收的只读增强；写操作的安全闸门值得单独一轮做完整。

### 候选 C：宿主级消息过滤（群/用户/关键词黑名单）

- **用户可见行为**：`[filter]` 配置屏蔽指定群号、QQ 号或关键词，命中消息不再进入插件总线，日志记录「已屏蔽」。
- **涉及文件**：新增 `src/filter.rs`；改动 `src/config.rs`、`src/handler/message.rs`、`config/example.toml`、`src/webui/index.html`、`src/webui/app.js`、docs。
- **配置项变化**：新增 `[filter]` 段（`enabled`、`groups`、`users`、`keywords`），需要同步 `config/example.toml`、WebUI 配置页与文档。
- **预计改动量**：约 350-450 行。
- **风险**：中高。它改的是分发前的主链路，错配一个群号就是「机器人装死」；配置表单是手写字段映射，与 `config.rs` 的漂移风险需要额外的配置校验与测试，超出本轮 400 行预算。

## 二、选型结论

选 **候选 A**：上一轮「定时任务控制台」在 `notes/features/2026-12-11-cron-task-console.md` 中明确把「下次触发时间预测」记为顺延项；当前调度器只展示 cron 原文，运维看到 `0 0 9 * * *` 仍要自己推算。补上 `next_after` 后，任务页从「有什么任务」升级为「什么时候会跑」，且完全只读，不触碰插件分发与生命周期，一轮能完整交付并测试。

候选 B 先不做：写操作需要确认、节流与发送链路 mock 测试，安全面比本轮预算大。
候选 C 先不做：需要同时改配置结构、主消息链路与配置页表单，属于高风险跨端改动。

## 三、设计

### 目标

在不改变 cron 解析、任务表写入与触发行为的前提下，为调度器任务快照增加「下一次匹配时刻」，通过 `GET /api/tasks` 暴露并在 WebUI 定时任务页展示。

### 用户可见行为

1. 打开 WebUI「⏰ 定时任务」页，每条任务在 cron 徽章旁看到「下次触发」时间，格式为浏览器本地时间（如 `2026/12/16 09:00:00`）。
2. 任务每次刷新都会重新计算；注册、覆盖、取消任务后刷新即可看到最新结果。
3. 表达式在未来 9 年内没有匹配时刻时显示「无匹配时间」，不报错。

### 接口

`GET /api/tasks` 的任务条目增加 `next_run`：

```json
{
  "name": "daily_report",
  "cron": "0 0 9 * * *",
  "payload": "任意字符串",
  "next_run": 1797469200
}
```

`next_run` 为 Unix 时间戳（秒），按宿主本地时区计算；无匹配时刻时为 `null`。其余接口与响应字段不变。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/plugin/task.rs` | `CronExpr` 增加 `next_after(from: NaiveDateTime) -> Option<NaiveDateTime>`；复用 `FieldSet::matches` 与 `MatchContext`，按日期逐日搜索（上限 9 年），再在当天按 时/分/秒 找最早匹配；`TaskSnapshot` 增加 `next_run: Option<u64>`，任务快照时按 `Local::now().naive_local()` 计算并转 Unix 秒。新增单测覆盖每秒、整点跨天、`L` / `W` / `#` 与不可能日期。 |
| `src/webui/app.js` | 任务条目增加「下次触发」徽章与 `formatDateTime(unixSeconds)` 本地时间格式化；无 `next_run` 显示「无匹配时间」。 |
| 文档 | `docs/api/webui.md` 的 `/api/tasks` 示例与字段说明、`docs/guide/webui.md` 定时任务页说明、`PLUGIN_GUIDE.md` 定时任务段补充「下次触发」展示；`CLAUDE.md` 任务协议段落补充快照字段。 |

不触碰 FFI 总线、插件生命周期、分发优先级与插件线协议，插件代码零修改。

### 语义决定

- **下次触发严格晚于当前秒**：`next_after(from)` 从 `floor(from) + 1 秒` 开始找，调度器每秒检查，当前秒已经触发的任务不会再次被显示为「下次」。
- **与调度器同一时区**：调度器用 `chrono::Local::now()` 匹配；快照也按本地时间计算再用 Unix 秒回传，前端按浏览器本地时间展示。
- **搜索上限 9 年**：覆盖 2100 年非闰年造成的 8 年闰日空档；超过上限或无任何时间字段匹配时返回 `null`，避免非法表达式拖慢 WebUI。
- **只读**：`next_after` 不改任务表，也不进入调度器的到期判定；`matches` 的既有语义保持不变。

## 四、验收标准

1. `cargo check --all-targets` 通过，0 warning。
2. `cargo test` 全绿；新增单测覆盖：每秒任务、整点跨天、`L` / `5L` / `#` / `W` 修饰符、不可能日期返回 `None`，并验证 `next_after` 结果确实满足 `matches`。
3. `node --check src/webui/app.js` 通过。
4. `cd docs && npm run docs:build` 通过。
5. `GET /api/tasks` 返回 `next_run` 字段，WebUI 任务页能看到下次触发时间且刷新后更新。
6. 不新增配置项，旧配置无需改动即可启动。

## 五、实施后记

### 实际改动

| 文件 | 改动量 | 说明 |
|---|---|---|
| `src/plugin/task.rs` | +261 / -25（其中单测约 130 行） | `CronExpr::next_after` 按日期逐日搜索、当天按 时/分/秒 找最早匹配；`MatchContext` 增加 `day` 与 `for_date`；`TaskSnapshot` 增加 `next_run`；快照按 `Local::now().naive_local()` 计算后转 Unix 秒；删除不再使用的 `CronTime.weekday` 字段。 |
| `src/webui/app.js` | +6 | 新增 `formatNextRun` 本地时间格式化，任务条目增加「⏭ 下次触发」徽章。 |
| 文档（`docs/api/webui.md`、`docs/guide/webui.md`、`PLUGIN_GUIDE.md`、`CLAUDE.md`） | +13 / -8 | `/api/tasks` 增加 `next_run` 字段说明、任务页说明、插件指南同步、测试数量与模块注释同步。 |

实现过程中测试暴露出一个既有问题：`L`/`#` 周字段（如 `* * 5L`、`* * 2#3`）在 `FieldSet::matches` 里把「当月最后一个周几的日号 / 第 N 个周几的日号」直接与当前星期值比较，导致这两类表达式实际永远/几乎不触发。本轮 `next_after` 与调度器共用同一套匹配逻辑，因此一并修正为：先比较当前日号是否是目标周的对应日，再用归一化后的星期值（周日统一为 7）确认。修复后调度器触发与下次触发时间预测口径一致。

### 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，0 warning |
| `cargo test` | 通过，72 passed（新增 4 个 `plugin::task::tests::*`） |
| `cargo clippy --all-targets -- -D warnings` | 通过，0 warning |
| `cargo fmt --check` | 通过 |
| `node --check src/webui/app.js` | 通过 |
| `cd docs && npm run docs:build` | 通过（5.57s） |

未连接真实 NapCat 手工点页面：本轮改动全部在 WebUI 只读接口与任务快照层，任务列表展示通过 `GET /api/tasks` 的序列化字段和前端格式化验证；调度器触发口径由 `matches`/`next_after` 共用单测覆盖。

### 已知取舍

- **搜索窗口 9 年**：覆盖 2100 年非闰年造成的 8 年闰日空档；超出窗口或时间字段完全不可能匹配时返回 `None`（页面显示「无匹配时间」）。
- **夏令时**：本地时间转 Unix 时间戳时，歧义时刻取较早者，不存在的本地时刻返回 `None`；中国时区无 DST，不受影响。
- **严格晚于当前秒**：当前秒已经到期触发的任务不会显示为「下次」，重新计算的下一触发时间至少晚 1 秒。
- **解析器仍保持原口径**：`parse_std_field` 对越界数值（例如 `60 * * * * *`）保持原有宽松解析，不顺手收紧以免影响既有注册行为；`next_after` 的时间字段预检会让这类表达式直接返回 `None`，不会逐日空转。

### 刻意没做的部分

- 不返回多个未来触发时间，也不做「距离下次触发还有多久」的实时倒计时（页面刷新时由服务端重算，不引入前端定时器）。
- 不记录上次触发时间、触发次数或任务来源插件：调度器目前没有这些状态，补齐需要改任务表与插件线协议。
- 不在 WebUI 增加时区选择：调度器固定按宿主本地时区，前端按浏览器本地时区展示 Unix 时间戳，与既有调度语义保持一致。
