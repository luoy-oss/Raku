use crate::error::Result;
use crate::notice::{Notice, NoticeType};
use crate::plugin::dispatch_notice;
use tracing::{debug, warn};

pub fn handle_notice(notice: Notice) -> Result<()> {
    debug!("收到通知: {:?}", notice);

    if matches!(&notice.notice_type, NoticeType::Unknown) {
        warn!("未知通知类型: {:?}", notice);
    }

    dispatch_notice(notice);

    Ok(())
}
