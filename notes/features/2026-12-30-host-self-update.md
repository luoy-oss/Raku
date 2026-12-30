# 2026-12-30 · WebUI 宿主自更新（快捷更新二进制，免重新编译）

## 一、三个候选切片

### 候选 A：WebUI 一键检查并更新宿主二进制（本次选中）

- **用户可见行为**：WebUI 右上角新增「更新」按钮。点击后检查 GitHub Release（仓库 `luo9-bot/luo9_bot`）中比当前版本新的发布，确认后复用现有镜像加速与下载进度面板下载当前平台二进制（Windows `luo9_bot.exe`、Linux `luo9_bot`），校验可执行文件魔数后暂存为当前程序同目录的 `<程序名>.new`，随后复用现有重启流程完成替换：Linux 原子覆盖后 exec 新进程；Windows 将旧程序改名备份、换入新文件并拉起新进程。失败时保留旧程序不重启，提示具体原因。不再需要拉仓库、`cargo run --release`。
- **涉及文件**：新增 `src/self_update.rs`（校验、暂存、替换与旧备份清理）；新增 `src/webui/host_update.rs`（Release 选择、检查与下载接口）；`src/lib.rs`、`src/main.rs`（重启时应用暂存更新与 Windows 拉起新进程）；`src/webui/mod.rs`（路由与模块声明）、`src/webui/app.js`、`src/webui/index.html`（按钮与更新流程）；测试与文档。
- **配置项变化**：无新增配置字段，不改 `config/example.toml` 与 WebUI 配置页；不新增依赖。
- **预计改动量**：后端约 220 行（含单测），前端约 90 行，文档约 60 行，合计约 370 行。
- **风险**：中。仅 Windows/Linux x86_64 有对应发布产物（与现有 GitHub workflow 一致），其他平台返回明确提示；下载仍走现有镜像与 HTTPS，校验只做大小与可执行文件魔数（发布流程当前没有校验和文件）；Windows 替换依赖“运行中的可执行文件可改名”行为，失败会回滚旧文件；不触碰 FFI 总线、插件生命周期与分发优先级。

### 候选 B：启动时后台自动检查更新并只在 WebUI 提示

- **用户可见行为**：宿主启动后在后台定时请求 GitHub Release，有新版本时在 WebUI 显示红点或日志提示，但仍需用户手动下载替换。
- **涉及文件**：`src/webui/mod.rs`、`src/webui/plugins.rs`、`src/webui/app.js`、文档。
- **配置项变化**：无（或需新增开关控制是否联网检查）。
- **预计改动量**：约 120 行。
- **风险**：低；但只做提示不做安装，用户仍要自己下载替换，价值低于端到端一键更新；且启动即联网、额外轮询带来 GitHub API 限流风险。选 A 后检查接口已具备，后续如需自动提示可再单独接入。

### 候选 C：`luo9_bot --self-update` 命令行自更新子命令

- **用户可见行为**：在终端执行 `luo9_bot --self-update` 下载并替换当前程序，不依赖 WebUI。
- **涉及文件**：`src/main.rs`、新增命令行更新模块、文档。
- **配置项变化**：无。
- **预计改动量**：约 150 行。
- **风险**：中。需要新写一套交互式下载进度与镜像选择逻辑，与 WebUI 现有镜像健康检查、下载竞争、进度推送重复；本轮先做 WebUI 端到端更新，命令行入口留待后续需要时复用同一暂存/替换模块。

## 二、选型结论

当前仓库已有插件商店更新、一键更新插件、插件上传热加载和宿主重启，但都不包含“更新宿主程序二进制本身”：`src/main.rs` 只会在原可执行文件上重新初始化/exec，WebUI 也没有检查或下载宿主发布的入口。因此该方向尚未实现，直接选候选 A：在现有重启、镜像与下载进度体系上补全「检查版本 → 下载校验 → 暂存 → 重启替换」完整闭环，一轮可验收；候选 B、C 先不做。

## 三、设计

### 目标

1. WebUI 头部新增「更新」按钮，点击调用检查接口；没有新版本时提示当前已是最新，有新版本时展示当前/最新版本并确认。
2. 宿主发布仓库固定为 `luo9-bot/luo9_bot`，读取 GitHub Releases 列表；当前版本为预发布（含 `-`）时可选预发布，否则只考虑稳定版；只选择包含当前平台资产且版本号更新的最高版本。
3. 下载复用现有 release 镜像方案与 `download_with_ranking` 并行竞争、速度记录与 SSE 进度面板（分组名「宿主更新」）；完整下载后校验最小长度与可执行文件魔数（Windows `MZ`、Linux `\x7fELF`），再原子写入当前可执行文件旁的 `<文件名>.new` 并设置可执行权限。
4. 前端在暂存成功后调用现有 `/api/restart` 并复用实例轮询等待新进程；重启信号处理时在 `ctx.shutdown()` 后应用暂存文件：Linux 直接 rename 覆盖并通过现有 exec 拉起新二进制；Windows 将旧程序改名为 `.old`、换入新文件、以独立进程启动新程序并退出旧进程，新进程启动时短暂延时避开旧进程端口占用。

### 接口变化

`GET /api/host-update/check`：

```json
{
  "ok": true,
  "has_update": true,
  "current_version": "0.1.0-beta.26",
  "latest_version": "0.1.0-beta.27",
  "latest_tag": "v0.1.0-beta.27",
  "published_at": "2026-12-30T00:00:00Z",
  "asset_name": "luo9_bot.exe",
  "download_size": 12345678
}
```

无更新时 `has_update = false`，仅返回 `ok/current_version/asset_name`。

`POST /api/host-update/apply`：重新检查并下载最新发布，成功后返回 `{"ok":true,"message":"宿主更新 vX 已下载并暂存，重启后生效"}`；已是最新返回 400，检查来源失败返回 502，下载/校验/落盘失败返回 502/500，失败不改动现有程序。

### 涉及模块

| 模块 | 改动 |
|---|---|
| `src/self_update.rs`（新增） | 平台资产名、二进制校验、暂存写入、暂存应用与旧备份清理 |
| `src/webui/host_update.rs`（新增） | Release 列表拉取与版本筛选、检查/应用接口、下载与进度推送、单测 |
| `src/lib.rs`、`src/main.rs` | 注册模块；重启信号后应用暂存更新；Windows 更新后启动新进程并延时避开端口竞争 |
| `src/webui/mod.rs` | 声明模块、注册两条路由 |
| `src/webui/app.js`、`src/webui/index.html` | 头部「更新」按钮、检查/确认/下载/重启流程，重启等待时禁用两个按钮 |
| 文档 | README、CLAUDE.md、docs/api/webui.md、docs/guide/webui.md、docs/guide/deployment.md |

### 边界与兼容

- 不新增配置项、不新增依赖、不改 FFI 总线/插件生命周期/分发优先级/插件代码；
- 不支持自动替换的平台（如 macOS、非 x86_64）在检查与下载时返回明确中文提示；
- 更新失败不重启、不破坏旧程序；手动重启时若存在已暂存更新也会应用，符合“暂存待重启生效”的语义。

## 四、验收标准

1. `cargo check --all-targets` 通过；
2. `cargo test` 全绿（新增 Release 选择、二进制校验、暂存路径单测）；
3. `node --check src/webui/app.js` 通过；
4. `cd docs && npm run docs:build` 通过；
5. `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 保持通过；
6. 提交前 `git status` / `git diff --stat` 只包含本轮文件。

## 五、刻意不做

- 不做启动时后台自动检查与提示（候选 B）；
- 不做命令行 `--self-update` 子命令与离线导入更新包（候选 C）；
- 不改发布 workflow 与 version/checksum 资产格式，不新增签名校验；
- 不对插件商店更新、插件上传、WebUI 重启原逻辑做额外重构。

## 六、实施后记

### 实际改动

- 新增 `src/self_update.rs`（216 行，含 2 个单测）：平台资产名、大小与可执行文件魔数校验、暂存写入、Linux/Windows 暂存替换与 Windows 旧备份清理；
- 新增 `src/webui/host_update.rs`（250 行，含 2 个单测）：GitHub Release 拉取、按当前通道/平台筛选、检查与下载暂存接口、复用镜像与进度排行；
- `src/lib.rs`、`src/main.rs`、`src/webui/mod.rs`、`src/webui/app.js`、`src/webui/index.html`：注册模块与路由、重启时应用暂存更新、Windows 拉起新进程与延时、前端「更新」按钮与流程、重启时同时禁用两个头部按钮；
- 同步 README、CLAUDE.md、docs/api/webui.md、docs/guide/webui.md、docs/guide/deployment.md。

### 与 400 行预估的偏差

实际改动约 600 行（其中单测约 120 行、文档约 60 行），超过 400 行预估，原因是端到端更新需要同时覆盖跨平台替换、Windows 新进程启动和前端交互。为保持单轮功能完整未再削减行为；剩余可选扩展（启动自动检查提示、命令行 `--self-update`）已在「刻意不做」中保留，不在本轮半成品中。

