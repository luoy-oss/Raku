# WebUI API

## 认证

所有需要认证的 API 都需要携带 token：

- **URL 参数**：`?token=xxxxx`
- **Cookie**：首次验证后自动保存

## 端点

### GET /api/status

获取运行状态。

```json
{
  "start_timestamp": 1797000000,
  "instance_id": 1797000000123,
  "plugin_count": 5,
  "plugins": [],
  "plugin_dir": "plugins",
  "bot_version": "0.1.0-beta.26",
  "webui_version": "1.0.0",
  "ws_connected": true
}
```

`start_timestamp` 是进程启动的 Unix 时间戳（秒），前端用它加本地耗时显示运行时长；
`instance_id` 是每次 WebUI 启动生成的毫秒时间戳，前端在点击重启后轮询该字段，确认变化为新实例后才刷新页面；
`ws_connected` 是当前 NapCat API 连接状态；`plugins` 给出与 `/api/plugins` 同结构的扫描结果。

### GET /api/plugins

获取已安装插件列表。

```json
[
  {
    "name": "example_plugin",
    "file": "example_plugin.dll",
    "enabled": true,
    "version": "0.2.0",
    "priority": 100,
    "block_enabled": false,
    "active": true
  }
]
```

`active` 是运行时线程是否还在，由宿主每 5 秒的存活巡检对账；`enabled` 是插件文件是否未被禁用
（没改名成 `.disabled`）。

文件在、运行时不在时，`load_error` 给出**加载阶段**的失败原因（此时省略该字段表示加载成功）：

| `load_error` | 含义 |
|---|---|
| 未导出 plugin_main，不是可加载的插件 | 动态库没有入口符号 |
| 当前构建未启用 python-plugin feature | `.py` 存在，但宿主没编译对应运行时（`java-plugin` / `quickjs-plugin` 同理） |
| auto_load = false 且未列入 [[plugins.plugins]] | 白名单模式没登记 |
| 运行时初始化失败: …… | 动态库加载失败、解释器启动失败等，末尾是底层错误 |

`load_error` 存在时 WebUI 显示「ⓘ 加载失败」并就地展示原因；`load_error` 缺省且 `active = false`
表示线程加载成功后退出，显示「⚠ 未运行」。两者都用 `POST /api/plugins/{name}/reload` 恢复，
重载成功后 `load_error` 消失。

### GET /api/plugins/stats

获取各插件的运行时统计（消息/通知/元事件/请求次数与响应耗时）。

```json
[
  {
    "name": "example_plugin",
    "active": true,
    "message_count": 128,
    "notice_count": 4,
    "meta_event_count": 2,
    "request_count": 0,
    "avg_response_time_ms": 0.35,
    "last_response_time_ms": 0.21,
    "error_count": 0,
    "last_active_secs": 12
  }
]
```

### POST /api/plugins/upload

上传插件文件（`multipart/form-data`，字段名 `file`）。接受 `.dll` / `.so` / `.py` / `.jar` / `.js`，以及带 `.disabled` 后缀的禁用态文件；
文件名必须是纯插件文件名，包含 `/`、`\` 或 `..` 的路径式名称会被拒绝，文件只会写进 `plugin_dir`。

每个有效文件都在 `PluginLifecycle` 事务内处理：先停止同名旧实例（最多等待 5 秒，旧线程未退出也继续），再原子替换旧文件（失败回滚并保留旧文件），非 `.disabled` 文件随后立即加载，`.disabled` 文件只落盘不加载。
加载失败不影响文件落盘，失败原因会记录在管理器里并显示在插件列表条目上；手动上传没有注册表版本号，不写入 `.versions.json`。

响应为 `{ "ok": bool, "message": string }`：全部成功返回 200，任一文件失败返回 500，没有任何有效文件返回 400；`message` 汇总每个文件的保存/加载结果。

### DELETE /api/plugins/{name}

删除插件文件。

### POST /api/plugins/{name}/enable

启用已禁用的插件。

### POST /api/plugins/{name}/disable

禁用插件（运行时退出 + 文件重命名）。

### POST /api/plugins/{name}/reload

热重载插件（禁用后重新启用）。加载失败、刚上传或管理器里还没有运行记录的插件也可以用这个接口
按 `plugin_dir` 里的文件定位后加载。

### POST /api/plugins/{name}/update?version=xxx

更新已安装插件；`version` 省略时更新到注册表中的最新稳定版，指定 `0.1.0-beta.N` 这类测试版时会按需拉取 release 列表。进度通过 `/api/download-progress` 推送。
替换旧文件前最多等待插件线程退出 5 秒；旧线程未退出时仍会重命名旧文件并加载新实例，响应消息会提示重启宿主清理后台旧线程。等待期间 `GET /api/plugins` 与 `GET /api/plugins/stats` 仍可正常响应。

### POST /api/plugins/update-all

一键把已安装插件升到注册表里的最新稳定版（测试版仍走单插件 `?version=`）。注册表只拉取一次，
候选按插件名排序串行更新；单个插件失败不会中断批次，失败原因随结果返回。单个插件强制停止超时不会中断批次，仍会替换旧文件并加载新实例（旧线程后台收尾，建议重启清理）。

```json
{
  "ok": true,
  "message": "一键更新完成：2 个插件已更新",
  "updated": 2,
  "skipped": 0,
  "failed": 0,
  "results": [
    { "name": "example_plugin", "ok": true, "message": "插件 example_plugin v0.2.0 更新成功并已加载" }
  ]
}
```

`ok` 表示整批没有失败；`updated` 是实际换版数量，`skipped` 是「已经是该版本」的数量，
`failed` 是失败数量。没有候选时 `results` 为空。进度仍通过 `/api/download-progress` 推送。

### GET /api/plugins/{name}/beta-releases

获取指定插件在 GitHub 上的预发布版本列表（含 `tag`、`channel`、`assets`、`published_at`）。并行尝试当前 raw 镜像与 GitHub 直连，带 ETag 缓存；单个来源失败不影响其他来源。

### PUT /api/plugins/{name}/priority

设置插件优先级。请求体：`{"priority": 100}`

### PUT /api/plugins/{name}/block

设置消息阻断开关。请求体：`{"block_enabled": true}`

### GET /api/registry

获取可用插件列表（含 tags、sdk_version）。注册表会并行向当前可用 raw 镜像与 GitHub 直连请求，只接受能解析为注册表的正文；某个来源失败不会中断，全部来源失败时返回 HTTP 502。

### POST /api/plugins/install/{name}

从注册表下载安装插件。

### GET /api/download-progress

下载进度 SSE 推送（Server-Sent Events）。

```
data: {"plugin_name":"example","status":"downloading","message":"下载中...","progress":0.5}
data: {"plugin_name":"example","status":"success","message":"安装成功","progress":1.0}
```

### GET /api/mirrors

镜像健康状态。`raw_mirrors` 只包含探测正文能解析为注册表的镜像，`release_mirrors` 只包含探测响应为 ZIP 归档的镜像。

### PUT /api/mirrors/select

手动指定镜像。请求体固定为 `{"mirror": "https://ghproxy.cc/", "mirror_type": "raw"}`：

- `mirror_type` 取 `raw`（注册表读取）或 `release`（插件下载），字段必须提供；
- `mirror` 必须在该类型的允许镜像列表中，否则返回 400；
- `mirror` 传空字符串表示清除手动选择、恢复按延迟自动挑选；清除时 `mirror_type` 字段仍必须出现在请求体中（此时不校验其取值，缺字段的请求体会在 JSON 反序列化阶段被拒绝）。

### GET /api/logs

增量获取日志（`?after=N`）。`entries[].text` 是完整行文本，格式为 `[HH:MM:SS.mmm] [E/W/I/D/T] 目标: 消息`（如 `[14:30:45.123] [I] plugin: [来源模块] 消息`），行内不重复日期；日期时间在宿主日志文件名 `luo9-YYYYMMDD-HHMMSS-毫秒.log` 中。

### GET /api/logs/files

列出 `[logging].dir` 中宿主生成的日志文件（`luo9-*.log` 与轮转备份 `luo9-*.log.<数字>`），按修改时间从新到旧排序，只包含普通文件。

```json
{
  "dir": "logs",
  "files": [
    {
      "name": "luo9-20261229-153440-1798529680123.log",
      "size": 2048,
      "modified_at": 1798529680,
      "current": true
    }
  ]
}
```

`current` 标记当前进程正在写入的文件；`modified_at` 是修改时间的 Unix 时间戳（秒）。日志系统尚未初始化时返回 500；日志文件创建失败时 `files` 为空数组。

### GET /api/logs/file

回看指定历史日志文件的末尾内容。

- `name`：文件列表中的纯文件名，不符合 `luo9-*.log` / `luo9-*.log.<数字>` 或含路径分隔符时返回 400；文件不存在返回 404。
- `lines`：返回的最大行数，缺省 1000，范围 1–5000；只读取文件末尾 512 KiB 内的内容并取最后 `lines` 行。

```json
{
  "name": "luo9-20261229-153440-1798529680123.log",
  "content": "[15:34:40.123] [I] luo9_bot: ...",
  "size": 2048,
  "truncated": false
}
```

`truncated` 为 `true` 表示只返回了文件末尾部分。

### GET /api/messages

增量获取最近收到与发出的消息（`?after=N`，语义与 `/api/logs` 一致）。

缓冲只存在内存里，保留最近 200 条，重启后清空。

```json
{
  "records": [
    {
      "seq": 12,
      "direction": "in",
      "chat": "group",
      "peer_id": 123456,
      "sender_id": 10001,
      "sender_name": "群名片或昵称",
      "message_id": 456,
      "text": "折叠空白并截断到 180 字的消息摘要",
      "time": 1797000000
    }
  ],
  "last_seq": 12
}
```

`direction` 取 `in`（NapCat 推给宿主）或 `out`（宿主经 NapCat 发出），`chat` 取 `group` 或 `private`。

### GET /api/tasks

列出 cron 调度器里当前生效的定时任务（任务由插件通过 `luo9_task_miso` 注册）。

```json
{
  "tasks": [
    {
      "name": "daily_report",
      "cron": "0 0 9 * * *",
      "payload": "任意字符串",
      "next_run": 1797469200
    }
  ],
  "total": 1
}
```

`next_run` 是下一次触发时间的 Unix 时间戳（秒）：宿主按本地时区匹配 cron 后换算，任务在 9 年内没有任何匹配时刻（例如 `0 0 0 30 2 *`）时为 `null`。WebUI 按浏览器本地时间显示「下次触发」，`null` 显示为「无匹配时间」。

### POST /api/tasks/{name}/trigger

立即向 `luo9_task` 发布一次 tick，事件格式与到期触发完全一致：

```json
{ "event": "tick", "task_name": "daily_report", "payload": "任意字符串" }
```

任务不存在时返回 404。

### DELETE /api/tasks/{name}

取消定时任务（从调度器移除）。任务不存在时返回 404。

同名任务在注册时覆盖旧条目，因此任务名就是任务的主键。

### GET /api/config/path

当前使用的配置文件路径。

### GET /api/config

获取当前配置（JSON 格式）。

### PUT /api/config

更新配置（JSON body 合并更新）。

### GET /api/config/raw

获取原始 TOML 配置文本。

### PUT /api/config/raw

更新原始 TOML 配置文本。

### GET /api/host-update/check

检查宿主是否有可用更新：请求 GitHub Releases（`luo9-bot/luo9_bot`），复用当前 raw 镜像并行竞争。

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

当前版本带 `-`（预发布）时可选预发布与稳定发布，稳定版只考虑非预发布；
只选择包含当前平台产物（x86_64 Windows `luo9_bot.exe` / Linux `luo9_bot`）且版本更新的最高发布。
没有更新时 `has_update = false`，只返回 `ok`、`current_version` 与 `asset_name`；来源全部失败返回 502，当前平台无更新包返回 400。

### POST /api/host-update/apply

重新检查最新发布，复用 release 镜像与 `/api/download-progress`（分组名「宿主更新」）下载当前平台二进制，
校验大小与可执行文件魔数（Windows `MZ`、Linux `\x7fELF`）后，原子写入当前程序同目录的 `<程序名>.new` 并设置可执行权限。

成功返回 `{"ok": true, "message": "宿主更新 v0.1.0-beta.27 已下载并暂存，重启后生效"}`；
暂存文件在下次重启时应用：Linux 直接覆盖并 exec 新进程，Windows 将旧程序改名为 `<程序名>.old` 后换入新文件并拉起新进程。
失败不改动旧程序，下载失败返回 502，落盘失败返回 500；已是最新返回 400。

### POST /api/restart

请求进程重启：先向进度通道发送 `status = "restarting"` 事件，再触发宿主重启信号，随后进程自行释放资源并重新初始化。
WebUI 点击重启后显示重启进度面板，并每秒轮询一次 `GET /api/status` 的 `instance_id`，最长等待 60 秒：
旧实例退出期间连接失败会自动重试，检测到新的 `instance_id` 后自动刷新页面，无需手动按 F5；超时后保留错误提示并恢复重启按钮。
若 `[webui].token` 为空，重启会生成新令牌，轮询收到 401 时提示改用启动日志中的新访问地址。

### GET /api/restart-progress

重启进度 SSE 推送，复用 `/api/download-progress` 的广播通道与事件格式；前端重启流程通过 `/api/status` 轮询判断完成，不依赖该 SSE 连接断开的时机。

## 错误响应

失败响应统一使用 `ok` 字段：

```json
{ "ok": false, "message": "错误信息" }
```

成功响应同样带 `ok: true` 与中文 `message`；鉴权失败直接返回 `401` 与上面的错误结构。

| 状态码 | 说明 |
|---|---|
| 200 | 成功 |
| 400 | 请求参数错误 |
| 401 | 未认证 |
| 404 | 资源不存在 |
| 500 | 服务器内部错误 |
| 502 | 上游来源（GitHub API / 镜像 / 下载）失败 |
