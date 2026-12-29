//! この PC が持つ設定と、その状態（集約 NodeConfig）
use super::config::PoolConfig;
use super::sync_state::{ChangeResult, ConfigConfirmed, ConfigRolledBack, MemberLeft};
use super::values::*;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::time::Duration;

/// POL-0003-RESERVATION-EXPIRY
pub const RESERVATION_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub id: String,
    /// 始めた PC
    pub from: Ipv4Addr,
    /// 最後に連絡を受けた時刻（UNIX 時刻のミリ秒）
    pub touched_ms: u64,
    /// プロジェクトの移動の予約（POL-0010-MOVE-RESERVATION）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moving: bool,
}

impl Reservation {
    pub fn expired(&self, now: Duration) -> bool {
        now.saturating_sub(Duration::from_millis(self.touched_ms)) >= RESERVATION_TTL
    }
}

/// join の途中の状態（/etc/moyai/join.toml）。確定するまで state.toml は書き換えない
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinContext {
    /// join の相手
    pub peer: Ipv4Addr,
    pub self_ip: Ipv4Addr,
    pub pool_id: PoolId,
    /// この join で 8740 番の許可を追加したか
    #[serde(default)]
    pub port_added: bool,
    /// 確認を続けるために、この join で常駐プロセスを有効にしたか
    #[serde(default)]
    pub enabled_service: bool,
    /// 取得した設定
    pub fetched: PoolConfig,
    /// 配布を受けて適用した設定
    pub pending: Option<PoolConfig>,
    pub reservation: Option<Reservation>,
}

impl JoinContext {
    /// 相手の答えを待てず、定期の処理で確認を続けている。このときだけ uninstall で中止できる
    pub fn waiting(&self) -> bool {
        // retry_join_later が残す、識別子の無い予約
        self.reservation.as_ref().is_some_and(|r| r.id.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeConfigState {
    Unjoined,
    Idle,
    Reserved,
    Pending,
    Joining,
    JoinPending,
    Left,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub pool_id: Option<PoolId>,
    pub self_ip: Option<Ipv4Addr>,
    #[serde(default)]
    pub left: bool,
    /// 確定した設定の復元に失敗したので、適用をやり直す
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restore: bool,
    /// 利用者に対処してほしいこと
    pub notice: Option<String>,
    pub confirmed: Option<PoolConfig>,
    pub pending: Option<PoolConfig>,
    pub reservation: Option<Reservation>,
    pub result: Option<ChangeResult>,
    /// state.toml とは別のファイルに置く
    #[serde(skip)]
    pub join: Option<JoinContext>,
}

impl NodeConfig {
    pub fn state(&self) -> NodeConfigState {
        use NodeConfigState::*;
        if let Some(join) = &self.join {
            if join.pending.is_some() {
                JoinPending
            } else {
                Joining
            }
        } else if self.left {
            Left
        } else if self.confirmed.is_none() {
            Unjoined
        } else if self.pending.is_some() {
            Pending
        } else if self.reservation.is_some() {
            Reserved
        } else {
            Idle
        }
    }

    fn expect(&self, from: &[NodeConfigState]) -> Result<(), DomainError> {
        if from.contains(&self.state()) {
            Ok(())
        } else {
            Err(DomainError(match self.state() {
                NodeConfigState::Unjoined | NodeConfigState::Left => "この PC は参加していません".into(),
                NodeConfigState::Idle => "この PC は既に参加済みです".into(),
                _ => "ほかの変更の途中です。少し待ってから、もう一度実行してください".into(),
            }))
        }
    }

    /// 以前参加していた記録があるか（INV-0014-INSTALL-NOT-MEMBER）
    pub fn has_record(&self) -> bool {
        self.confirmed.is_some() || self.left
    }

    /// 参加している（確定した設定があり、left でも join の途中でもない）
    pub fn participating(&self) -> bool {
        !self.left && self.join.is_none() && self.confirmed.is_some()
    }

    pub fn initialize_first(&mut self, config: PoolConfig, pool_id: PoolId, self_ip: Ipv4Addr) {
        *self = NodeConfig {
            pool_id: Some(pool_id),
            self_ip: Some(self_ip),
            confirmed: Some(config),
            ..Default::default()
        };
    }

    pub fn request_join(&mut self, join: JoinContext) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Unjoined, NodeConfigState::Left])?;
        self.join = Some(join);
        Ok(())
    }

    /// join をやめる。state.toml は始めたときのままなので、unjoined か left に戻る
    fn abandon_join(&mut self, from: NodeConfigState) -> Result<(), DomainError> {
        self.expect(&[from])?;
        self.join = None;
        Ok(())
    }

    pub fn join_rejected(&mut self) -> Result<(), DomainError> {
        self.abandon_join(NodeConfigState::Joining)
    }
    pub fn join_rejected_left(&mut self) -> Result<(), DomainError> {
        self.abandon_join(NodeConfigState::Joining)
    }
    pub fn join_expired(&mut self) -> Result<(), DomainError> {
        self.abandon_join(NodeConfigState::Joining)
    }
    pub fn join_expired_left(&mut self) -> Result<(), DomainError> {
        self.abandon_join(NodeConfigState::Joining)
    }
    pub fn join_rolled_back(&mut self) -> Result<(), DomainError> {
        self.abandon_join(NodeConfigState::JoinPending)
    }
    pub fn join_rolled_back_left(&mut self) -> Result<(), DomainError> {
        self.abandon_join(NodeConfigState::JoinPending)
    }

    fn become_member(&mut self, config: PoolConfig) -> Result<ConfigConfirmed, DomainError> {
        let join = self.join.take().ok_or_else(|| DomainError("join の途中ではありません".into()))?;
        let revision = config.revision;
        *self = NodeConfig {
            pool_id: Some(join.pool_id),
            self_ip: Some(join.self_ip),
            confirmed: Some(config),
            ..Default::default()
        };
        Ok(ConfigConfirmed { revision })
    }

    /// 参加中に uninstall した PC が、ほかの PC の確定した設定で戻る
    pub fn join_existing_member(&mut self, config: PoolConfig) -> Result<ConfigConfirmed, DomainError> {
        self.expect(&[NodeConfigState::Joining])?;
        self.become_member(config)
    }

    pub fn join_distribution(&mut self, config: PoolConfig) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Joining])?;
        if let Some(join) = &mut self.join {
            join.pending = Some(config);
        }
        Ok(())
    }

    pub fn join_confirmed(&mut self, config: PoolConfig) -> Result<ConfigConfirmed, DomainError> {
        self.expect(&[NodeConfigState::JoinPending])?;
        self.become_member(config)
    }

    /// INV-0001-ONE-RESERVATION
    pub fn accept_reservation(&mut self, reservation: Reservation) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Idle])?;
        self.reservation = Some(reservation);
        Ok(())
    }

    pub fn release_reservation(&mut self) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Reserved])?;
        self.reservation = None;
        Ok(())
    }

    pub fn receive_distribution(&mut self, config: PoolConfig) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Reserved])?;
        self.pending = Some(config);
        Ok(())
    }

    fn set_confirmed(&mut self, config: PoolConfig) -> Result<(), DomainError> {
        // INV-0002-REVISION-INCREASES
        if self.confirmed.as_ref().is_some_and(|c| config.revision < c.revision) {
            return Err(DomainError("確定した変更の番号は減らせません".into()));
        }
        self.confirmed = Some(config);
        self.restore = false;
        self.pending = None;
        self.reservation = None;
        Ok(())
    }

    pub fn confirm(&mut self) -> Result<ConfigConfirmed, DomainError> {
        self.expect(&[NodeConfigState::Pending])?;
        let config = self.pending.clone().ok_or_else(|| DomainError("確定していない設定がありません".into()))?;
        let revision = config.revision;
        self.set_confirmed(config)?;
        Ok(ConfigConfirmed { revision })
    }

    /// `applied` は適用できた N+2 の設定。失敗したら None で、番号は N のまま（INV-0013）
    pub fn roll_back(&mut self, applied: Option<PoolConfig>) -> Result<ConfigRolledBack, DomainError> {
        self.expect(&[NodeConfigState::Pending, NodeConfigState::Reserved])?;
        match applied {
            Some(config) => self.set_confirmed(config)?,
            None => {
                self.pending = None;
                self.reservation = None;
            }
        }
        Ok(ConfigRolledBack {
            revision: self.confirmed.as_ref().map(|c| c.revision).unwrap_or(ConfigRevision::FIRST),
            failed: Vec::new(),
        })
    }

    pub fn recover_unconfirmed(&mut self, config: PoolConfig) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Pending])?;
        self.set_confirmed(config)
    }

    /// 削除された。受け取った設定（あれば）を記録に残す
    pub fn leave(&mut self, config: Option<PoolConfig>) -> Result<MemberLeft, DomainError> {
        self.expect(&[NodeConfigState::Idle])?;
        let ip = self.self_ip.ok_or_else(|| DomainError("この PC の IP が分かりません".into()))?;
        if let Some(c) = config {
            self.set_confirmed(c)?;
        }
        self.left = true;
        self.restore = false;
        Ok(MemberLeft { ip })
    }

    pub fn uninstall(&mut self) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Idle, NodeConfigState::Left])?;
        self.left = true;
        self.restore = false;
        self.notice = None;
        Ok(())
    }

    /// 一度も参加していない PC の後片付け。記録を残さない
    pub fn clean_up(&mut self) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Unjoined])
    }

    /// 自動の同期で取得した設定を確定する
    pub fn sync(&mut self, config: PoolConfig) -> Result<(), DomainError> {
        self.expect(&[NodeConfigState::Idle])?;
        self.set_confirmed(config)
    }
}
