# 2026-12-11 插件加载诊断（让「文件在、没在跑」的原因出现在 WebUI 里）

## 方向判定

本日是「功能拓展」轮次。上一轮（`8882b96` 存活巡检）把「插件线程是否还在跑」做成了宿主的一等状态，
但只解决了**跑过之后退出**的那一半；**从来没跑起来**的那一半仍然是黑箱：文件躺在 `plugins/` 里，
WebUI 里要么看不到，要么只显示一句「⚠ 未运行」，具体原因只在日志里，而且日志会被后面的消息冲掉。

证据链：

1. `src/webui/plugins.rs:590` 的 `extract_plugin_name` 只认 `.dll` / `.so`，所以 `scan_plugins`
   永远扫不到 `.py` / `.jar` / `.js`。而 `PLUGIN_GUIDE.md` 写的是「扩展名和 feature 同时匹配才会被扫描……
   没开 `python-plugin` 时 .py 不会出现在 WebUI 插件列表里」，隐含的前提是开了 feature 就应该出现——
   实际上一行都不会出现，嵌入式插件在 WebUI 里既不能查看、也不能禁用/重载/删除。
2. `src/plugin/loader.rs` 的 `load_all` 把加载失败吞进 `error!` 日志后直接丢弃（`Err(e) => { error!(...) }`），
   `plugin::initialize` 拿到的只有成功项，宿主没有「谁没加载」这层状态。
3. 未导出 `plugin_main` 的原生库会返回一个 `enabled = false` 的 `PluginInfo`，但文件名被
   `make_info` 原样保留（`libfoo.dll` 而不是 `foo`），与 `plugin_name_of` 的口径不一致，
   于是它在 WebUI 里既对不上运行时信息，也对不上 `[[plugins.plugins]].name`。
4. feature 未编译时 `.py` 在 `is_plugin_file` 阶段就被过滤掉，用户得到的信息为零。

一句话：**插件目录里的文件与宿主认识的运行时之间，目前没有任何可观测的对应关系。**

## 候选切片

### 候选 A：插件加载诊断（选中）

- 用户可见行为：
  1. WebUI「已安装」页把 `plugins/` 下所有插件文件都列出来，包括 `.py` / `.jar` / `.js` 与
     `.disabled` 变体；嵌入式插件的禁用 / 启用 / 重载 / 删除按钮随即可用。
  2. 没跑起来的插件，徽章显示「ⓘ 加载失败」，鼠标悬停给出具体原因，条目里也直接显示一行中文说明：
     「未导出 plugin_main」「当前构建未启用 python-plugin feature」「auto_load = false 且未列入 ……」
     「运行时初始化失败: 加载动态库失败: ……」。
  3. 重载成功后原因消失、徽章回到「运行中」；重载失败时原因随错误一起刷新在条目上。
  4. 上传区接受 `.py` / `.jar` / `.js`，不再只认 `.dll` / `.so`。
- 涉及文件：`src/plugin/loader.rs`（`LoadReport` / `LoadFailure` / `LoadFailureKind`，
  `load_all` 返回成功项 + 失败项，`load_single` 收敛为 `Result<(PluginInfo, PluginHandle), LoadFailure>`）、
  `src/plugin/manager.rs`（`load_failures` 状态与三个入口）、`src/plugin/mod.rs`（初始化时接线）、
  `src/webui/plugins.rs`（扫描口径统一 + `load_error` 字段 + 上传扩展名）、
  `src/webui/index.html` / `app.js` / `style.css`（四种徽章与原因行）、docs 三处。
- 配置项变化：无。不新增配置段，也不新增 feature；沿用 `python-plugin` / `java-plugin` / `quickjs-plugin`。
- 预计改动量：后端约 200 行，前端约 25 行，测试约 45 行，文档约 35 行，合计 < 320 行。
- 风险：中低。扫描口径扩到嵌入式扩展名会改变「已安装」列表的内容（本来就该出现）；
  加载失败从「日志」变成「状态」意味着 `load_all` 的返回类型要整体重写，
  但好处是 `Option<PluginHandle>` 这层半成功状态被彻底删掉，不存在兼容补丁。

### 候选 B：上传插件后即时加载（免重启）

- 用户可见行为：`POST /api/plugins/upload` 落盘后立刻调用 `enable_plugin`，返回「已加载」而不是「重启后生效」。
- 涉及文件：`src/webui/plugins.rs`、`src/webui/app.js`、`docs/api/webui.md`、`PLUGIN_GUIDE.md`。
- 配置项变化：无。
- 预计改动量：约 80 行。
- 风险：中。覆盖一个正在运行的 `.dll` 必须先 `disable_plugin(force)` 再写文件，
  这套顺序与 `api_plugin_update` 高度重叠，等于把「换版本」的写路径复制一份；
  而且上传多文件时中途失败会留下半新半旧的状态。**本轮不做**：它需要先有 A 的失败原因，
  否则「上传了但没加载」仍然只能靠日志。

### 候选 C：优雅退出（Ctrl-C / SIGTERM → 按禁用契约释放插件）

- 用户可见行为：终端 Ctrl-C 时日志打印「正在释放资源」，插件依次收到 sentinel 退出，
  动态库正常 `dlclose`，而不是进程被直接掐断。
- 涉及文件：`src/main.rs`、`src/lib.rs`。
- 配置项变化：无。
- 预计改动量：约 120 行。
- 风险：中高。`main.rs` 的 `tokio::select!` 已经同时守着接收任务与重启信号，
  再塞一个信号分支容易把 `restart` 的进程内重建路径弄乱；Windows 控制台 Ctrl-C 与
  `axum::serve` 没有优雅停机句柄这两件事都需要单独验证。**本轮不做**：它只在退出那几秒可见，
  而 A 改的是稳态下「插件到底为什么没跑」这种每天都会遇到的可见性。

## 目标

把「插件文件」与「运行时实例」之间的对应关系做成可观测状态：目录里每个插件文件都能在 WebUI 里找到，
没跑起来的必须给出**结构化原因**，而不是只在日志里留一行。

## 用户可见行为

1. `plugins/` 下的 `.py` / `.jar` / `.js` 与 `.dll` / `.so` 一样出现在「已安装」列表，
   `.disabled` 变体显示为「禁用」。
2. 未运行的插件按原因分四种展示：
   - 文件启用但运行时在跑 → 「运行中」；
   - 文件启用、加载失败 → 「ⓘ 加载失败」+ 原因行（悬停同文案）；
   - 文件启用、线程曾退出 → 「⚠ 未运行」（上一轮的能力，保持不变）；
   - 文件已禁用 → 「已停止」。
3. 原因文案固定为中文四类：未导出 `plugin_main` / feature 未启用 / 白名单未列 / 运行时初始化失败（含底层错误）。
4. 重载成功即清除原因；重载失败用新原因覆盖旧原因。
5. 上传区接受 `.dll`、`.so`、`.py`、`.jar`、`.js`。

## 配置项

不新增。插件名口径统一为 `plugin::loader::plugin_name_from_file_name`（原生去掉 `.dll`/`.so` 与开头 `lib`，
嵌入式去掉扩展名），与 `PLUGIN_GUIDE.md` 的既有描述一致，不引入新字段、不改 `config/example.toml`。

## 涉及模块

- `src/plugin/loader.rs`：新增 `LoadReport`（成功项 + 失败项）、`LoadFailure`、`LoadFailureKind`；
  `is_plugin_file` 改为「宿主认识的全部扩展名」，feature 判断移到 `load_single`，
  由 `LoadFailureKind::FeatureDisabled` 表达；删除 `make_info` 与 `Option<PluginHandle>`。
- `src/plugin/manager.rs`：`PluginManager` 增加 `load_failures`（按名索引），
  `record_load_failure` / `clear_load_failure` / `load_failure_of` 三个入口；
  `enable_plugin` 失败时记录、成功时清除；`init_global_manager` 接收失败列表。
- `src/plugin/mod.rs`：`initialize` 打印「加载 N 个，M 个未能加载」并把失败交给管理器。
- `src/webui/plugins.rs`：`extract_plugin_name` 委托给加载器的统一口径；`PluginInfo` 增加
  `load_error`；`api_plugins` 合并管理器原因；上传扩展名由同一函数判定。
- `src/webui/index.html` / `app.js` / `style.css`：徽章四态与就地原因行。
- 文档：`docs/api/webui.md`、`docs/guide/plugin-system.md`、`PLUGIN_GUIDE.md`、`CLAUDE.md`、`README.md`。

## 语义决定

- **失败是一等数据，不是日志**：`load_all` 的返回值从「成功项」扩成 `LoadReport`，
  失败项带类型化原因。这样「重载失败」也能覆盖旧原因，不会出现「文件改了、提示还是旧的」。
- **扫描口径与加载口径共用一份函数**：名字、扩展名、`.disabled` 处理都走
  `plugin_name_from_file_name`，避免 WebUI 与宿主各算一套（现存 `libfoo.dll` 就对不上）。
- **feature 未启用不算「不认识」**：文件仍然列出来，原因是「当前构建未启用 xxx feature」。
  这正是候选 A 的价值所在——默认构建下用户能直接看到「要用 .py 得重新编译」。
- **不自动重试、不自动重启**：与上一轮一致，恢复动作只有「重载」。
- **保持 `active` / `enabled` 语义不变**：`load_error` 是第三维信息，不参与分发与阻断判断。

## 验收标准

1. `cargo check --all-targets` 通过，0 warning。
2. `cargo test` 全绿；新增单测：插件名口径（`libfoo.dll`/`foo.py`/`foo.jar`/`foo.js`/`foo.py.disabled`/`readme.txt`）、
   失败原因文案、管理器「记录 → 覆盖 → 清除」。
3. `cargo clippy --all-targets` 无新增警告。
4. `node --check src/webui/app.js` 通过。
5. `grep -rn "Option<PluginHandle>" src/plugin` 为空（半成功状态已删除）。
6. `cd docs && npm run docs:build` 通过。
7. `git status` 只包含本轮文件；commit message 用中文。

---

## 实施记录

- **加载器**：新增 `LoadReport` / `LoadFailure` / `LoadFailureKind`；`load_all` 返回成功项 + 失败项；
  四条加载路径（原生 / Python / JVM / QuickJS）收敛到 `start_runtime`，`load_single` 的
  `Result<(PluginInfo, Option<PluginHandle>), String>` 整体替换为
  `Result<(PluginInfo, PluginHandle), LoadFailure>`；feature 未启用不再静默跳过，而是
  `LoadFailureKind::FeatureDisabled`；插件命名收敛为 `plugin_name_from_file_name`，WebUI 与加载器共用。
- **管理器**：`PluginManager` 增加按名索引的 `load_failures`，提供 `record_load_failure` /
  `clear_load_failure` / `load_failure_of`；`enable_plugin` 成功即清除、失败即记录；
  `disable_plugin` 对「从未加载成功」的插件不再报错（只清记录），这样「ⓘ 加载失败」的条目也能正常禁用。
- **WebUI**：`/api/plugins` 增加可选字段 `load_error`；徽章四态（运行中 / ⓘ 加载失败 / ⚠ 未运行 / 已停止）；
  条目内就地显示原因；上传接受五种扩展名；`extract_plugin_name` 委托给加载器的命名口径。
- **测试**：新增 5 个（命名覆盖四种运行时、失败原因文案、管理器记录/覆盖/清除、未加载插件禁用），
  并把原来按平台条件编译的命名测试改成平台无关的完整用例。

## 验收结果

| 命令 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过，0 warning |
| `cargo test` | 53 passed（新增 5 个） |
| `cargo clippy --all-targets` | 0 warning |
| `node --check src/webui/app.js` | 通过 |
| `cargo check --features java-plugin` | 通过 |
| `cd docs && npm run docs:build` | 构建成功（6.66s） |
| `grep -rn "Option<PluginHandle>" src` | 空 |

## 改动量说明

代码约 620 行变更（`loader.rs` 515 行，其中约 230 行是删除四份重复的加载路径；
`manager.rs` 90、`plugin/mod.rs` 22、`webui/plugins.rs` 46、`tests.rs` 70，前端约 20），
文档 68 行。超出 400 行指导线的主要原因是加载器的「半成功状态」必须整体替换，
不是能拆成两轮的局部改动；没有留下未完成的剩余部分。

## 刻意不做

- **上传后即时加载**（候选 B）：覆盖正在运行的 `.dll` 要先强制禁用再落盘，与「换版本」的写路径重复。
- **优雅退出**（候选 C）：要动 `main.rs` 的 `select!` 循环与重启路径，且只在退出那几秒可见。
- **失败重试 / 自动重启**：与存活巡检的取舍一致，恢复仍只交给人点「重载」。
- **不改 `config/example.toml` 与配置页**：本轮不新增配置字段，feature flag 沿用既有三个。
