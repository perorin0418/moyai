//! monitoring の infrastructure 層：ほかの PC への状態の問い合わせ
use crate::foundation::infrastructure::http::Transport;
use crate::membership::domain::FormatNumber;
use crate::monitoring::application::{StatusAnswer, StatusSource};
use crate::monitoring::domain::PoolId;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

const STATUS_TIMEOUT: Duration = Duration::from_secs(2);

pub struct HttpStatusSource {
    pub transport: Arc<dyn Transport>,
    /// このバイナリの形式番号
    pub format: FormatNumber,
}

#[derive(serde::Deserialize)]
struct Reply {
    ok: bool,
    capacity: Option<u64>,
    free: Option<u64>,
}

impl StatusSource for HttpStatusSource {
    fn status(&self, from: Ipv4Addr, to: Ipv4Addr, pool_id: &PoolId) -> Option<StatusAnswer> {
        // membership の状態の取得と同じ形（PC の間の通信）
        let body = serde_json::json!({ "pool_id": pool_id, "format": self.format, "joining": false });
        let (status, body) = self
            .transport
            .post(Some(from), to, "/peer/status", body.to_string().as_bytes(), STATUS_TIMEOUT)
            .ok()?;
        if status != 200 {
            return None;
        }
        let reply: Reply = serde_json::from_slice(&body).ok()?;
        Some(if reply.ok {
            StatusAnswer::Accepted(reply.capacity.zip(reply.free))
        } else {
            StatusAnswer::Refused
        })
    }
}
