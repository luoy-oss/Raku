# 2026-12-29 · WebUI 重启自动刷新与操作按钮状态归位

## 一、三个候选切片

### 候选 A：重启后自动等待新实例并刷新，同时修正确认弹窗按钮状态污染（本次选中）

- **用户可见行为**：在插件商店安装/更新插件时，「安装中... / 更新中...」只出现在被点击的操作按钮上，失败或请求异常会恢复原按钮文案；确认弹窗按钮始终保持「确认」，不再残留「更新中...」误导下一次重启确认。点击右上角「重启」后，页面显示重启进度并轮询 `/api/status` 的实例标识，旧实例退出期间自动重试，新实例就绪后自动刷新页面，无需手动按 F5；60 秒超时或令牌变更时给出明确提示。
- **涉及文件**：`src/webui/app.js`（重写安装/更新按钮状态与重启轮询流程）、`src/webui/index.html`、`src/webui/style.css`、`src/webui/mod.rs`、`src/webui/plugins.rs`、`src/webui/tests.rs`、`src/webui/upload.rs`、`docs/api/webui.md`、`docs/guide/webui.md`、`CLAUDE.md`。
- **配置项变化**：无新增配置字段，不改 `config/example.toml` 与 WebUI 配置页。
- **预计改动量**：后端约 25 行（含单测），前端约 180 行，样式约 12 行，文档约 45 行，合计约 260 行。
- **风险**：低到中。只改 WebUI 状态接口字段与前端交互，不触碰 FFI 总线、插件生命周期、分发优先级与插件代码；重启判定依赖 `instance_id` 每次启动变化，需要旧 WebUI 先退出再由新实例响应，重启窗口期连接失败按预期重试。

### 候选 B：WebUI 视觉去模板化（重设主题、字体与动效）

- **用户可见行为**：减少紫粉渐变、悬浮动效与 emoji 装饰，换成更克制的工程控制台视觉风格，并去掉 Google Fonts 外链改为本地字体栈。
- **涉及文件**：`src/webui/style.css`、`src/webui/index.html`。
- **配置项变化**：无。
- **预计改动量**：约 300~500 行 CSS/HTML。
- **风险**：中。视觉验收主观、容易影响现有布局与响应式；需要单独一轮对照页面完整走查，本轮先不混入功能修复。

### 候选 C：配置页直接编辑 `[[plugins.plugins]]` 插件条目

- **用户可见行为**：在配置页增删插件白名单条目并修改 priority / block_enabled，不必切到原始 TOML。
- **涉及文件**：`src/webui/index.html`、`src/webui/app.js`、`src/webui/config_api.rs`。
- **配置项变化**：无新字段，复用已有数组。
- **预计改动量**：约 250 行。
- **风险**：中。插件页已经能改单个插件优先级与阻断，配置页再维护一份数组表单容易在 JSON 补丁合并时覆盖未展示条目；原始 TOML 编辑器已能兜底，价值低于重启/操作反馈修复。

## 二、选型结论

仓库已在 `ff9eda9` 完成「上传插件后立即替换并加载」，新插件不再需要重启生效；但同一方向里重启交互仍有两个未覆盖的缺陷：
1. 安装/更新插件时异步函数用全局 `event.target` 取按钮，确认弹窗点击后这个目标其实是弹窗「确认」按钮，结果把确认按钮改成「安装中... / 更新中...」且不恢复，下一次点击重启弹出的确认框就显示「更新中...」；
2. 重启流程只在 SSE 连接断开后固定 3 秒 `location.reload()`，若进程仍在初始化（Napcat 连接、插件加载），浏览器会加载失败，只能手动 F5。

这两个问题都在 WebUI 前端交互层，垂直打通「插件操作按钮状态 → 确认弹窗 → 重启等待 → 自动刷新」一轮可完整验收，选候选 A。候选 B 的视觉重构与候选 C 的配置表单编辑均留待后续单独切片。

## 三、设计

### 目标

1. 安装/更新插件的忙碌文案与禁用状态只作用于被点击的商店操作按钮；失败或异常恢复原文案，确认弹窗按钮始终为「确认」。
2. 重启请求成功后页面轮询 `/api/status` 的 `instance_id`（每次 WebUI 启动生成的毫秒时间戳）；连接失败自动重试，检测到新实例后自动刷新页面，超时 60 秒给出错误提示并恢复重启按钮。
3. 重启后若 `[webui].token` 为空导致令牌变化，轮询收到 401 时提示使用启动日志中的新访问地址，而不是无限重试。
4. 后端 `/api/status` 增加 `instance_id` 字段，与既有 `start_timestamp` 并存，完全向后兼容。

### 接口变化

`GET /api/status` 新增字段：

```json
{
  "start_timestamp": 1797000000,
  "instance_id": 1797000000123
}
```

无新增端点，`/api/restart` 与 `/api/restart-progress` 保持原行为；前端改为通过 `/api/status` 轮询判断新实例就绪。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/webui/mod.rs`、`src/webui/plugins.rs` | `WebuiState` 与 `StatusResponse` 增加 `instance_id`，启动时取同一时刻的秒/毫秒时间戳 |
| `src/webui/app.js` | 删除使用全局 `event.target` 的旧按钮处理与重启 SSE 监听；新增按钮忙碌/恢复辅助、重启实例轮询与面板状态更新 |
| `src/webui/index.html`、`src/webui/style.css` | 重启面板标题可随状态切换，新增稳定态图标停止旋转与重启按钮禁用态样式 |
| `src/webui/tests.rs`、`src/webui/upload.rs` | 同步测试状态构造，新增 `/api/status` 序列化实例标识单测 |
| 文档 | `docs/api/webui.md`、`docs/guide/webui.md`、`CLAUDE.md` 同步实例标识、重启轮询与按钮状态说明 |

### 边界与兼容

- 不新增配置项、不新增依赖、不改 FFI 总线、插件生命周期、分发优先级与插件代码；
- 旧字段 `start_timestamp` 与既有接口格式不变；
- 重启超时或失败时保留面板提示并恢复重启按钮，不阻塞用户手动操作。

## 四、验收标准

1. `cargo check --all-targets` 通过；
2. `cargo test` 全绿（新增 `webui::tests::status_response_exposes_instance_id_for_restart_detection`）；
3. `node --check src/webui/app.js` 通过；
4. `cd docs && npm run docs:build` 通过；
5. `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 保持基线全绿；
6. 提交前 `git status` / `git diff --stat` 只包含本轮文件。

## 五、刻意不做

- 不做 WebUI 视觉去模板化重构（候选 B）；
- 不做配置页插件条目编辑（候选 C）；
- 不改重启信号机制（`main.rs` 的进程重启/重新初始化流程）与插件安装/上传后端路径；
- 不持久化自动生成的 WebUI token，令牌变化时只给出提示。

## 六、实施后记

### 实际改动

| 文件 | 改动量 | 说明 |
|---|---|---|
| `src/webui/mod.rs` | +11/-4 | `WebuiState` 与 `StatusResponse` 增加 `instance_id`，启动时复用同一时刻的 `SystemTime` |
| `src/webui/plugins.rs` | +1 | `/api/status` 返回 `instance_id` |
| `src/webui/app.js` | +157/-75 | 按钮忙碌态改由调用方传入 `this`；重写 `updatePlugin`/`installPlugin` 失败恢复；重写重启流程为 `/api/status` 实例轮询并处理 401 与超时 |
| `src/webui/index.html`、`src/webui/style.css` | +13/-1 | 重启面板标题 id、稳定态图标停止旋转、重启按钮禁用态样式（样式文件保持 LF 行尾） |
| `src/webui/tests.rs`、`src/webui/upload.rs` | +19 | 同步状态构造并新增实例标识序列化单测 |
| 文档 | +约 45 行 | `docs/api/webui.md`、`docs/guide/webui.md`、`CLAUDE.md` 同步接口字段、重启轮询流程与按钮状态说明 |

### 验收结果

| 命令 / 检查 | 结果 |
|---|---|
| `cargo check --all-targets` | 通过（0 error） |
| `cargo test` | 120 passed，0 failed（新增状态实例标识测试） |
| `node --check src/webui/app.js` | 通过 |
| `cargo fmt --check` | 通过 |
| `cargo clippy --all-targets -- -D warnings` | 通过 |
| `cd docs && npm run docs:build` | 通过（6.39s） |
| `git diff --check` | 通过 |

### 已知取舍与刻意没做

- 重启期间 60 秒内若新实例仍未回来，保留错误提示并恢复重启按钮，不自动再次发送重启请求；
- `[webui].token` 留空时重启生成的新 token 无法从旧页面获知，只提示查看启动日志中的新访问地址；
- 不做 WebUI 视觉去模板化（候选 B）与配置页插件条目编辑（候选 C）；不改插件/重启后端信号流程。
