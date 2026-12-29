# 2026-12-29 · WebUI 上传插件后立即生效（支持全部五种插件文件）

## 一、三个候选切片

### 候选 A：上传插件后在生命周期事务内替换并立即加载（本次选中）

- **用户可见行为**：在 WebUI「已安装」页拖拽或选择 `.dll` / `.so` / `.py` / `.jar` / `.js`（以及 `.disabled`）插件文件后，宿主先停止同名旧实例（最多等 5 秒），再原子替换旧文件并立即加载新实例，不再需要点「重载」或重启宿主；加载失败时文件保留，条目直接显示「ⓘ 加载失败」与原因。此前上传区前端只接受 `.dll` / `.so`，与后端、文档宣称的五种格式不一致；覆盖同名运行中插件时直接写文件，也没有走 `PluginLifecycle` 事务。
- **涉及文件**：新增 `src/webui/upload.rs`（上传目标校验、上传事务与 API 处理器 + 最小单测）；`src/webui/plugins.rs` 移除旧上传处理器；`src/webui/update.rs` 把 `ReplaceRequest` 的版本改为可选并提供上传文案；`src/webui/registry.rs` 同步安装调用点；`src/webui/mod.rs` 装配模块；`src/webui/app.js` 上传过滤与刷新；`README.md`、`CLAUDE.md`、`PLUGIN_GUIDE.md`、`docs/guide/webui.md`、`docs/api/webui.md`。
- **配置项变化**：无新增配置字段，不改 `config/example.toml` 与 WebUI 配置页。
- **预计改动量**：后端约 190 行（含单测），前端约 25 行，文档约 35 行，合计约 250 行。
- **风险**：低到中。上传纳入现有 `PluginLifecycle` 串行事务，停止旧实例等待在管理器锁之外完成，不触碰 FFI 总线、分发优先级与插件代码；文件替换复用已有的临时文件 + 备份回滚实现，替换失败保留旧文件；仅多文件上传时逐个文件串行处理，失败会随响应汇总返回。

### 候选 B：WebUI 配置页直接编辑 `[[plugins.plugins]]` 插件条目

- **用户可见行为**：配置页可以增删插件白名单条目并修改 priority / block_enabled，不用切到原始 TOML。
- **涉及文件**：`src/webui/index.html`、`src/webui/app.js`、`src/webui/config_api.rs`。
- **配置项变化**：无新字段，复用已有数组。
- **预计改动量**：约 250 行。
- **风险**：中。插件页已能改单插件优先级/阻断，配置页再维护一份数组表单容易在 JSON 补丁合并时覆盖未展示条目，原始 TOML 编辑器已能兜底，价值低于上传即生效，因此先不做。

### 候选 C：日志页按级别与目标在服务端筛选

- **用户可见行为**：`/api/logs` 支持 `level` / `target` 查询参数，历史日志文件与实时缓冲共用服务端筛选。
- **涉及文件**：`src/utils/logger.rs`、`src/webui/logs.rs`、`src/webui/config_api.rs`、`src/webui/app.js`、`src/webui/index.html`。
- **配置项变化**：无。
- **预计改动量**：约 220 行。
- **风险**：低到中。前端已有级别/关键词筛选，服务端筛选只减少传输量；不如上传后必须重启这一实际使用阻塞明显，因此延后。

## 二、选型结论

仓库已经为安装、更新、删除、重载建立了统一的 `PluginLifecycle` 事务与原子替换路径，但手动上传是唯一仍停留在「直接写文件 + 重启后生效」的写入口，且前端过滤把 `.py` / `.jar` / `.js` 全部拦掉，与文档中的五种插件格式不一致。选候选 A：把上传并入同一条换版写路径并立即加载，垂直打通「上传 → 替换 → 加载 → 列表状态」这一轮可以完整验收。

## 三、设计

### 目标

1. 上传 `.dll` / `.so` / `.py` / `.jar` / `.js` 插件文件后立即保存并加载，无需重启或手动重载；
2. 上传同名插件时先停止旧实例，再原子替换文件并加载新实例，等待线程退出不占住管理器锁；
3. 上传 `.disabled` 文件只落盘禁用，不加载；加载失败时文件保留并在条目上显示原因；
4. 多文件上传逐个处理并汇总结果，非法文件名返回明确错误。

### 接口

`POST /api/plugins/upload`（multipart 字段名 `file`）行为变化：

- 接受 `.dll` / `.so` / `.py` / `.jar` / `.js` 以及对应的 `.disabled` 纯文件名；含 `/`、`\` 或 `..` 的文件名被拒绝；
- 每个有效文件在 `PluginLifecycle` 事务内执行：停止同名旧实例（最多 5 秒，旧线程未退出也继续）→ 原子替换旧文件（失败回滚）→ 非 `.disabled` 文件立即加载；
- 响应仍为 `{ "ok": bool, "message": string }`：全部成功返回 200，任一文件失败返回 500，没有任何有效文件返回 400；消息按文件汇总保存/加载结果；
- 手动上传没有注册表版本号，不写入 `.versions.json`。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/webui/upload.rs`（新增） | 上传目标校验（文件名 → 插件名/是否加载）、上传事务封装与 `/api/plugins/upload` 处理器；最小单测 |
| `src/webui/plugins.rs` | 删除旧 `api_plugin_upload` |
| `src/webui/update.rs` | `ReplaceRequest.version` 改为 `Option<&str>`，无版本号时消息不带 `v...` 且不写版本文件；新增 `UPLOAD_WORDING`（在 upload 模块中定义） |
| `src/webui/registry.rs` | 安装调用点传入 `Some(&version.version)` |
| `src/webui/mod.rs` | 注册 `upload` 模块与导入 |
| `src/webui/app.js` | 上传过滤接受五种插件扩展名与 `.disabled`，请求结束刷新插件列表 |
| 文档 | `README.md`、`CLAUDE.md`、`PLUGIN_GUIDE.md`、`docs/guide/webui.md`、`docs/api/webui.md` |

### 边界与兼容

- 不新增配置项、不新增依赖、不改 FFI 总线、插件生命周期语义、分发优先级与插件代码；
- 复用 `replace_and_reload` / `replace_plugin_file` 的原子替换与备份回滚；
- 上传失败时旧文件保持不变；加载失败只记录失败原因，不删除已落盘文件。

## 四、验收标准

1. `cargo check --all-targets` 通过；
2. `cargo test` 通过，新增 `webui::upload` 单测覆盖五种扩展名与 `.disabled` 判定、拒绝路径式文件名、禁用文件落盘并清理旧启用文件、有效但不可加载文件落盘并返回加载失败原因；
3. `node --check src/webui/app.js` 通过；
4. `cd docs && npm run docs:build` 通过；
5. `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 保持基线全绿；
6. 提交前 `git status` / `git diff --stat` 只包含本轮文件。

## 五、刻意不做

- 不做配置页插件条目编辑（候选 B）；
- 不做日志服务端筛选（候选 C）；
- 不提供上传内容的大小/格式深度校验，也不解析插件内嵌版本号；
- 不改插件商店安装/更新逻辑与分发优先级。

## 六、实施后记

### 实际改动

| 文件 | 改动量 | 说明 |
|---|---|---|
| `src/webui/upload.rs`（新增） | 约 285 行（含 3 个单测） | 上传目标校验（五种扩展名 + `.disabled`）、`save_uploaded_plugin` 复用 `replace_and_reload`、多文件汇总与 `/api/plugins/upload` 处理器 |
| `src/webui/plugins.rs` | -48 | 删除旧的直接写文件上传处理器 |
| `src/webui/update.rs` | +约 25 | `ReplaceRequest.version` 改为可选；新增 `UPLOAD_WORDING`；无版本号时消息不带版本标签且不写 `.versions.json` |
| `src/webui/registry.rs` | 2 | 商店安装调用点传入 `Some(&version.version)` |
| `src/webui/mod.rs` | +2 | 注册 `upload` 模块并导入处理器 |
| `src/webui/app.js` | +约 20 | 上传过滤接受五种扩展名与 `.disabled`，请求结束刷新插件列表与状态 |
| 文档 | 约 30 行 | `README.md`、`CLAUDE.md`、`PLUGIN_GUIDE.md`、`docs/guide/webui.md`、`docs/api/webui.md` 同步上传即加载、`.disabled` 只保存与响应状态码 |

### 验收结果

| 命令 / 检查 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过（0 warning） |
| `cargo test` | 119 passed；新增 `webui::upload` 3 个测试（上传目标校验、禁用态落盘并清理旧启用文件、无效插件落盘并记录加载失败原因） |
| `node --check src/webui/app.js` | 通过 |
| `cargo fmt --check` | 通过 |
| `cargo clippy --all-targets -- -D warnings` | 通过 |
| `cd docs && npm run docs:build` | 通过（6.85s） |
| `git diff --check` | 通过 |

### 已知取舍与刻意没做

- 手动上传不写入 `.versions.json`：上传文件本身不携带注册表版本号，原已安装插件的版本记录保持不变；
- 上传有效文件但内容无法加载时，接口仍返回 200 与「上传成功，但自动加载失败」消息，文件保留并在插件列表显示「ⓘ 加载失败」；
- 多文件上传逐个在生命周期事务内处理，任一文件失败时整批响应 `ok: false`（HTTP 500）且消息汇总成功与失败结果；没有任何有效插件文件时返回 400；
- 不做配置页插件条目编辑（候选 B）与日志服务端筛选（候选 C）；不改插件商店安装/更新、分发优先级与 FFI 总线。
