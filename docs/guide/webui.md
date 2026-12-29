# WebUI

## 概述

luo9_bot 内置可爱粉彩风格的 Web 管理界面，支持插件管理、日志查看、配置编辑等功能。

## 访问

启动机器人后，日志会按配置里的 `webui.host` 原样打印访问地址（示例配置监听 `127.0.0.1`，仅本机可访问）：

```
INFO  WebUI 启动于 http://127.0.0.1:27080?token=a1b2c3d4e5f67890
```

省略 `[webui].host` 时代码缺省 `0.0.0.0`（所有网卡），日志会打印 `http://0.0.0.0:27080?...`，本机访问时把 `0.0.0.0` 换成 `127.0.0.1`；端口被占用会自动 +1，实际地址以启动日志为准。

在浏览器中打开该地址即可访问。

## Token 鉴权

- **配置 token**：在 `[webui]` 段设置 `token = "your_token"`，永久有效
- **自动生成**：未配置时每次启动自动生成随机 token
- **Cookie 持久化**：首次通过 URL 参数验证后，token 保存到 cookie

## 功能标签页

顶部统计条常驻显示运行时间、插件数量与 Napcat 连接状态，下面按标签页组织功能。

### 🧩 已安装

插件列表与上传区：

| 功能 | 说明 |
|---|---|
| 启用/禁用 | 运行时启用或禁用插件；禁用会把文件改名成 `.disabled` |
| 热重载 | 禁用后按原路径重新加载；加载失败、刚上传或未运行的插件也能从插件目录定位后加载，插件代码不用改 |
| 优先级调整 | 数字越大越先收到消息 |
| 阻断开关 | 打开后，这个插件处理完的消息不再往下分发 |
| 上传插件 | 拖拽或选择 `.dll` / `.so` / `.py` / `.jar` / `.js`（以及 `.disabled` 禁用态文件），只接受纯文件名（拒绝路径分隔符）；上传后先停止同名旧实例、原子替换文件并立即加载，无需重启或手动点「重载」，加载失败时文件保留并显示原因 |
| 删除插件 | 删除插件文件 |
| 状态标记 | 「⚠ 未运行」= 线程已退出；「ⓘ 加载失败」= 从来没跑起来，条目上直接写原因 |

### 💬 消息

显示宿主最近收到和发出的各 200 条消息：方向、群聊/私聊、群号或对方 QQ 号、发送者、摘要与时间。
支持按方向筛选、关键词搜索和自动刷新。缓冲只在内存里，重启后清空。

### 🏪 插件商店

从注册表下载安装插件，支持镜像健康检查和下载进度实时推送。
商店页还提供「⚡ 一键更新」，一次把已安装插件升到最新稳定版；测试版仍通过单插件版本下拉切换。
更新、安装、上传、删除、重载会先停止旧实例：等待线程退出最多 5 秒；更新/安装/上传超时仍会替换文件并加载新实例（旧线程后台收尾，建议重启清理），删除/重载超时则中止并保留旧文件；等待在管理器锁之外进行，
刷新「已安装」列表不会因此卡住或清空。下载进度面板会保留失败信息直到手动关闭，后续更新进度不会覆盖或自动收起错误提示。

### ⏰ 定时任务

列出 cron 调度器里当前生效的任务（由插件通过 `luo9_task_miso` 注册），每条显示 cron 与下次触发时间，可以手动触发一次或取消。
下次触发时间按宿主本地时区推演，页面以浏览器本地时间展示；表达式在 9 年内没有匹配时刻时显示「无匹配时间」。
同名任务注册会覆盖旧条目，任务名就是主键。

### ⚙️ 配置

- 表单：Napcat 连接、日志（级别、目录、单文件上限）、插件系统、WebUI 四组字段，保存即写回配置文件；
- 表单不展示、也不修改 `[[plugins.plugins]]` 插件条目数组；单个插件的 `priority` / `block_enabled` 到「已安装」插件页改，新增、删除或改写完整条目用原始 TOML 编辑器维护；
- 原始 TOML：`<details>` 里直接编辑整份配置，保存前会校验能否反序列化成 `LNConfig`。

有些配置改了要重启才生效，比如 Napcat 的连接地址。

### 🌐 镜像

展示注册表（raw）与插件下载（release）两组镜像的健康状态与延迟，可以手动固定某个镜像，
「恢复自动选择」回到按延迟挑最快的。raw 探测要求正文能解析为注册表 JSON，release 探测要求响应是 ZIP 归档；
某轮探测失败时保留上次可用列表，缓存为空则自动回退默认镜像。插件列表、测试版信息、安装与更新都会并行尝试当前镜像和 GitHub 直连，
取最快且正文校验通过的来源；单个来源失败只记 trace 日志，全部来源失败才输出一条 WARN 汇总。

### 📜 日志

实时查看机器人日志，支持增量加载和自动滚动。日志行格式为 `[HH:MM:SS.mmm] [E/W/I/D/T] 目标: 消息`（如 `[14:30:45.123] [W] plugin: [来源模块] 消息`），日期由服务端日志文件名 `luo9-YYYYMMDD-HHMMSS-毫秒.log` 携带；插件通过 SDK 日志接口发到 `luo9_log` 的日志与本体日志按同一格式显示，过滤级别仍由 `[logging].level` 决定。

日志页的来源下拉框可在「实时日志（内存缓冲）」与 `[logging].dir` 中的历史日志文件（含轮转备份 `.log.1`，当前写入文件标有「当前」）之间切换。选中历史文件后显示文件末尾最多 1000 行并暂停实时轮询，文件较大时提示已截断；级别/关键词筛选、自动滚动、清屏与复制继续可用。

## API 端点

静态资源不需要鉴权；`/api/*` 全部走 token 鉴权中间件。

| 端点 | 方法 | 功能 |
|---|---|---|
| `/` | GET | 主页面 |
| `/style.css` | GET | 样式文件 |
| `/app.js` | GET | 前端脚本 |
| `/api/status` | GET | 运行状态（运行时间、插件数量、插件目录、WS 连接） |
| `/api/plugins` | GET | 插件列表（含 priority、block_enabled、active、load_error） |
| `/api/plugins/stats` | GET | 各插件运行时统计 |
| `/api/plugins/upload` | POST | 上传插件文件 |
| `/api/plugins/{name}` | DELETE | 删除插件文件 |
| `/api/plugins/{name}/enable` | POST | 启用已禁用的插件 |
| `/api/plugins/{name}/disable` | POST | 禁用插件 |
| `/api/plugins/{name}/reload` | POST | 热重载插件 |
| `/api/plugins/{name}/update` | POST | 更新到稳定版或指定测试版（`?version=`） |
| `/api/plugins/update-all` | POST | 一键更新全部已安装插件 |
| `/api/plugins/{name}/priority` | PUT | 设置优先级 |
| `/api/plugins/{name}/block` | PUT | 设置阻断开关 |
| `/api/plugins/{name}/beta-releases` | GET | 插件的预发布版本列表 |
| `/api/plugins/install/{name}` | POST | 从注册表安装 |
| `/api/registry` | GET | 插件商店列表 |
| `/api/logs` | GET | 增量日志（`?after=N`） |
| `/api/logs/files` | GET | 历史日志文件列表（含当前文件标记与大小） |
| `/api/logs/file` | GET | 回看历史日志文件末尾（`?name=&lines=`） |
| `/api/messages` | GET | 最近收发消息（`?after=N`） |
| `/api/tasks` | GET | 调度器中的定时任务（含下次触发时间） |
| `/api/tasks/{name}/trigger` | POST | 立即触发一次定时任务 |
| `/api/tasks/{name}` | DELETE | 取消定时任务 |
| `/api/config/path` | GET | 当前配置文件路径 |
| `/api/config` | GET/PUT | 获取/更新配置 |
| `/api/config/raw` | GET/PUT | 原始 TOML |
| `/api/download-progress` | GET | 下载进度 SSE |
| `/api/mirrors` | GET | 镜像状态 |
| `/api/mirrors/select` | PUT | 手动指定镜像 |
| `/api/restart` | POST | 请求进程重启 |
| `/api/restart-progress` | GET | 重启进度 SSE |

详细 API 文档见 [WebUI API](/api/webui)。

## 配置

首次使用先把示例配置复制成 `config/default.toml`：

```bash
cp config/example.toml config/default.toml
```

洛玖按这个顺序找配置文件：`LUO9_CONFIG` 环境变量 → `~/.luo9/config/default.toml` → `config/default.toml`（向后兼容）。

示例配置：

```toml
[webui]
enabled = true
# 示例用 127.0.0.1（仅本机可访问）；省略本字段时代码缺省 0.0.0.0（所有网卡）
host = "127.0.0.1"
port = 27080
token = ""  # 留空自动生成
```

## 安全建议

1. **生产环境**：务必设置固定 token
2. **外网访问**：建议使用反向代理（如 Nginx）并启用 HTTPS
3. **访问控制**：限制监听地址为 `127.0.0.1`，仅本地访问
