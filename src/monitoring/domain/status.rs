use std::net::Ipv4Addr;
use std::time::Duration;

/// 接続の状態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    /// マウントしていて NFS のポートに接続できる
    Connected,
    /// NFS のポートに接続できず、切り離した
    Detached,
    /// NFS のポートに接続できるが、まだマウントしていない
    Unmounted,
    /// moyai のポートに応答する（ディスクをマウントしない PC）
    Responding,
    Silent,
    Pending,
    /// 監視を終えた
    Removed,
}

impl ConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionState::Connected => "接続",
            ConnectionState::Detached => "切り離し中",
            ConnectionState::Unmounted => "未接続",
            ConnectionState::Responding => "応答あり",
            ConnectionState::Silent => "応答なし",
            ConnectionState::Pending => "参加待ち",
            ConnectionState::Removed => "監視の対象外",
        }
    }
}

/// 共有に提供するディスクの容量。分からないものは 0 にしない
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capacity {
    Bytes { total: u64, free: u64 },
    Unknown,
    /// ディスクを提供しない PC
    NotProvided,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeStatus {
    pub ip: Ipv4Addr,
    pub is_self: bool,
    pub connection: ConnectionState,
    pub capacity: Capacity,
    /// 問い合わせを始めた時刻（問い合わせた PC の時計の、UNIX 時刻からの経過時間）
    pub acquired_at: Duration,
    /// この PC だけ：共有ストレージをマウントしているか
    pub pool_mounted: Option<bool>,
}
