use crate::event::MetaEvent;
use crate::event::MetaEventType;
use crate::plugin::dispatch_meta_event;

use crate::error::{LNErr, Result};

pub fn handle_event(meta_event: MetaEvent) -> Result<()> {
    println!("meta_event：{:?}", meta_event);
    match meta_event.meta_event_type {
        MetaEventType::Heartbeat | MetaEventType::Lifecycle => {
            dispatch_meta_event(meta_event);
        }
        _ => {
            use tracing::warn;
            warn!("不支持的事件类型: {:?}", meta_event.meta_event_type);
            return Err(LNErr::UnknownMetaEventType);
        }
    }

    Ok(())
}
