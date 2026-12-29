# 2026-12-29 · WebUI 历史日志文件回看

## 一、三个候选切片

### 候选 A：WebUI 日志页列出并回看已落盘的历史日志文件（本次选中）

- **用户可见行为**：`[logging].dir` 下的日志文件按启动时刻命名，轮转后还有 `.log.1`；此前 WebUI「日志」页只能看内存里最后 1000 行，重启或超出缓冲后只能去服务器目录翻文件。新增后，日志页出现来源下拉框：默认为实时日志，另外列出该目录下所有 `luo9-*.log` 与轮转备份，标注当前写入文件与大小、修改时间；选中后显示该文件末尾最多 1000 行（可截断提示），继续沿用级别/关键词筛选、自动滚动、清屏与复制。
- **涉及文件**：`src/utils/logger.rs`（记录启动日志目录与当前日志文件名）、新增 `src/webui/logs.rs`（文件名校验、目录列表、尾部读取与两个 API）、`src/webui/mod.rs`（路由装配）、`src/webui/index.html` 与 `src/webui/app.js`（日志页来源下拉与历史文件加载）、`README.md` / `CLAUDE.md` / `docs/guide/webui.md` / `docs/api/webui.md` / `docs/guide/configuration.md`。
- **配置项变化**：无新增字段。继续使用现有 `[logging].dir`；目录在进程启动初始化日志系统时确定，配置页修改后仍需重启生效。
- **预计改动量**：后端约 200 行（含最小单测），前端约 100 行，文档约 35 行，合计约 330 行。
- **风险**：低到中。主要风险是任意文件读取与浏览器卡顿：文件名只接受 `luo9-` 前缀且后缀为 `.log` 或 `.log.<数字>` 的纯文件名（拒绝路径分隔符与 `..`），只列出目录内普通文件；读取只取文件末尾 512 KiB 再截最后若干行，不会把 32 MiB 日志整份读进内存或页面。不触碰插件总线、生命周期与分发逻辑。

### 候选 B：WebUI 配置页支持编辑 `[[plugins.plugins]]` 插件条目

- **用户可见行为**：配置页直接增删插件白名单条目与 priority/block_enabled。
- **涉及文件**：`src/webui/index.html`、`src/webui/app.js`、`src/webui/config_api.rs`。
- **配置项变化**：无新字段，复用已有 `[[plugins.plugins]]` 数组。
- **预计改动量**：约 250 行。
- **风险**：中。插件优先级/阻断在「已安装」页已经可以改，配置页再维护一份表单会与插件页重复且容易在 JSON 补丁合并时覆盖未展示条目；完整条目已有原始 TOML 编辑器兜底，因此先不做。

### 候选 C：日志页按精确级别与来源目标服务端筛选

- **用户可见行为**：`/api/logs` 增加 `level` / `target` 查询参数，前端筛选选项更细。
- **涉及文件**：`src/utils/logger.rs`、`src/webui/config_api.rs`、`src/webui/app.js`、`src/webui/index.html`。
- **配置项变化**：无。
- **预计改动量**：约 200 行。
- **风险**：低到中。需要解析日志文本或改造缓冲结构；它只改善内存缓冲内的筛选，不解决重启/溢出后看不到历史日志这一更大的缺口，因此延后。

## 二、选型结论

最近的统一日志改动已把宿主与插件日志落盘为 `luo9-YYYYMMDD-HHMMSS-毫秒.log` 并支持轮转，但 WebUI 仍只能看内存缓冲的最后 1000 行，历史文件对用户不可见。选候选 A：打通「日志目录 → 安全文件列表 → 尾部读取 API → 日志页来源切换」这条垂直链路，不改配置结构与插件体系，一轮可以完整验收。

## 三、设计

### 目标

1. 日志页可以查看 `[logging].dir` 下的历史日志文件，而不仅是内存中的最后 1000 行；
2. 只暴露宿主自己生成的日志文件，拒绝路径穿越与任意文件读取；
3. 浏览器只加载文件尾部，限制内存与网络开销；
4. 实时日志的增量、级别/关键词筛选、复制与自动刷新行为保持不变。

### 接口

- `GET /api/logs/files`：返回 `{ "dir": "logs", "files": [{ "name": "luo9-....log", "size": 1234, "modified_at": 1798529680, "current": true }] }`。只包含目录内普通文件且文件名符合 `luo9-<字母数字/下划线/连字符>.log` 或 `luo9-<...>.log.<数字>`；按修改时间从新到旧排序。
- `GET /api/logs/file?name=<文件名>&lines=<行数>`：返回 `{ "name": ..., "content": ..., "size": ..., "truncated": bool }`。`lines` 缺省 1000，范围 1–5000；只读取文件末尾 512 KiB 内的内容并取最后 `lines` 行；文件名非法返回 400，文件不存在返回 404，日志系统未初始化返回 500。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/utils/logger.rs` | 初始化时记录日志目录；暴露日志目录与当前日志文件名给 WebUI |
| `src/webui/logs.rs`（新增） | 文件名白名单、目录列表、尾部读取与单测；两个 API 处理器 |
| `src/webui/mod.rs` | 注册模块、路由与 `use self::logs::*` |
| `src/webui/index.html`、`src/webui/app.js` | 日志页新增来源下拉；切换历史文件时停止实时轮询，复用现有筛选与复制 |
| 文档 | `README.md`、`CLAUDE.md`、`docs/guide/webui.md`、`docs/api/webui.md`、`docs/guide/configuration.md` |

### 边界与兼容

- 不新增配置项，不改 `config/example.toml` 与配置页字段；
- 不新增依赖，不改 FFI 总线、插件生命周期、分发优先级与插件代码；
- 日志文件名规则只认宿主生成格式，不暴露同目录里的任意文件；
- 日志文件创建失败时 `/api/logs/files` 返回空列表，不影响实时日志；
- 配置页修改 `[logging].dir` 后需重启，WebUI 历史列表读取启动时确定的目录。

## 四、验收标准

1. `cargo check --all-targets` 通过；
2. `cargo test` 通过，新增 `webui::logs` 单测覆盖文件名校验、列表排序与当前标记、尾部截断；
3. `cd docs && npm run docs:build` 通过；
4. 人工核对：日志页默认实时日志行为不变；选择历史文件可显示末尾内容且不继续轮询；
5. 提交前 `git status` / `git diff --stat` 只包含本轮文件。

## 五、刻意不做

- 不做配置页插件条目编辑（候选 B）；
- 不做服务端日志级别/目标筛选（候选 C）；
- 不提供整文件下载与删除历史日志；
- 不改插件自身日志文件与管理台。

## 六、实施后记

### 实际改动

| 文件 | 改动量 | 说明 |
|---|---|---|
| `src/utils/logger.rs` | +18 | 记录启动日志目录；暴露 `log_dir()` / `current_file_name()` 给 WebUI |
| `src/webui/logs.rs`（新增） | 约 266 行（含 3 个单测） | 文件名校验、目录列表排序与当前标记、尾部读取；`/api/logs/files` 与 `/api/logs/file` |
| `src/webui/mod.rs` | +4 | 注册模块与两条路由 |
| `src/webui/index.html` | +3 | 日志页来源下拉框 |
| `src/webui/app.js` | +92 | 历史文件列表加载、选择后加载末尾内容并暂停实时轮询、现有筛选/复制继续复用 |
| `README.md`、`CLAUDE.md`、`docs/` | 约 50 行 | 同步日志页说明、API 端点与接口文档、配置目录重启说明、测试数 |

### 验收结果

| 命令 / 检查 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过（0 warning） |
| `cargo test --lib` | 107 passed；新增 `webui::logs` 3 个测试（文件名校验、列表排序与当前标记、尾部截断与半行丢弃） |
| `node --check src/webui/app.js` | 通过 |
| `cd docs && npm run docs:build` | 通过（7.94s） |
| `rustfmt --edition 2024 --check src/webui/logs.rs src/utils/logger.rs` | 通过；仓库既有 `plugin/task.rs`、`plugin/task_cron.rs`、`webui/update.rs` 存在历史格式差异，未顺手改动 |
| `git diff --check` | 通过 |

### 已知取舍与刻意没做

- 文件列表只认 `luo9-` 前缀的 `.log` 与 `.log.<数字>` 普通文件，符号链接会被过滤；读取只取文件末尾 512 KiB、最多 5000 行，前端默认取最后 1000 行并提示截断；
- 不提供整文件下载与删除历史日志，也不做服务端日志级别/目标筛选与配置页插件条目编辑；
- 日志目录在启动初始化日志系统时确定，配置页修改 `[logging].dir` 后仍需重启生效。
