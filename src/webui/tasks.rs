//! 定时任务面板 API：读取调度器任务快照，手动触发与取消。
//!
//! 任务表由 `plugin::task` 独占持有，这里只做鉴权后的转发，不缓存任何副本，
//! 因此 WebUI 看到的永远是调度器里真实生效的任务。

use super::*;
use crate::plugin::task::{TaskSnapshot, cancel_task, task_snapshots, trigger_task};

#[derive(Serialize)]
pub(crate) struct TaskListResponse {
    tasks: Vec<TaskSnapshot>,
    total: usize,
}

/// GET /api/tasks：列出当前调度器里的所有任务
pub(crate) async fn api_tasks() -> Json<TaskListResponse> {
    let tasks = task_snapshots();
    Json(TaskListResponse {
        total: tasks.len(),
        tasks,
    })
}

/// POST /api/tasks/{name}/trigger：立即发布一次 tick，与到期触发同一条路径
pub(crate) async fn api_task_trigger(Path(name): Path<String>) -> (StatusCode, Json<MsgResponse>) {
    if trigger_task(&name) {
        info!("[webui] 手动触发定时任务: name={}", name);
        json_ok(&format!("已触发任务 {}", name))
    } else {
        json_err(StatusCode::NOT_FOUND, &format!("任务不存在: {}", name))
    }
}

/// DELETE /api/tasks/{name}：取消任务
pub(crate) async fn api_task_cancel(Path(name): Path<String>) -> (StatusCode, Json<MsgResponse>) {
    if cancel_task(&name) {
        info!("[webui] 已取消定时任务: name={}", name);
        json_ok(&format!("已取消任务 {}", name))
    } else {
        json_err(StatusCode::NOT_FOUND, &format!("任务不存在: {}", name))
    }
}
