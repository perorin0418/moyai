//! membership が外に頼むことの窓口。実装は infrastructure と provisioning にある。
use super::protocol::*;
use crate::membership::domain::{NodeConfig, PoolConfig};
use chrono::{DateTime, Local};
use std::any::Any;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonOp {
    EnableNow,
    Start,
    Stop,
    DisableNow,
    /// 止めずに、起動時の有効化だけをやめる（常駐プロセス自身が使う）
    Disable,
    IsActive,
    /// 有効になっていれば true
    IsEnabled,
}

/// POL-0006-APPLY-PORT：適用の窓口。provisioning が実装する
pub trait ApplyPort: Send + Sync {
    /// この PC の役割で設定を適用する。戻り値は利用者に知らせること
    fn apply(&self, config: &PoolConfig, self_ip: Ipv4Addr) -> Result<Vec<String>, String>;
    /// moyai が置いたものを取り除く。戻り値は利用者に知らせること
    fn remove(&self) -> Result<Vec<String>, String>;
    /// join の間の 8740 番の許可。追加したら true
    fn open_join_port(&self, config: &PoolConfig) -> Result<bool, String>;
    fn close_join_port(&self, config: &PoolConfig) -> Result<(), String>;
    /// 常駐プロセスの操作。IsActive は動いていれば true
    fn daemon(&self, op: DaemonOp) -> Result<bool, String>;
}

pub trait StateRepository: Send + Sync {
    /// state.toml と join.toml を読む
    fn load(&self) -> Result<NodeConfig, String>;
    /// ロックを取って読み、変えて、変わった分を書く
    fn update(&self, f: &mut dyn FnMut(&mut NodeConfig)) -> Result<(), String>;
    /// 適用を 1 つずつ行うためのロック（プロセスの間でも有効）
    fn apply_lock(&self) -> Result<Box<dyn Any>, String>;
    /// 手で書く設定ファイルを読む。path が None なら /etc/moyai/moyai.toml。
    /// 省いた項目は base の値にする。base が None なら既定値にする
    fn read_config_file(&self, path: Option<&str>, base: Option<&PoolConfig>) -> Result<PoolConfig, String>;
    /// 確定した設定で moyai.toml を書き直す。適用していない手での書き換えは別のファイルに残す
    fn write_config_file(
        &self,
        config: &PoolConfig,
        previous: Option<&PoolConfig>,
        now: DateTime<Local>,
    ) -> Result<(), String>;
}

/// ほかの PC への送信。Err は応答が無かった（理由）
pub trait PeerClient: Send + Sync {
    fn reserve(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &Reserve) -> Result<Ack, String>;
    fn extend(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &ReservationRef) -> Result<Ack, String>;
    fn release(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &ReservationRef) -> Result<Ack, String>;
    fn distribute(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &Distribute) -> Result<Ack, String>;
    fn confirm(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &Confirm) -> Result<Ack, String>;
    fn result(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &ResultNotice) -> Result<Ack, String>;
    fn status(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &StatusQuery) -> Result<StatusReply, String>;
    fn config(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &ConfigQuery) -> Result<ConfigReply, String>;
    fn join(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &JoinRequest) -> Result<JoinReply, String>;
    fn removed(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &Removed) -> Result<Ack, String>;
    fn in_use(&self, from: Option<Ipv4Addr>, to: Ipv4Addr, req: &InUseQuery) -> Result<InUseReply, String>;
}

/// POL-0009-IN-USE-PORT：使用中の確認の窓口。provisioning が実装する
pub trait InUsePort: Send + Sync {
    /// この PC のプロセスがプロジェクトのファイルを使っていれば true。調べられなければ Err
    fn check(
        &self,
        config: &PoolConfig,
        self_ip: Ipv4Addr,
        project: &str,
        move_id: &str,
        renamed: bool,
    ) -> Result<bool, String>;
}

/// この PC の共有に提供するディスクの容量と空き（monitoring が実装する）
pub trait DiskReport: Send + Sync {
    fn capacity(&self, config: &PoolConfig, self_ip: Ipv4Addr) -> Option<(u64, u64)>;
}

/// 端末のコマンドから、この PC の常駐プロセスへの依頼（Unix ソケット）
pub trait DaemonLink {
    /// join を依頼して結果を待つ。接続が切れたら None
    fn join(&self, peer: Ipv4Addr, self_ip: Option<Ipv4Addr>) -> Option<super::JoinReport>;
    /// join の途中か。問い合わせられなければ None
    fn join_in_progress(&self) -> Option<bool>;
}
