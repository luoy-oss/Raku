# 快速开始

## 你需要准备什么

- **Rust 工具链**：1.85+（项目使用 edition 2024），没有的话用 [rustup](https://rustup.rs/) 装一个
- **Napcat**：已经装好并登录了 QQ，开启了 OneBot v11 协议
- **操作系统**：Windows 10+ 或 Linux

## 把代码拉下来

```bash
git clone https://github.com/luoy-oss/luo9_bot.git
cd luo9_bot
```

## 改配置

仓库里只跟踪示例配置 `config/example.toml`，先复制一份再改：

```bash
cp config/example.toml config/default.toml
```

洛玖按 `LUO9_CONFIG` → `~/.luo9/config/default.toml` → `config/default.toml` 的顺序找配置文件，在仓库根目录运行时读到的就是刚复制的 `config/default.toml`。

编辑 `config/default.toml`，把 Napcat 的连接信息填上：

```toml
[napcat]
# reverse：反向 WS 收事件（默认）；forward：直接消费 API 正向 WS 上的事件
event_source = "reverse"
ws_client_host = "127.0.0.1"
ws_client_port = 7000
ws_server_host = "127.0.0.1"
ws_server_port = 3000
timeout_seconds = 10
token = ""

[plugins]
enabled = true
plugin_dir = "plugins"
auto_load = true

[webui]
enabled = true
# 示例用 127.0.0.1（仅本机可访问）；省略本字段时代码缺省 0.0.0.0（所有网卡）
host = "127.0.0.1"
port = 27080
token = ""
```

`ws_client_port` 是 Napcat 推送消息用的端口，`ws_server_port` 是调 Napcat API 用的端口。具体填多少看你 Napcat 的配置。

`token` 留空的话，每次启动会自动生成一个随机 token 保护 WebUI。

## 编译运行

```bash
cargo run
```

看到类似这样的日志，说明跑起来了：

```
INFO  正在初始化应用...
INFO  开始初始化应用...
INFO  ✓ Napcat API 连接成功
INFO  正在初始化插件系统...
INFO  成功加载 0 个插件，0 个文件未能加载
INFO  插件系统初始化完成
INFO  应用初始化完成
INFO  WebUI 启动于 http://127.0.0.1:27080?token=a1b2c3d4e5f67890
INFO  启动 Napcat Bridge...
INFO  NapCat 反向 WS 接收器已启动 port=7000
INFO  ✓ Napcat API 连接正常
INFO  应用已启动，等待消息...
```

日志里的 WebUI 地址复制到浏览器打开，就能看到管理界面了（日志按配置里的 `webui.host` 原样打印；示例配置监听 `127.0.0.1`，所以示例日志就是 `http://127.0.0.1:27080?...`。省略 `[webui].host` 时代码缺省 `0.0.0.0`（所有网卡），日志会打印 `http://0.0.0.0:27080?...`，本机访问请把地址里的 `0.0.0.0` 换成 `127.0.0.1`；端口被占用会自动 +1，实际地址以日志为准）。

## 装个插件试试

### 从 WebUI 装

打开 WebUI，切到「插件商店」标签，选一个装。

### 手动装

把编译好的 `.dll`（Windows）或 `.so`（Linux）扔进 `plugins/` 目录。

### 自己编译

示例插件在独立仓库 [plugin-rust-example](https://github.com/luo9-bot/plugin-rust-example)：

```bash
git clone https://github.com/luo9-bot/plugin-rust-example.git
cd plugin-rust-example
cargo build --release
# Windows：把 target/release/*.dll 复制到 luo9_bot/plugins/
# Linux：把 target/release/*.so 复制到 luo9_bot/plugins/
```

装好后重启机器人，在 QQ 群里发 `/echo 你好` 试试。

## 跑不起来？

**连不上 Napcat**：检查 Napcat 有没有在跑，端口对不对。

**插件没加载**：看日志有没有报错。常见原因：文件放错目录了、扩展名不对。

**WebUI 打不开**：确认 `webui.enabled = true`，端口没被占用。

## 下一步

- [配置说明](/guide/configuration) — 所有配置项详解
- [插件系统](/guide/plugin-system) — 了解插件怎么工作的
- [写个插件](/sdk/rust/) — 10 分钟上手
