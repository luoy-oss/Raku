# 插件类型与配置指南

luo9_bot 的插件是放在 `plugin_dir` 里的文件。宿主启动时扫描目录，为每个插件在消息 topic 上预建 subscriber，然后在独立线程里调用插件的 `plugin_main()` 进入消息循环。插件不直接连 NapCat，收发消息都走 FFI 总线。

## 运行时一览

| 文件 | 运行时 | Feature flag | 入口 |
|---|---|---|---|
| `.dll`（Windows）/ `.so`（Linux） | `NativeRuntime`，libloading | 无 | 导出的 `extern "C" fn plugin_main()` |
| `.py` | `PythonRuntime`，pyo3 嵌入 CPython | `python-plugin` | 模块里的 `plugin_main()` |
| `.jar` | `JvmRuntime`，jni 嵌入 JVM | `java-plugin` | `com.luo9.plugin.PluginMain` 的静态 `plugin_main()` |
| `.js` | `QuickjsRuntime`，rquickjs 嵌入 QuickJS | `quickjs-plugin` | 全局函数 `plugin_main()` |

扩展名决定宿主是否认识这个文件；对应 feature 未启用时，文件仍会出现在 WebUI 插件列表里，但条目会显示「ⓘ 加载失败」和「当前构建未启用 xxx feature」。原生插件不受 feature 控制，始终可用。

```bash
# 按需启用，未启用的语言不增加依赖
cargo build --features python-plugin
cargo build --features java-plugin
cargo build --features quickjs-plugin

# 一起启用
cargo build --features "python-plugin,java-plugin,quickjs-plugin"
```

## 目录结构

```
plugins/
├── my_native.dll          # 原生插件（Windows）
├── libmy_native.so        # 原生插件（Linux）
├── my_python.py           # Python 插件
├── my_java.jar            # Java 插件
├── my_js.js               # JavaScript 插件（QuickJS）
└── lib/                   # 依赖库（Java 的 classpath 会带上同目录的 jar）
    └── gson-2.10.jar
```

插件名由文件名推导，规则统一用于 WebUI 显示、`[[plugins.plugins]].name` 和配置匹配：

- 原生插件：去掉 `.dll`/`.so`，再去掉开头的 `lib`。`libmy_native.so` 的插件名是 `my_native`。
- 嵌入式插件：去掉扩展名。`my_python.py` 的插件名是 `my_python`。

宿主为每个插件在 `luo9_message`、`luo9_notice`、`luo9_meta_event`、`luo9_request`、`luo9_task`、`luo9_send` 上各建一个 subscriber，再把 ID 交给运行时。插件调用 `Bus::topic(...).subscribe()` 时拿到的就是这些预分配 ID，不需要自己新建订阅。**例外：预分配 subscriber ID 目前只真正注入 Python 与 QuickJS 运行时**；Java 运行时（`src/plugin/embedded/jvm.rs` 中 `run_jvm_plugin` 的参数 `_subscriber_ids` 未使用）目前不使用预分配 ID，Java 插件自行 `subscribe` 得到的是新订阅，收不到宿主按预分配 ID 定向推送的消息（见第 3 节「Java / Kotlin 插件」）。

---

## 1. 原生插件（DLL/SO）

**文件格式**：`.dll` / `.so`

**入口**：共享库导出 `plugin_main`，签名是 `extern "C" fn()`。没有这个符号的库会被跳过，日志里会写「插件 xxx 未导出 plugin_main」。

**可选退出回调**：共享库可以额外导出 `plugin_exit`，签名同样是 `extern "C" fn()`。宿主在禁用、删除、更新、重载前会先取消订阅，再调用它并等待 `plugin_main` 线程退出；回调里只应设置插件自己的停止标记并尽快返回。没有导出 `plugin_exit` 时，宿主按约定视为该插件无需处理退出，不再等待线程。

**示例**（Rust）：

```rust
// 插件 crate 的 src/lib.rs
// Cargo.toml 里需要 crate-type = ["cdylib"]
use luo9_sdk::bus::Bus;
use std::sync::atomic::{AtomicBool, Ordering};

static RUNNING: AtomicBool = AtomicBool::new(true);

// 可选退出回调：宿主卸载插件时调用，只负责通知 plugin_main 退出
#[unsafe(no_mangle)]
pub extern "C" fn plugin_exit() {
    RUNNING.store(false, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_main() {
    let topic = Bus::topic("luo9_message");
    let sub = topic.subscribe().unwrap();

    while RUNNING.load(Ordering::Relaxed) {
        if let Some(json) = topic.pop(sub) {
            // json 是 {"Message": {...}}，解析方式见 SDK 的 BusPayload
            eprintln!("收到消息: {}", json);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
```

**编译**：Rust 用 `cargo build --release`；C++ 用 `sdk/cpp` 的头文件链接 `luo9_core`，编译成共享库，具体构建脚本以 SDK 仓库为准。

**注意**：

- 不要在插件里调用 `Bus::init()`，宿主在加载插件前已经初始化过总线。
- 插件线程是独立 OS 线程，阻塞调用不影响 tokio 运行时。
- 插件被禁用时宿主仍会取消所有订阅：`wait_pop` 返回 `Err(BusError::Unsubscribed)`。用 `pop` 轮询的插件从 `None` 分不清「没有消息」和「已取消订阅」，循环里要检查 `plugin_exit` 设置的停止标记并退出 `plugin_main`；有退出回调时宿主最多等待线程 5 秒，线程结束才会卸载动态库。
- 退出回调必须尽快返回，耗时清理放在 `plugin_main` 循环结束后的收尾代码里；回调卡住也会被宿主按超时处理。

---

## 2. Python 插件

**文件格式**：`.py`

**Feature flag**：`python-plugin`

**运行时依赖**：系统安装的 CPython 3.8+，以及 `luo9_sdk` 的 Python 包。

**模块搜索路径**（按顺序插入 `sys.path`）：

1. 插件所在目录（可以 import 同目录的模块）
2. `{工作目录}/sdk/python`
3. `{工作目录}/../sdk/python`

**入口约定**：模块顶层定义 `plugin_main()`，无参数。模块名就是文件名去掉 `.py`，所以文件名不要带连字符，也不要和标准库重名。

**示例**：

```python
# plugins/my_plugin.py
import time
from luo9_sdk import Bus, Bot, Command, PrefixMode, BusPayload, PayloadType, MsgType

def handle_group_msg(group_id, user_id, msg):
    cmd = Command.parse(msg, "echo", PrefixMode.Required('/'))
    if cmd and not cmd.empty():
        Bot.send_group_msg(group_id, cmd.args_raw())

def plugin_main():
    sub = Bus.topic("luo9_message").subscribe()
    print("[my_plugin] Python 插件已启动")

    while True:
        json_str = Bus.topic("luo9_message").pop(sub)
        if json_str is not None:
            payload = BusPayload.parse(json_str)
            if payload and payload.type == PayloadType.MESSAGE:
                if payload.message.message_type == MsgType.GROUP:
                    handle_group_msg(
                        payload.message.group_id or 0,
                        payload.message.user_id,
                        payload.message.message,
                    )
        time.sleep(0.001)
```

**注意**：

- 宿主把预分配的 subscriber ID 注入 `luo9_sdk.bus`，`Bus.topic(...).subscribe()` 直接返回这些 ID，发送和订阅都和原生插件一样。
- 循环里要 `sleep`，纯 `pop` 空转会占满一个核。
- 插件在独立 OS 线程中运行，SDK 调用 C 函数时会释放 GIL。

---

## 3. Java / Kotlin 插件

**文件格式**：`.jar`

**Feature flag**：`java-plugin`

**运行时依赖**：JDK/JRE 8+（`JAVA_HOME` 或 PATH 里的 `java`）。

**classpath**（宿主自动拼装）：

1. 插件 JAR 本身
2. 插件同目录下的其他 `.jar`（依赖库）
3. `{工作目录}/sdk/java/target/*.jar`（SDK 编译产物）

**入口约定**（写死在 `src/plugin/embedded/jvm.rs`）：

- 主类：`com.luo9.plugin.PluginMain`
- 方法：`public static void plugin_main()`

**示例**：

```java
// src/main/java/com/luo9/plugin/PluginMain.java
package com.luo9.plugin;

import com.luo9.sdk.*;

public class PluginMain {
    public static void plugin_main() {
        System.out.println("[my_plugin] Java 插件已启动");

        while (true) {
            try {
                Thread.sleep(1000);
            } catch (InterruptedException ignored) {
                break;
            }
        }
    }
}
```

**打包**：

```bash
# Maven
mvn package

# Gradle
gradle build

# 手动
jar cf my_java.jar -C build/classes .
```

**注意**：

- 类名必须完全匹配 `com.luo9.plugin.PluginMain`，示例里的类名不是随便起的；找不到主类时日志会写「找不到插件主类」。
- Kotlin 用 `@JvmStatic fun plugin_main()`，类名与包名同样必须是 `com.luo9.plugin.PluginMain`。
- 一个进程只能有一个 JVM。宿主目前为每个 Java 插件单独创建 JVM，实际部署时建议先只加载一个 Java 插件。
- 宿主预分配的 subscriber ID 目前只真正注入 Python 和 QuickJS 运行时；Java 运行时（`src/plugin/embedded/jvm.rs` 中 `run_jvm_plugin` 的参数 `_subscriber_ids` 未使用）不使用预分配 ID：Java 插件自行 `subscribe` 拿到的是新订阅，收不到宿主按预分配 ID 定向推送的消息。写 Java 插件前请先确认这一点。

---

## 4. JavaScript 插件（QuickJS）

**文件格式**：`.js`

**Feature flag**：`quickjs-plugin`

**运行时依赖**：无，QuickJS 引擎内嵌。

**宿主注入的全局对象**：

- `__luo9_core`：`luo9_bus_subscribe`、`luo9_bus_pop`、`luo9_bus_publish`、`luo9_bus_wait_pop`、`luo9_command_create` 等 FFI 函数，签名与 `luo9_core` 一致。
- `__luo9_subscribers`：topic 到预分配 subscriber ID 的对象。

**入口约定**：全局作用域定义 `plugin_main()`。

**示例**：

```javascript
// plugins/my_js.js
const _core = globalThis.__luo9_core;
const _subs = globalThis.__luo9_subscribers;

const Bus = {
  topic(name) {
    return {
      // 优先用宿主预分配的 ID，自己 subscribe 会漏掉定向推送
      subscribe() {
        return _subs && _subs[name] !== undefined
          ? _subs[name]
          : _core.luo9_bus_subscribe(name);
      },
      pop(subId) {
        return _core.luo9_bus_pop(name, subId);
      },
      publish(payload) {
        return _core.luo9_bus_publish(name, payload);
      },
    };
  },
};

const Bot = {
  sendGroupMsg(groupId, msg) {
    _core.luo9_bus_publish("luo9_send", JSON.stringify({
      action: { send_group_msg: { group_id: groupId, message: msg } },
    }));
  },
};

function plugin_main() {
  const sub = Bus.topic("luo9_message").subscribe();
  console.log("[my_js] JavaScript 插件已启动");

  while (true) {
    const json = Bus.topic("luo9_message").pop(sub);
    if (json !== null) {
      const data = JSON.parse(json);
      if (data.Message && data.Message.message_type === "group") {
        Bot.sendGroupMsg(data.Message.group_id, "收到消息");
      }
    }
  }
}
```

**注意**：

- `luo9_send` 的线协议是 SDK 的 `SendRequest`：`action` 的值是带变体名的一层对象，不是 NapCat 的平铺字段。手写 JS 请求时要照下面的结构拼。
- QuickJS 是单线程引擎，插件在自己的 OS 线程里跑；循环里没有阻塞调用时记得让出时间片。
- 返回 `null` 表示没有数据或指针为空。

---

## 通用配置

插件系统的配置在 `[plugins]` 段，不是 `[plugin]`：

```toml
[plugins]
# 是否启动插件系统；false 时完全不加载插件
enabled = true
# 插件目录，相对路径按进程工作目录解析
plugin_dir = "plugins"
# true：加载目录下所有插件；false：只加载下面列出的插件
auto_load = true

[[plugins.plugins]]
name = "my_native"
priority = 100
block_enabled = false

[[plugins.plugins]]
name = "my_python"
priority = 0
block_enabled = false
```

- `enabled` 默认 `true`；设为 `false` 时宿主打一行「插件系统未启动」的日志，一个插件都不加载。
- `auto_load = false` 时进入白名单模式：只加载 `[[plugins.plugins]]` 里出现过的 `name`，其余文件不会被加载，WebUI 里标注「auto_load = false 且未列入 [[plugins.plugins]]」。
- `priority` 默认 0，数字越大越先收到消息。
- `block_enabled` 默认 `false`，设为 `true` 后分发到该插件就停止。

---

## 优先级分发与阻断

宿主收到消息后不广播，而是按 `priority` 从高到低遍历活跃插件，用 `publish_to` 定向推给该插件的 subscriber：

```
插件 A（priority 100）→ 收到消息
    ↓ A 没有阻断
插件 B（priority 50）→ 收到消息
    ↓ B 开着 block_enabled
插件 C（priority 0）→ 收不到
```

这套机制对插件代码透明：SDK 内部直接用宿主预分配的 subscriber ID，插件只要正常 `subscribe` 和 `pop` 就行，不需要判断优先级。

分发列表在插件启用、禁用、优先级变更、阻断开关变更时刷新，改完即时生效，不用重启宿主。

---

## 插件生命周期

| 操作 | 宿主动作 | 插件侧表现 |
|---|---|---|
| 启动 | 预建 subscriber → 交给运行时 → 起线程 → 调用 `plugin_main()` | 正常收发 |
| 禁用 | 对所有 topic `unsubscribe` → 存在 `plugin_exit` 时调用它并等待线程退出（最多 500ms，等待在管理器锁外）→ 释放运行时；没有 `plugin_exit` 时视为无需处理退出，不再等待 | 有 `plugin_exit` 时设置停止标记，让 `plugin_main` 退出循环；`wait_pop` 同时会返回 `Err(Unsubscribed)` |
| 热重载 | 禁用阶段相同（有回调时最多等 5s，超时取消并保留旧文件）→ 重新加载 → 新建 subscriber → 起新线程 | 新实例重新 `subscribe`，拿到新的 ID |
| 改优先级 / 阻断 | 重建分发列表 | 无感知 |
| 存活巡检 | 每 5 秒检查线程是否还在；已退出的插件取消订阅、摘出分发列表 | 无感知；日志点名，WebUI 显示「⚠ 未运行」 |

没有导出 `plugin_exit` 的插件按约定无需处理退出，卸载时不等待线程。导出 `plugin_exit` 的插件由宿主调用回调；普通禁用最多等 500ms，替换、删除、重载前最多等 5s。回调或线程等待超时后宿主仍会把插件标记为 inactive，更新/安装即使旧线程未退出，也会继续重命名旧文件并加载新实例（旧线程后台收尾，建议重启宿主清理）；删除/重载超时则取消本次操作并保留旧文件。等待期间不持有管理器锁，WebUI 的「已安装」列表仍可正常刷新。

`plugin_exit` 目前由原生插件（DLL/SO）导出提供；Python/Java/JS 运行时尚未接入退出回调，按无回调约定处理。

插件线程也可能在宿主不知情时结束（`plugin_main` 返回，或 panic 被宿主捕获）。宿主每 5 秒巡检一次，
把这种插件取消订阅、摘出分发链路并在日志里点名；WebUI 显示「⚠ 未运行」，点「重载」即可拉起新实例。
宿主不会自动重启插件——崩溃循环比插件退出更难排查。

---

## 插件没在跑怎么办

WebUI 的插件条目会区分四种状态，对应四种处置：

| 徽章 | 含义 | 处置 |
|---|---|---|
| 运行中 | 线程在跑 | 无需处理 |
| ⓘ 加载失败 | 文件在，但加载时就失败了 | 按条目上的原因处理：缺 `plugin_main` 说明库写错了；提示 feature 未启用说明要重新编译宿主；白名单未列说明要加 `[[plugins.plugins]]` 或打开 `auto_load` |
| ⚠ 未运行 | 加载成功过，线程后来退出了 | 点「重载」拉起新实例，再查日志里的退出原因 |
| 已停止 | 文件被禁用（改名成 `.disabled`） | 点「启用」 |

加载失败的原因由 `PluginLoader` 以 `LoadReport` 结构返回，宿主不再只写日志。插件代码不需要改。

---

## 定时任务

插件向 `luo9_task_miso` 发布请求，宿主调度器到期后把事件发到 `luo9_task`：

```json
{"action": "schedule", "task_name": "daily_report", "cron": "0 0 9 * * *", "payload": "任意字符串"}
```

```json
{"event": "tick", "task_name": "daily_report", "payload": "任意字符串"}
```

取消任务：

```json
{"action": "cancel", "task_name": "daily_report"}
```

Cron 是 6 字段格式：`秒 分 时 日 月 周`，支持 `* ? - , / L W #`，月字段可用 `JAN-DEC`，周字段可用 `SUN-SAT`。范围可带步长（`a-b/step`），月/周名称可写范围与列表，日与周都写具体值时匹配任一（任一方为 `*`/`?` 时只看另一方），越界字段在解析阶段直接拒绝。

任务名是主键：同一个 `task_name` 重复注册会覆盖旧条目，不会同时存在两条。调度器里的任务可以在 WebUI 的
「⏰ 定时任务」页看到（`GET /api/tasks`），每条任务同时显示下一次触发时间（按宿主本地时区推演，页面以
浏览器本地时间展示，9 年内无匹配时显示「无匹配时间」）；运维可以手动触发一次（与到期 tick 完全同构）
或直接取消，不需要插件配合；插件侧线协议不变。

用 `luo9_task` 的 latch 机制要注意：topic 上只要发布过消息，后来的订阅者会立刻收到最后一条。因此要**先发布任务请求，再订阅 `luo9_task`**，否则插件会先收到自己刚发的请求。请求带 `action`，事件带 `event`，按字段区分。

---

## 版本查询

宿主在插件加载完成后，向 `luo9_version` 发布 `{"action":"query"}`，等 5 秒收集 `luo9_version_reply` 上的响应：

```json
{"action": "response", "name": "my_plugin", "version": "0.1.0"}
```

`name` 要和插件名一致，宿主按它更新 WebUI 里的版本。超时没响应的插件会被标成 `Unknown`，不影响运行。SDK 提供 `version::is_version_query()` 和 `version::reply_version()`，插件在循环里判一下即可。

---

## 发送回执与 API 查询

插件把发送请求发布到 `luo9_send`，宿主收到后调用 NapCat。线格式就是 SDK 的 `SendRequest`，`action` 用一个带变体名的对象：

```json
{"action": {"send_group_msg": {"group_id": 123, "message": "你好"}}}
```

发送类 API 成功后，宿主向 `luo9_sent` 发布回执：

```json
{"Sent": {"group_id": 123, "user_id": 0, "message_id": 456, "signed_message_id": 456,
          "message": "你好", "message_format": "string", "segments": [], "time": 1796900000}}
```

查询类 API（SDK 的 `napcat::ApiClient`）把结果以 `{"ApiResponse": {...}}` 发到 `luo9_api_response`；发请求时带了 `response_subscriber` 的，只回给那个 subscriber。

`luo9_send` 的接收端同时最多处理 32 个请求，超出的排队等许可，不会把 tokio 任务堆成无界。

---

## 统一日志

宿主为插件日志提供统一通道 `luo9_log`。Rust SDK 的 `luo9_sdk::log` 模块（`log::info` / `log::warn` 等函数与 `log_info!` / `log_warn!` 等宏）会把日志以结构化 JSON 发布到这个 topic：

```rust
use luo9_sdk::log;

log::info("my_plugin::worker", "后台任务启动");
luo9_sdk::log_warn!("配置缺失，使用默认值: {}", "model");
```

线协议只有三个字段：

```json
{"level":"warn","source":"my_plugin::worker","message":"配置缺失"}
```

- `level` 取 `trace` / `debug` / `info` / `warn` / `error`，宿主按级别并入自己的 tracing 管线；
- `source` 是来源模块路径，宏默认取调用点 `module_path!()`；
- 宿主在控制台、WebUI「日志」页与当日日志文件输出 `[HH:MM:SS.mmm] [W] plugin: [source] message`（级别为单字母 `E/W/I/D/T`），与本体日志使用同一份日志缓冲、日志文件与 `[logging].level` 过滤。
- 日志文件名 `luo9-YYYYMMDD-HHMMSS-毫秒.log` 携带日期时间，目录与单文件上限见 `[logging].dir` / `[logging].max_bytes`。
- 其他语言没有 SDK 日志封装时，直接向 `luo9_log` 发布同样结构的 JSON 即可；无法解析的载荷只记 debug，发布失败在插件侧静默忽略。
- 不使用该接口的插件行为不变；`plugin_ai_chat` 的现有 tracing 管线通过转发层自动同步到宿主，原有的 `ai_chat.log` 文件日志继续保留。

---

## WebUI 管理

WebUI 访问地址以启动日志为准（示例配置 `host = "127.0.0.1"`，地址是 `http://127.0.0.1:27080?token=xxxxx`，仅本机可访问；省略 `[webui].host` 时代码缺省 `0.0.0.0`（所有网卡），日志会打印 `http://0.0.0.0:27080?...`），插件页支持：

- 查看已安装插件、运行状态、优先级、阻断开关
- 运行状态徽章区分「运行中 / ⓘ 加载失败 / ⚠ 未运行 / 已停止」：「ⓘ 加载失败」会就地写明原因（缺 `plugin_main`、feature 未启用、白名单未列、初始化失败），「⚠ 未运行」表示文件还在但线程已退出，两者都可点「重载」恢复
- 上传插件文件（支持 `.dll` / `.so` / `.py` / `.jar` / `.js`，上传后立即替换并加载；`.disabled` 文件只保存不加载）与删除插件文件
- 启用、禁用、热重载
- 在插件商店更新/一键更新：先完整下载，再在锁外等待旧实例退出，最后原子替换并重新加载；旧实例线程未退出也会继续替换并加载新实例，同时提示重启清理
- 改优先级和阻断开关
- 实时查看运行日志
- 从插件商店安装

WebUI 里改优先级和阻断开关会写回配置文件；启用/禁用是通过重命名插件文件生效的，不改配置。

---

## Feature flags 速查

| Feature | 说明 | 依赖 |
|---|---|---|
| `python-plugin` | 嵌入 CPython 解释器 | `pyo3` |
| `java-plugin` | 嵌入 JVM | `jni` |
| `quickjs-plugin` | 嵌入 QuickJS 引擎 | `rquickjs` |

只有这三个 feature 会影响构建。未启用时对应的插件文件不会被加载，但仍会出现在 WebUI 的插件列表里，
标注「当前构建未启用 xxx feature」——看到这句就说明要重新编译宿主，而不是插件写错了。
