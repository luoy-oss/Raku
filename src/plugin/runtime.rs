// src/plugin/runtime.rs
use std::collections::HashMap;
use std::thread::JoinHandle;
use std::time::Duration;

/// 插件运行时抽象
///
/// 所有插件类型（原生 DLL、Python、Java 等）统一实现此 trait，
/// 使宿主的分发层和管理层无需感知具体运行时类型。
pub trait PluginRuntime: Send {
    /// 启动插件，传入宿主预分配的 subscriber ID 映射
    fn start(&mut self, subscriber_ids: HashMap<String, usize>) -> Result<(), String>;

    /// 检查插件是否仍在运行
    fn is_alive(&self) -> bool;

    /// 等待插件线程结束（调用方需先取消订阅，并在插件提供退出回调时调用 `request_exit`）。
    ///
    /// timeout 为 None 时一直等到线程结束（删除/替换插件文件前的强制等待），
    /// 为 Some 时最多等这么久。返回线程是否已结束：false 表示已超时，
    /// 线程仍在后台收尾，调用方可以继续，但不该立刻删除它正在使用的文件。
    fn stop(&mut self, timeout: Option<Duration>) -> Result<bool, String>;

    /// 请求插件退出：插件提供退出回调时调用它并返回 true。
    ///
    /// 返回 false 表示插件没有注册退出回调，按约定无需处理退出，宿主不再等待
    /// 对应线程。默认实现即“没有退出回调”，嵌入式运行时可按同一约定接入。
    fn request_exit(&mut self) -> bool {
        false
    }

    /// 获取插件的 subscriber ID 映射
    fn subscriber_ids(&self) -> &HashMap<String, usize>;
}

/// 等待插件线程结束。
///
/// 线程无法被强杀：超时后留下一个后台 join 线程，与调用方解耦，
/// 避免把宿主（或 axum 的请求任务）永久挂住。
pub(crate) fn join_thread(handle: JoinHandle<()>, timeout: Option<Duration>) -> bool {
    let (finished_tx, finished_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = handle.join();
        let _ = finished_tx.send(());
    });
    match timeout {
        None => {
            let _ = finished_rx.recv();
            true
        }
        Some(timeout) => finished_rx.recv_timeout(timeout).is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// 不会退出的插件线程：超时后返回 false，且不能把调用方一起阻塞
    #[test]
    fn join_thread_reports_timeout_instead_of_blocking_forever() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        let start = Instant::now();
        assert!(!join_thread(handle, Some(Duration::from_millis(50))));
        assert!(start.elapsed() < Duration::from_secs(1));
        release.send(()).unwrap();
    }

    /// 已退出的线程：立刻返回 true
    #[test]
    fn join_thread_waits_for_finished_thread() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        release.send(()).unwrap();
        assert!(join_thread(handle, Some(Duration::from_secs(1))));
    }
}
