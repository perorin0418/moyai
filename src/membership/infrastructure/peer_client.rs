//! ほかの PC への HTTP の送信。上限の時間は POL-0402-PEER-TIMEOUT
use crate::foundation::infrastructure::http::Transport;
use crate::membership::application::ports::PeerClient;
use crate::membership::application::protocol::*;
use serde::{de::DeserializeOwned, Serialize};
use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

pub const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
pub const DISTRIBUTE_TIMEOUT: Duration = Duration::from_secs(120);
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(300);
/// 使用中の確認は、プロジェクトの全ファイルを調べるので長くかかる
pub const IN_USE_TIMEOUT: Duration = Duration::from_secs(600);

pub struct HttpPeerClient {
    pub transport: Arc<dyn Transport>,
}

impl HttpPeerClient {
    fn post<Q: Serialize, A: DeserializeOwned>(
        &self,
        from: Option<Ipv4Addr>,
        to: Ipv4Addr,
        path: &str,
        req: &Q,
        timeout: Duration,
    ) -> Result<A, String> {
        let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let (status, body) = self.transport.post(from, to, path, &body, timeout).map_err(|e| match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => "時間内に応答がありません".to_string(),
            ErrorKind::ConnectionRefused => "接続を拒まれました".to_string(),
            _ => e.to_string(),
        })?;
        if status != 200 {
            return Err(format!("応答の状態コードが {status} です"));
        }
        serde_json::from_slice(&body).map_err(|_| "応答を読めません".to_string())
    }
}

macro_rules! peer {
    ($name:ident, $path:literal, $req:ty, $reply:ty, $timeout:expr) => {
        fn $name(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &$req) -> Result<$reply, String> {
            self.post(from, to, $path, req, $timeout)
        }
    };
}

impl PeerClient for HttpPeerClient {
    peer!(reserve, "/peer/reserve", Reserve, Ack, CONTROL_TIMEOUT);
    peer!(extend, "/peer/extend", ReservationRef, Ack, CONTROL_TIMEOUT);
    peer!(release, "/peer/release", ReservationRef, Ack, CONTROL_TIMEOUT);
    peer!(distribute, "/peer/distribute", Distribute, Ack, DISTRIBUTE_TIMEOUT);
    peer!(confirm, "/peer/confirm", Confirm, Ack, CONTROL_TIMEOUT);
    peer!(result, "/peer/result", ResultNotice, Ack, CONTROL_TIMEOUT);
    peer!(status, "/peer/status", StatusQuery, StatusReply, STATUS_TIMEOUT);
    peer!(config, "/peer/config", ConfigQuery, ConfigReply, FETCH_TIMEOUT);
    peer!(join, "/peer/join", JoinRequest, JoinReply, JOIN_TIMEOUT);
    peer!(removed, "/peer/removed", Removed, Ack, FETCH_TIMEOUT);
    peer!(in_use, "/peer/in-use", InUseQuery, InUseReply, IN_USE_TIMEOUT);
}
