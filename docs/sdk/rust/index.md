# Rust 插件入门

## 开始之前

你需要：
- Rust 工具链（1.85+，edition 2024，推荐 rustup 安装）
- 一个能跑的洛玖机器人（参考 [快速开始](/guide/getting-started)）

## 从模板开始

最快的方式是用模板仓库：

```bash
git clone https://github.com/luo9-bot/luo9_sdk_rust.git my_plugin
cd my_plugin
```

模板已经配好了 `crate-type = ["cdylib"]` 和 `luo9_sdk` 依赖，直接写代码就行。

想从零开始也行：

```bash
cargo new --lib my_plugin
cd my_plugin
```

然后手动配 `Cargo.toml`：

```toml
[package]
name = "my_plugin"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]   # 必须，不然编译不出 DLL/SO

[dependencies]
luo9_sdk = "0.8.0-beta.4"
serde_json = "1.0"
```

## 第一个插件

打开 `src/lib.rs`，写入：

```rust
use luo9_sdk::bus::Bus;
use luo9_sdk::payload::*;

#[unsafe(no_mangle)]
pub extern "C" fn plugin_main() {
    let msg_sub = Bus::topic("luo9_message").subscribe().unwrap();
    let msg_topic = Bus::topic("luo9_message");

    loop {
        if let Some(json) = msg_topic.pop(msg_sub) {
            if let Some(BusPayload::Message(msg)) = BusPayload::parse(&json) {
                eprintln!("收到消息: {}", msg.message);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
```

编译：

```bash
cargo build --release
```

把 `target/release/my_plugin.dll`（或 `libmy_plugin.so`）丢到宿主的 `plugins/` 目录，重启机器人，就能在日志里看到你的插件在工作了。

## 几个重要的事

### 不要调用 Bus::init()

宿主在加载插件之前已经初始化好了总线。你再调一次会怎样？不会怎样，但没必要。

### 用 pop，别用 wait_pop

`wait_pop` 会阻塞当前线程直到有消息。如果你只订阅一个 topic，用它没问题。但大多数插件需要订阅多个 topic，这时候用 `pop`（非阻塞）+ `sleep` 轮询是更实际的做法。

### 记得处理版本查询

宿主在插件加载完成、插件线程启动后统一查询版本（`src/plugin/mod.rs` 在加载并初始化分发列表后调用 `src/plugin/version.rs` 的 `query_versions`，5 秒超时）。不回答也没事，但回答了能在 WebUI 里看到插件版本：

```rust
use luo9_sdk::version;

if let Some(json) = ver_topic.pop(ver_sub) {
    if version::is_version_query(&json) {
        version::reply_version(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    }
}
```

查询走 `luo9_version`、回复走 `luo9_version_reply`；超时未响应的插件版本会被标记为 `Unknown`。

### 日志输出

用 SDK 的统一日志接口写日志，宿主会把它和本体日志按同一格式输出到控制台与 WebUI 日志页：

```rust
use luo9_sdk::log;

log::info("my_plugin::worker", "后台任务启动");
luo9_sdk::log_warn!("配置缺失，使用默认值: {}", "model");
```

宏以调用点 `module_path!()` 作为来源；发布失败静默忽略，不会影响插件运行。

## 下一步

- [消息处理](/sdk/rust/messages) — 收发消息、处理通知
- [命令解析](/sdk/rust/commands) — 做一个 `/echo` 机器人
- [定时任务](/sdk/rust/tasks) — 让插件定期干活
