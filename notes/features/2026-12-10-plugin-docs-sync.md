# 2026-12-10 插件编写文档与当前运行时对齐

## 方向判定

本次方向是「完善 docs，跟进所有插件编写教程，适配最新的插件逻辑」。

仓库里已有两份插件编写材料：

- 根目录 `PLUGIN_GUIDE.md`，讲四种运行时怎么打包、怎么放、怎么配；
- docs 站的 `docs/guide/plugin-system.md` 与 `docs/sdk/`，讲插件系统概念和 Rust 入门。

今天白天的 T5/T6 已经补过 `docs/api/webui.md`、README 与 CLAUDE.md，但插件编写材料没有动过，且已与代码脱节：

- `PLUGIN_GUIDE.md` 的「Feature Flags 速查」还列着 `bot_debug`、`plugin_dispatch_debug`。这两个 feature 在今天的 T2 里已从 `Cargo.toml` 删除，照着文档构建会直接报「package does not contain this feature」。
- 同一份文档把配置段写成 `[plugin]`，实际解析的是 `[plugins]`；`enabled` 默认值、`auto_load` 的白名单语义都没写。
- Java 示例的类名是 `MyPlugin`，而 `src/plugin/embedded/jvm.rs` 只查找 `com.luo9.plugin.PluginMain` 的静态 `plugin_main()`，照抄一定加载失败。
- QuickJS 示例自己调 `luo9_bus_subscribe`，绕开宿主预分配的 subscriber；宿主用 `publish_to` 定向推送，自己新建的 subscriber 收不到消息。
- docs 站的 `plugin-system.md` 只讲「找到 DLL/SO，用 dlopen 加载」，没提 `.py`/`.jar`/`.js` 与 feature flag；`docs/sdk/index.md` 的 Topic 表缺 `luo9_sent`、`luo9_api_response`。

## 候选切片

### 候选 A：插件编写文档与运行时实现对齐（选中）

- 用户可见行为：照文档写的插件能构建、能被扫描到、能收到优先级分发的消息；文档里的 feature、配置段、入口类名与运行时一致。
- 涉及文件：`PLUGIN_GUIDE.md`（重写）、`docs/guide/plugin-system.md`（重写）、`docs/sdk/index.md`（语言表与 Topic 表）、`docs/sdk/rust/index.md`（SDK 版本与工具链版本）。
- 配置项变化：无。只把 `[plugins]` 段与 `[[plugins.plugins]]` 的现有字段写清楚。
- 预计改动量：约 350 行文档。实际改动 287 增 161 删（净增 126 行）：`PLUGIN_GUIDE.md` 整篇重写占 387 行差异，其余三个文件各十几行。超过 400 行的指导线，原因是重写而非新增内容，剩余部分（C++/Python SDK 教程）已作为候选 B 顺延，记录在下方「刻意不做」。
- 风险：低，纯文档。唯一风险是把运行时行为写错，因此每条结论都对应源码位置（loader/embedded/dispatch/manager/task/version/sender），不引用本仓库看不到的 SDK 源码。

### 候选 B：把 docs/sdk/cpp 与 docs/sdk/python 的「即将推出」占位换成完整教程

- 用户可见行为：docs 站出现 C++、Python 两套可照抄的教程。
- 涉及文件：`docs/sdk/cpp/index.md`、`docs/sdk/python/index.md`、`docs/sdk/index.md`、`docs/.vitepress/config.mts`。
- 配置项变化：无。
- 预计改动量：约 250 行。
- 风险：中高。仓库里没有 `sdk/cpp`、`sdk/python` 源码（Rust SDK 已改成 crates.io 的 `luo9_sdk 0.8.0-beta.4`，其余 SDK 在独立仓库，README 标为开发中）。没有头文件和包名可核对，写出来只能靠猜，容易把「即将推出」换成「写错的教程」。
- 结论：先不做。等 SDK 仓库可见或文档能引用真实头文件时再补。

### 候选 C：新增 docs/guide/plugin-protocol.md 协议参考页

- 用户可见行为：任务、版本查询、发送回执三套线协议单独成页，侧边栏可直接跳。
- 涉及文件：新增 `docs/guide/plugin-protocol.md`、`docs/.vitepress/config.mts`。
- 配置项变化：无。
- 预计改动量：约 120 行。
- 风险：低，但内容与候选 A 重叠；两份主教程还没对齐就先拆第三份，同一事实要在三处维护，漂移只会更快。
- 结论：先不做。协议章节并入候选 A 的两份材料。

## 目标

让照文档写插件的人不会踩到代码已经变了的部分：feature 只有三个、配置段是 `[plugins]`、四种运行时的入口与依赖注入方式、禁用与热重载的真实时序、任务/版本/回执三套线协议。

## 用户可见行为

1. 按 `PLUGIN_GUIDE.md` 的构建命令能构建成功，不再出现已删除的 feature。
2. Java 插件按文档把主类写成 `com.luo9.plugin.PluginMain`，能被 `JvmRuntime` 找到。
3. QuickJS 插件按文档读取 `__luo9_subscribers`，能收到优先级分发的定向消息。
4. docs 站的插件系统页能看到四种运行时的加载路径与 `auto_load` 白名单语义。
5. docs 站的 Topic 表能查到 `luo9_sent`、`luo9_api_response`、`luo9_task_miso`。

## 配置项

不新增配置。文档写清现有的：

- `[plugins]`：`enabled`（默认 true）、`plugin_dir`（默认 `plugins`）、`auto_load`（默认 true，false 时只加载白名单）、`[[plugins.plugins]]`。
- `[[plugins.plugins]]`：`name`、`priority`（默认 0）、`block_enabled`（默认 false）。

## 涉及模块

仅文档：`PLUGIN_GUIDE.md`、`docs/guide/plugin-system.md`、`docs/sdk/index.md`、`docs/sdk/rust/index.md`。不改 Rust 代码、不改前端、不改配置样例。

## 验收标准

1. `cargo check` 通过（确认本轮没有误碰代码）。
2. `cd docs && npm run docs:build` 成功。
3. `grep -n "bot_debug\|plugin_dispatch_debug" PLUGIN_GUIDE.md` 无输出；`grep -n "^\[plugin\]" PLUGIN_GUIDE.md` 无输出。
4. 文档中的运行时结论逐条对应源码：`loader.rs`（扫描与命名）、`embedded/{python,jvm,quickjs}.rs`（入口与注入）、`dispatch.rs`（定向推送与阻断）、`manager.rs`（禁用与热重载）、`task.rs`、`version.rs`、`sender.rs`（协议）。
5. docs 站 Topic 表包含 `luo9_sent`、`luo9_api_response`，语言表覆盖四种运行时。
6. `luo9_send` 的示例在 `PLUGIN_GUIDE.md` 与 `docs/sdk/bus.md` 里都是 `{"action":{"<变体名>":{...}}}`，与 `SendRequest` 的 serde 结构一致。

## 刻意不做

- 不改代码。`jvm.rs` 的 `_subscriber_ids` 未使用、QuickJS 原始 FFI 不查预分配表，属于实现问题，需要单独一轮修，文档只如实标注为已知限制。
- 不补 C++、Python SDK 教程（无源码可核）。
- 不动 docs 侧边栏结构，不新增页面。

## 实施中的额外发现

- `docs/sdk/bus.md` 里 `luo9_send` 的示例还是平铺 JSON（`{"action":"send_group_msg","group_id":123,...}`），和 `SendRequest` 的 `{"action":{"send_group_msg":{...}}}` 不符，宿主会解析失败。本轮一并改正。
- 文档里原先说 Java 示例类名可以随意，实际 `JvmRuntime` 只找 `com.luo9.plugin.PluginMain`，本轮已改正并标注订阅 ID 尚未注入的现状。
