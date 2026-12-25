# C++ 插件开发

## 当前状态

C++ SDK 已完成（状态与 [README](https://github.com/luo9-bot/luo9_bot) 的 SDK 表一致），提供 Bus、Command、Payload、Bot 与 CommandMatcher；示例插件见 `luo9-bot/plugin-cpp-example`。本文档还在持续补充细节。

可以参考：

- [FFI 接口规范](/sdk/ffi-interface) — C++ 直接调用这些 C 函数即可
- [Rust 插件开发](/sdk/rust/) — 参考 Rust SDK 的实现思路

## 快速了解

C++ 插件的基本结构（宿主已在加载插件前初始化总线，插件内不要调用 `Bus::init()`）：

```cpp
#include "luo9_sdk.h"

extern "C" void plugin_main() {
    int sub_id = Bus::topic("luo9_message").subscribe();

    while (true) {
        try {
            std::string msg = Bus::topic("luo9_message").wait_pop(sub_id);
            // 处理消息...
        } catch (const std::runtime_error&) {
            break;  // 被取消订阅（SDK 抛出异常）
        }
    }
}
```

详细文档仍在持续补充。
