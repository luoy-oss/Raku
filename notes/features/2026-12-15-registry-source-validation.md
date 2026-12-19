# 2026-12-15 · 注册表来源按内容有效性竞争并消除来源失败刷屏警告

## 一、三个候选切片

### 候选 A：注册表来源按内容有效性竞争并降噪（本次选中）

- **用户可见行为**：插件商店、测试版预加载、安装/更新读取注册表时，某个镜像返回 200 但内容是空正文或 HTML 错误页，会被当作该来源不可用并继续等待其他来源，不再出现「解析注册表失败: expected value at line 1 column 1」；单个来源超时/429 只写 debug 日志，其他来源成功时不再刷 WARN；所有来源都失败时只输出一条中文 WARN 汇总。镜像健康检查对 raw 镜像会真正解析注册表 JSON，返回 200 但内容不是注册表的镜像不会再被列为可用。
- **涉及文件**：`src/webui/registry.rs`（重写来源竞争与注册表解析）、`src/webui/mirrors.rs`（raw 镜像探测校验正文）、`src/webui/mod.rs`（测试版预加载降级为 info、导入 debug）、`src/webui/tests.rs`（本地 mock 来源单测）、`docs/guide/webui.md`、`docs/api/webui.md`、`CLAUDE.md`、`README.md`、`notes/features/2026-12-15-registry-source-validation.md`。
- **配置项变化**：无。不新增配置段，不改 `config/example.toml` 与 WebUI 配置页。
- **预计改动量**：生产代码约 100-140 行，单测约 90-120 行，文档约 20 行，合计约 230-280 行。
- **风险**：低到中。来源竞争从「首个 HTTP 2xx」改为「首个通过正文校验的结果」，注册表正文需要先解析 JSON 才返回；所有来源都失败时错误信息改为汇总文本，接口仍返回 502/BAD_GATEWAY 与原错误结构。

### 候选 B：注册表结果内存缓存与并发请求合并

- **用户可见行为**：插件商店、安装、更新、一键更新在短时间窗口内共用同一份注册表结果，减少重复请求与上游 429；商店页刷新更快，注册表短暂不可用时可以回退到上次成功结果。
- **涉及文件**：`src/webui/registry.rs`、`src/webui/mod.rs`（`WebuiState` 增加缓存字段与 TTL）、`src/webui/tests.rs`。
- **配置项变化**：无（TTL 作为内部常量）；不改 `config/example.toml`。
- **预计改动量**：约 180-250 行。
- **风险**：中。缓存会让注册表更新延迟可见，安装/更新拿到的版本列表可能短暂过期；需要额外定义失效与禁用测试版时的刷新语义。先不做的原因：警告刷屏和无效正文误选是更直接、可一轮完整验收的根因，缓存可以在来源校验正确后再叠加。

### 候选 C：镜像页展示每个镜像的探测失败原因

- **用户可见行为**：WebUI「镜像」页除可用镜像与延迟外，还列出探测失败的镜像及原因（超时、HTTP 429、正文无效），方便手动选镜像时判断。
- **涉及文件**：`src/webui/mirrors.rs`、`src/webui/app.js`、`src/webui/style.css`、`src/webui/tests.rs`、`docs/guide/webui.md`。
- **配置项变化**：无。
- **预计改动量**：约 120-180 行（含前端渲染与样式）。
- **风险**：低，但只改善可见性，不解决注册表请求拿到坏正文导致预加载失败、单来源失败刷 WARN 的问题；且需要动前端单文件资源，本轮先不纳入。

## 二、选型结论

选 **候选 A**。现有实现已经覆盖镜像健康检查、自动回退、并行竞争最快来源（`src/webui/mirrors.rs` 与 `src/webui/registry.rs`，对应提交 `db6b1c9`、`148b160`），本轮不重复做镜像列表或回退策略。未覆盖的点是：

1. `fetch_with_fallback` 只判断 HTTP 状态码就返回正文，代理返回 200 的空正文/HTML 会被当成注册表并立刻报「解析注册表失败」；其并行循环还会对每个失败来源逐条 `warn!`，即使另一个来源马上成功也会一直刷「来源请求失败」和「HTTP 429」。
2. raw 镜像健康检查只看 HTTP 状态码，返回 200 但正文无效的镜像会被排进可用列表，后续请求继续踩坑。
3. 启动时测试版预加载把可选的注册表拉取失败也打成 WARN，与来源层的失败汇总重复。

候选 B、C 先不做：B 在错误正文还会被误选的前提下缓存无意义，且需要额外定义缓存失效语义；C 只改善展示，不消除警告根因。

## 三、设计

### 目标

把「来源是否成功」从「HTTP 2xx」重写为「HTTP 2xx 且正文通过该用途的校验」：注册表正文必须能反序列化为 `Registry`，下载仍保持原有的完整长度校验。所有来源并行竞争、首个校验通过者胜出；单个来源失败降到 debug 日志，全部失败时只输出一条中文 WARN 汇总。raw 镜像探测复用同一个注册表校验函数。

### 用户可见行为

1. 插件商店打开、单插件安装/更新、一键更新、启动时测试版预加载获取注册表时，某个镜像返回空正文或 HTML 错误页不会中断请求，其他镜像或 GitHub 直连先返回合法注册表就正常展示。
2. 某个镜像超时、连接失败或返回 429 时，日志里不再出现逐条「来源请求失败」WARN；默认 `info` 级别下只在所有来源都失败时看到一条「注册表的所有来源均失败（N 个来源）: ...」WARN。
3. 启动时如果所有来源暂时都拿不到注册表，日志为 INFO「暂时无法获取注册表，跳过测试版预加载」，不再把可选的后台预热打成 WARN。
4. WebUI「镜像」页的 raw 可用镜像只包含探测正文能解析为注册表的镜像；release 镜像探测校验响应为 ZIP 归档（以 `PK` 开头），不再把返回 HTML 错误页的代理列为可用。
5. 插件代码、FFI 总线、插件生命周期、分发优先级与线协议零修改；不新增配置项。

### 接口与配置

- 不新增接口；`GET /api/registry`、安装/更新/一键更新、`GET /api/mirrors` 的响应结构不变，失败时仍返回 HTTP 502 与 `{"ok": false, "message": "获取注册表失败: ..."}`。
- 不新增配置项；`config/example.toml` 与 WebUI 配置页无需改动。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/webui/registry.rs` | 删除 `fetch_with_fallback`；新增 `fetch_validated_with_fallback` 并行竞争并在任务内调用正文校验，失败逐条记 debug、全败记一条 WARN；新增 `parse_registry` 作为注册表正文校验唯一入口；`fetch_registry_with_mirrors` 直接返回校验后的 `Registry`；测试版 API 来源失败同样降为 debug 并在全败时汇总。 |
| `src/webui/mirrors.rs` | `probe_mirrors` 改为读取正文并调用校验函数，raw 用 `parse_registry`、release 检查 ZIP 魔数；探测延迟包含正文读取完成时间。 |
| `src/webui/mod.rs` | 引入 `debug` 日志；测试版预加载的注册表获取失败日志从 WARN 改为 INFO（来源层已负责单条 WARN 汇总）。 |
| `src/webui/tests.rs` | 用本地 mock HTTP 服务器改写来源竞争测试：坏正文被跳过且较慢的合法来源胜出、全坏正文返回错误、合法注册表解析、raw 探测正文校验；删除依赖外部 httpbin.org 的测试。 |
| 文档 | `docs/guide/webui.md` 镜像段、`docs/api/webui.md` 镜像与测试版接口说明、`CLAUDE.md` 插件商店镜像要点、`README.md` 功能摘要同步「按内容校验 + 失败日志聚合」。 |

### 语义决定

- **校验在来源任务内完成**：每个来源拿到 2xx 正文后立即解析，解析失败视为该来源失败，不阻塞其他来源；不会再把坏正文交给调用方。
- **全败才告警**：单个来源失败是并行竞争的常态（死镜像、限流），只写 debug；全部失败时写一条中文 WARN 并保留最后一个错误作为返回值。
- **raw 探测校验真实正文**：探测 `registry.json` 时解析为 `Registry`，避免「200 但内容是跳转页/错误页」的镜像进入可用列表；release 探测 `main.zip` 检查 ZIP 魔数 `PK`，不下载插件本体。
- **测试版 API 同规则**：并行请求 GitHub API 镜像时单来源失败只写 debug；403 仍保留「GitHub API 访问受限」的汇总错误语义，调用方按原有方式提示。

## 四、验收标准

1. `cargo check --all-targets` 通过，0 warning。
2. `cargo test` 全绿；新增/改写单测覆盖：坏正文来源被跳过且较慢合法来源胜出、所有来源正文无效时返回错误、合法注册表解析、raw 镜像探测正文校验、release 归档魔数校验。
3. `cargo fmt --check` 通过；`cargo clippy --all-targets -- -D warnings` 通过。
4. `cd docs && npm run docs:build` 通过。
5. 不新增配置项，旧配置无需改动即可启动；插件代码零修改；`git status` / `git diff --stat` 只包含本轮文件。

## 五、实施后记

### 实际改动

| 文件 | 改动量 | 说明 |
|---|---|---|
| `src/webui/registry.rs` | +53 / -30 | 删除 `fetch_with_fallback`，重写为 `fetch_validated_with_fallback`：来源任务内解析正文，单来源失败只写 debug，全败写一条中文 WARN 汇总；新增 `parse_registry` 作为注册表正文校验唯一入口；`fetch_registry_with_mirrors` 直接返回校验后的 `Registry`；测试版 API 来源失败同样降为 debug 并按最后一个错误汇总。 |
| `src/webui/mirrors.rs` | +35 / -7 | `probe_mirrors` 改为读取正文并调用校验函数；raw 用 `parse_registry` 校验，release 检查 ZIP 魔数 `PK`；探测延迟包含正文读取。 |
| `src/webui/mod.rs` | +2 / -2 | 引入 `debug` 日志；测试版预加载拿不到注册表时从 WARN 降为 INFO，避免与来源层汇总重复。 |
| `src/webui/tests.rs` | +53 / -30 | 用本地 mock 服务器验证坏正文被跳过且较慢合法来源胜出、全坏正文报错、全来源连接失败、空来源列表；新增注册表正文解析与镜像正文校验单测；删除依赖 httpbin.org 的外部网络测试。 |
| 文档（`docs/guide/webui.md`、`docs/api/webui.md`、`CLAUDE.md`、`README.md`） | +20 / -8（另更新测试数量） | 同步镜像探测正文校验、来源失败日志聚合与预加载 INFO 行为。 |
| `notes/features/2026-12-15-registry-source-validation.md`（新增） | 约 110 行 | 本轮选型、设计与实施记录。 |

### 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，0 warning |
| `cargo test` | 通过，82 passed（新增 `fetch_validated_with_fallback_skips_invalid_body`、`fetch_validated_with_fallback_rejects_all_invalid_bodies`、`parse_registry_rejects_empty_html_and_unrelated_json`、`mirror_probe_validates_response_body` 等，改写来源竞争测试） |
| `cargo fmt --check` | 通过 |
| `cargo clippy --all-targets -- -D warnings` | 通过，0 warning |
| `cd docs && npm run docs:build` | 通过（4.35s） |

### 已知取舍

- **全败仍保留一条 WARN**：单个镜像超时、限流或正文无效属于并行竞争常态，只写 debug；所有来源都失败时输出一条中文 WARN 汇总，并保留最后一个错误作为返回值，避免把真实故障完全静默。
- **raw 探测会读取注册表正文**：探测延迟包含正文读取完成时间；release 探测会读取 GitHub 归档响应用于检查 ZIP 魔数，测试归档很小，但每次健康检查仍多读少量字节。
- **测试版 API 不在来源层逐条告警**：并行请求 GitHub API 镜像时单来源失败只写 debug，全部失败由调用方（插件列表/测试版预加载）按上下文记录错误，403 仍保留「GitHub API 访问受限」的汇总语义。

### 刻意没做的部分

- 不做注册表结果缓存与并发请求合并（候选 B）：本轮先保证来源正文校验正确、日志不刷屏，缓存失效语义与版本列表新鲜度需要单独设计。
- 不改 WebUI 镜像页展示单个探测失败原因（候选 C）：不触碰 `app.js` 与样式，保持改动聚焦后端来源选择与日志。
- 不新增配置项、不删除默认镜像列表、不改 FFI 总线、插件生命周期、分发优先级与插件代码；未连接真实 GitHub/镜像做手工页面验证，来源竞争与正文校验由本地 mock HTTP 服务器单测覆盖。
