//! PC の間の通信でやり取りする内容（JSON）。形を変えたら形式番号を上げる。
use crate::membership::domain::{ChangeResult, ConfigRevision, FormatNumber, PoolConfig, PoolId};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// 拒む理由
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// 問い合わせた PC が確定した設定で参加済みでない
    NotMember,
    /// 応答した PC 自身が参加していない
    NotParticipating,
    FormatMismatch,
    PoolMismatch,
    RevisionMismatch,
    Busy,
    /// プロジェクトの移動の予約を持っている
    Moving,
}

impl Refusal {
    pub fn label(self) -> &'static str {
        match self {
            Refusal::NotMember => "問い合わせた PC が確定した設定で参加済みでない",
            Refusal::NotParticipating => "応答した PC 自身が参加していない",
            Refusal::FormatMismatch => "形式番号が違う",
            Refusal::PoolMismatch => "共有ストレージが違う",
            Refusal::RevisionMismatch => "確定した変更の番号が違う",
            Refusal::Busy => "ほかの変更の途中",
            Refusal::Moving => "プロジェクトの移動中です",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ack {
    pub ok: bool,
    #[serde(default)]
    pub refusal: Option<Refusal>,
    #[serde(default)]
    pub revision: Option<ConfigRevision>,
    /// 適用に失敗した理由
    #[serde(default)]
    pub error: Option<String>,
}

impl Ack {
    pub fn ok() -> Self {
        Ack { ok: true, ..Default::default() }
    }
    pub fn refuse(refusal: Refusal, revision: Option<ConfigRevision>) -> Self {
        Ack { ok: false, refusal: Some(refusal), revision, error: None }
    }
    pub fn failed(error: impl Into<String>) -> Self {
        Ack { ok: false, error: Some(error.into()), ..Default::default() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reserve {
    pub pool_id: PoolId,
    pub format: FormatNumber,
    /// 始めた PC の確定した変更の番号
    pub revision: ConfigRevision,
    pub reservation_id: String,
    /// プロジェクトの移動の予約
    #[serde(default)]
    pub moving: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservationRef {
    pub reservation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Distribute {
    pub reservation_id: String,
    pub pool_id: PoolId,
    pub format: FormatNumber,
    pub config: PoolConfig,
    /// 変更前の内容（N+2）の送り直し。適用と確定を行う
    pub rollback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Confirm {
    pub reservation_id: String,
    pub result: ChangeResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultNotice {
    pub pool_id: PoolId,
    pub result: ChangeResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusQuery {
    pub pool_id: PoolId,
    pub format: FormatNumber,
    /// join の途中の番号の問い合わせ（参加待ちの PC からも受ける）
    #[serde(default)]
    pub joining: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatusReply {
    pub ok: bool,
    pub refusal: Option<Refusal>,
    pub revision: Option<ConfigRevision>,
    pub format: u32,
    pub capacity: Option<u64>,
    pub free: Option<u64>,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigQuery {
    pub format: FormatNumber,
    /// 同期のときは自分の識別子。join の取得では付けない
    pub pool_id: Option<PoolId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigReply {
    pub ok: bool,
    pub refusal: Option<Refusal>,
    pub config: Option<PoolConfig>,
    pub pool_id: Option<PoolId>,
    /// 問い合わせた PC が参加待ちとして載っているか
    pub pending: bool,
    /// 応答した PC から見た送り元の IP
    pub requester: Ipv4Addr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequest {
    pub format: FormatNumber,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JoinReply {
    pub confirmed: bool,
    /// 拒んだ理由やロールバックした理由
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Removed {
    pub pool_id: PoolId,
    pub config: PoolConfig,
}

/// 使用中の問い合わせ（POL-0009-IN-USE-PORT）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InUseQuery {
    pub pool_id: PoolId,
    pub format: FormatNumber,
    pub reservation_id: String,
    pub project: String,
    pub move_id: String,
    /// プロジェクトの名前を変えた後の確認
    pub renamed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InUseReply {
    pub ok: bool,
    #[serde(default)]
    pub refusal: Option<Refusal>,
    #[serde(default)]
    pub in_use: bool,
    /// 調べられなかった理由
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub revision: Option<ConfigRevision>,
    /// この移動の予約を持っているか
    #[serde(default)]
    pub reserved: bool,
}
