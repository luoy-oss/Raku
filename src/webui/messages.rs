//! WebUI「消息」页：最近收发消息的增量读取接口。
use super::*;

#[derive(Deserialize)]
pub(crate) struct MessageQuery {
    /// 客户端最后看到的记录序号；缺省表示「从头要」
    after: Option<u64>,
}

#[derive(Serialize)]
struct MessageStream {
    records: Vec<crate::message::history::MessageRecord>,
    /// 服务端当前最新序号，客户端下次拿它当 `after`
    last_seq: u64,
}

pub(crate) async fn api_messages(Query(query): Query<MessageQuery>) -> impl IntoResponse {
    let (records, last_seq) = crate::message::history::snapshot(query.after);
    Json(MessageStream { records, last_seq })
}
