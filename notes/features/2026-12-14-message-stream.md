# 2026-12-14 · 收发消息流水（WebUI「消息」页）

## 一、三个候选切片

### 候选 A：收发消息流水（本次选中）

- **用户可见行为**：WebUI 新增「💬 消息」标签页，展示宿主最近收到的和发出的消息：方向、群聊/私聊、群号或对方 QQ 号、发送者昵称、消息摘要、时间；支持按方向筛选、关键词搜索、自动刷新（3 秒）。
- **涉及文件**：新增 `src/message/history.rs`（环形缓冲 + 摘要 + 单测）、`src/webui/messages.rs`（`GET /api/messages`）；改动 `src/message/mod.rs`、`src/handler/message.rs`（收到即记录）、`src/plugin/sender.rs`（发出回执即记录）、`src/webui/mod.rs`（路由与模块声明）、`src/webui/index.html`、`src/webui/app.js`、`src/webui/style.css`、`docs/api/webui.md`、`docs/guide/webui.md`、`CLAUDE.md`、`README.md`。
- **配置项变化**：无。缓冲固定在内存里保留 200 条，不落盘、不新增字段，老配置零改动。
- **预计改动量**：约 380 行生产代码。
- **风险**：低。记录点是同步内存操作，不引入 await、不阻塞分发；消息内容只在本机 WebUI 暴露（已有 token 鉴权）；环形缓冲有上界，不会随运行时长增长。

### 候选 B：WebUI 手动发消息调试台

- **用户可见行为**：在 WebUI 里选私聊/群聊、填 QQ 号与文本，直接经 NapCat 发一条消息并显示 message_id 或错误。
- **涉及文件**：新增 `src/webui/chat.rs`；改动 `src/webui/mod.rs`、`src/plugin/sender.rs`（对 WebUI 暴露发送入口）、`index.html` / `app.js` / `style.css` 与两份文档。
- **配置项变化**：无（但真实需要考虑发送节流与误发保护，可能被迫加开关）。
- **预计改动量**：约 300 行。
- **风险**：中。是对 QQ 侧的写操作，误点会真的发出去；要防重复提交、区分私聊/群聊参数、处理未连接。作为「观察」能力，消息流水覆盖面更广且没有副作用。

### 候选 C：运行日志落盘与轮转

- **用户可见行为**：日志写入 `logs/` 目录并可按天/按大小轮转，重启后仍能查看历史日志。
- **涉及文件**：`src/utils/logger.rs`（重写 writer）、`src/config.rs`、`config/example.toml`、`src/webui/app.js` 配置表单、三份文档。
- **配置项变化**：`[logging]` 新增 `file` / `dir` / `max_files`，需要同步 example.toml、WebUI 配置页与文档。
- **预计改动量**：约 350 行。
- **风险**：中高。tracing 的 writer 在同步路径上，要处理文件创建失败、轮转时的写入竞争、磁盘写满；配置项横跨后端/前端/文档，一轮内做完容易留下半套。

## 二、选型结论

选 **候选 A**：仓库目前完全没有「消息到底有没有收到/发出」的可见性——`handler/message.rs` 只把消息 `println!` 到 stdout，插件发出的消息只有 `luo9_sent` 回执，WebUI 里两者都看不见。排查「机器人没反应」时只能翻进程 stdout。消息流水补齐的正是这条最常被问到的链路证据，且是纯观察能力：不改分发、不改插件、不写 QQ 侧、不需要配置项，一轮可以完整交付。

候选 B 先不做：它是写操作，误发与节流问题在没有消息可见性时更难排查，等流水页落地后再做更顺。
候选 C 先不做：需要改日志初始化路径并新增跨端配置，风险和校验面都比本轮预算大。

## 三、设计

### 目标

让宿主把「最近收到的消息」和「最近发出的消息」保存在一个有界内存缓冲里，并通过 WebUI 增量读取展示，用于快速确认链路是否通、内容是否正确。

### 用户可见行为

- WebUI 顶部标签栏新增「💬 消息」。
- 列表每条显示：方向徽章（收到 / 发出）、会话类型与对象（群聊 123456 / 私聊 10001）、发送者昵称（发出时固定为「洛玖」）、消息摘要、时间。
- 支持「全部方向 / 仅收到 / 仅发出」筛选、按 QQ 号/昵称/文本搜索、自动刷新开关。
- 空状态提示「还没有收发消息」。
- 缓冲固定保留最近 200 条，重启清空；不落盘。

### 接口

`GET /api/messages?after=<seq>` → `{"records":[MessageRecord...],"last_seq":N}`

- 每条记录：`seq`（单调递增）、`direction`（`in`/`out`）、`chat`（`group`/`private`）、`peer_id`、`sender_id`、`sender_name`、`message_id`、`text`（折叠空白并截断到 180 字符）、`time`（Unix 秒）。
- `after` 缺省表示取整份缓冲；`last_seq` 用作下次游标，语义与 `/api/logs` 一致。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/message/history.rs`（新增） | 环形缓冲、摘要折叠、入站/出站适配器、单测 |
| `src/message/mod.rs` | 声明 `pub mod history;` |
| `src/handler/message.rs` | 私聊/群聊消息分发前记录一条 in |
| `src/plugin/sender.rs` | 发送成功回执处记录一条 out（只对已有的发送类 API 生效） |
| `src/webui/messages.rs`（新增） | `GET /api/messages` 增量读取 |
| `src/webui/mod.rs` | 路由与模块声明 |
| `src/webui/index.html` / `app.js` / `style.css` | 新标签页、轮询与渲染、样式 |
| `docs/api/webui.md` / `docs/guide/webui.md` / `CLAUDE.md` / `README.md` | 接口与功能同步 |

不触碰 FFI 总线、插件生命周期与分发优先级，插件代码零修改。

### 验收标准

1. `cargo check` 通过。
2. `cargo test` 通过，新增 `message::history` 单测覆盖：空白折叠与截断、`after` 增量、容量淘汰后 seq 不回退、出站数组消息段转文本。
3. `cd docs && npm run docs:build` 通过。
4. WebUI「💬 消息」页能看到收到与发出的消息，筛选与搜索生效，自动刷新不重复插入记录。
5. 重启后缓冲清空，旧配置无需改动即可启动。

## 四、实施后记

### 实际改动

| 文件 | 行数 |
|---|---|
| `src/message/history.rs`（新增） | 278（其中单测约 90） |
| `src/webui/messages.rs`（新增） | 20 |
| `src/webui/app.js` | +101 |
| `src/webui/index.html` | +30 |
| `src/webui/style.css` | +46 |
| `src/webui/mod.rs` / `handler/message.rs` / `plugin/sender.rs` / `message/mod.rs` | +6 |
| 文档（`README.md` / `CLAUDE.md` / `docs/api/webui.md` / `docs/guide/webui.md`） | +50 |

生产代码约 390 行，落在 400 行预算内；另有约 90 行单测与约 50 行文档。没有新增配置项，所以 `config/example.toml` 与 WebUI 配置页不需要改（仓库里没有 `config/default.toml`，它由使用者本地创建，且已被 `.gitignore` 忽略）。

### 刻意没做的部分

- 只记录私聊/群聊消息；通知、请求、元事件不进流水（它们已有各自的日志行，且量大）。
- 不持久化、不导出、不按会话聚合、不展开消息段详情：本轮只做「最近发生了什么」的现场观察。
- 页面没有做「暂停滚动/固定某条消息」，只有自动滚动贴底逻辑。
- 未对消息文本做敏感信息脱敏：WebUI 本身就是持有 token 的本机管理面。

### 验收结果

- `cargo check --all-targets`：通过。
- `cargo test`：59 个通过（新增 4 个 message::history 单测）。
- `node --check src/webui/app.js`：通过。
- `cd docs && npm run docs:build`：通过（11.22s）。
- 未在真实 NapCat 连接下手动点页面：本机没有可用的 NapCat 与配置，端到端只验证到编译、单测与接口形状。

> 注意：仓库根 `.gitignore` 忽略了 `*.md`，`notes/` 下的历史笔记是强制加入索引的；本轮同样用 `git add -f` 提交这份笔记。
