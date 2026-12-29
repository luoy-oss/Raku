# 配置说明

## 配置文件在哪

洛玖会按这个顺序找配置文件：

1. 环境变量 `LUO9_CONFIG` 指定的路径
2. `~/.luo9/config/default.toml`
3. `config/default.toml`（向后兼容）

找不到会报错，所以至少得有一个。首次使用先复制示例配置：

```bash
cp config/example.toml config/default.toml
```

再按需修改 `config/default.toml`。

## 完整配置

```toml
[napcat]
# reverse：走反向 WS 收事件（默认）；forward：直接消费 API 正向 WS 上的事件
event_source = "reverse"
ws_client_host = "0.0.0.0"
ws_client_port = 7000
ws_server_host = "127.0.0.1"
ws_server_port = 3000
timeout_seconds = 10
token = "token"

[logging]
level = "info"
dir = "logs"
max_bytes = 33554432

[plugins]
enabled = true
plugin_dir = "plugins"
auto_load = true

# 配置页表单不展示、也不修改 [[plugins.plugins]]：单个插件的 priority/block_enabled
# 在插件页修改，新增/删除或改写完整条目时用配置页的「原始 TOML 编辑」维护。
[[plugins.plugins]]
name = "example_plugin"
priority = 100
block_enabled = false

[webui]
enabled = true
# 示例用 127.0.0.1（仅本机可访问）；省略本字段时代码缺省 0.0.0.0（所有网卡）
host = "127.0.0.1"
port = 27080
token = ""
```

## 逐项解释

### [napcat]

和 Napcat 的连接配置。

| 字段 | 说明 |
|---|---|
| `event_source` | 事件来源：`reverse`（默认，反向 WS 接收事件）/ `forward`（消费 API 正向 WS 上的事件，不再启动反向监听）。两者只能选一个，否则同一条消息会被处理两次 |
| `ws_client_host` / `ws_client_port` | 接收消息用的 WebSocket 地址 |
| `ws_server_host` / `ws_server_port` | 调 Napcat API 用的地址 |
| `timeout_seconds` | 连接超时 |
| `token` | Napcat 的 access token，没有就留空 |

### [logging]

| 字段 | 说明 |
|---|---|
| `level` | 日志级别：`trace` / `debug` / `info` / `warn` / `error` |
| `dir` | 日志文件目录，默认 `logs`；启动时生成 `luo9-YYYYMMDD-HHMMSS-毫秒.log`，日期时间只体现在文件名里 |
| `max_bytes` | 单个日志文件字节上限，默认 `33554432`（32 MiB）；超过后轮转为 `.1` 并新建同名文件，`0` 表示不轮转 |

平时用 `info` 就够了。调试的时候可以开 `debug`。日志行格式为 `[HH:MM:SS.mmm] [E/W/I/D/T] 目标: 消息`，控制台按级别着色，日志文件与 WebUI 缓冲为去色纯文本；日志文件打不开时自动降级为控制台与 WebUI 缓冲。WebUI 日志页的历史文件列表读取本次启动确定的 `dir`，在配置页修改 `dir` 后需重启宿主生效。

### [plugins]

| 字段 | 说明 |
|---|---|
| `enabled` | 要不要启用插件系统；设为 `false` 时一个插件都不会加载 |
| `plugin_dir` | 插件文件放哪 |
| `auto_load` | `true` 加载目录下所有插件；`false` 只加载 `[[plugins.plugins]]` 里列出的插件 |

### [[plugins.plugins]]

每个插件的单独配置。WebUI 配置页表单不展示、也不修改这个条目数组：单个插件的 `priority` / `block_enabled` 到「已安装」插件页修改；需要新增、删除或改写完整条目（例如配合 `auto_load = false` 做白名单）时，用配置页的「原始 TOML 编辑」维护。表单保存是 JSON 补丁合并，未提交的字段会保留原样。

| 字段 | 说明 |
|---|---|
| `name` | 插件名（不含扩展名） |
| `priority` | 优先级，数字越大越先收到消息 |
| `block_enabled` | 设为 `true` 后，这个插件处理完的消息不会再往下分发 |

### [webui]

| 字段 | 说明 |
|---|---|
| `enabled` | 要不要启用 WebUI |
| `host` | 监听地址。示例配置用 `127.0.0.1`（仅本机可访问）；省略本字段时代码缺省 `0.0.0.0`（所有网卡）；启动日志按配置 host 原样打印访问地址 |
| `port` | 监听端口 |
| `token` | 访问密码，留空自动生成 |

## 环境变量

不想改配置文件？环境变量也能覆盖部分设置：

| 变量 | 作用 |
|---|---|
| `LUO9_CONFIG` | 指定配置文件路径 |
| `LUO9_PLUGIN_DIR` | 覆盖插件目录 |

## 在线改配置

WebUI 的「配置」标签页可以查看和修改配置，保存后写入配置文件。表单只覆盖 Napcat 连接、日志、插件系统和 WebUI 四组字段，不展示也不修改 `[[plugins.plugins]]` 插件条目数组；单个插件的 `priority` / `block_enabled` 到「已安装」插件页改，完整条目用「原始 TOML 编辑」维护（保存前会校验能否反序列化成 `LNConfig`）。

修改不会热更新到当前进程，需要重启宿主才生效，比如 Napcat 的连接地址、WebUI 监听地址/端口和插件目录。
