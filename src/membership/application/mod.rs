//! membership の application 層：設定の変更・参加・同期の手順。
mod change;
mod commands;
mod join;
mod maintenance;
mod move_reservation;
mod participant;
pub mod ports;
pub mod protocol;

pub use change::{ChangeOutcome, Problem};
pub use commands::{CommandError, InstallOptions};
pub use join::JoinReport;
pub use move_reservation::MoveLease;

use crate::foundation::infrastructure::platform::{Clock, Host, Output};
use crate::membership::domain::{ConfigSyncState, FormatNumber, MemberState, NodeConfig, PoolConfig, PoolId, FORMAT_NUMBER};
use ports::{ApplyPort, DiskReport, InUsePort, PeerClient, StateRepository};
use std::net::Ipv4Addr;
use std::sync::Arc;

pub struct Membership {
    pub clock: Arc<dyn Clock>,
    pub host: Arc<dyn Host>,
    pub repo: Arc<dyn StateRepository>,
    pub apply: Arc<dyn ApplyPort>,
    pub peers: Arc<dyn PeerClient>,
    pub disks: Arc<dyn DiskReport>,
    pub in_use: Arc<dyn InUsePort>,
    pub out: Arc<dyn Output>,
    /// この PC の形式番号（テストで変えられる）
    pub format: FormatNumber,
}

/// 画面と moyai status に渡す、この PC の設定
#[derive(Debug, Clone)]
pub struct NodeView {
    pub self_ip: Option<Ipv4Addr>,
    pub config: Option<PoolConfig>,
    pub pool_id: Option<PoolId>,
    pub participating: bool,
    pub left: bool,
    pub role_label: &'static str,
    /// (IP, 役割の名前, 参加済みか, ストレージを提供するか)
    pub members: Vec<MemberView>,
}

#[derive(Debug, Clone)]
pub struct MemberView {
    pub ip: Ipv4Addr,
    pub role_label: &'static str,
    pub storage: bool,
    pub joined: bool,
}

impl Membership {
    pub fn default_format() -> FormatNumber {
        FORMAT_NUMBER
    }

    pub(crate) fn load(&self) -> NodeConfig {
        match self.repo.load() {
            Ok(n) => n,
            Err(e) => {
                self.out.error(&e);
                NodeConfig::default()
            }
        }
    }

    /// ファイルロックの中で state.toml を読み、変えて、書き戻す
    pub(crate) fn update<T: Default>(&self, f: impl FnOnce(&mut NodeConfig) -> T) -> Result<T, String> {
        let mut f = Some(f);
        let mut result = T::default();
        self.repo.update(&mut |node| {
            if let Some(f) = f.take() {
                result = f(node);
            }
        })?;
        Ok(result)
    }

    /// state.toml と join.toml が壊れているか読めなければ、その理由。「参加していない」とは扱わない
    pub fn state_error(&self) -> Option<String> {
        self.repo.load().err()
    }

    pub fn view(&self) -> NodeView {
        let node = self.load();
        let participating = node.participating();
        let config = node.confirmed.clone();
        let role = match (&config, node.self_ip) {
            (Some(c), Some(ip)) if participating => c.role_of(ip),
            _ => crate::membership::domain::Role::NotMember,
        };
        let members = config
            .iter()
            .flat_map(|c| &c.members)
            .map(|m| MemberView {
                ip: m.ip,
                role_label: m.role.label(),
                storage: m.role == crate::membership::domain::Role::Storage,
                joined: m.joined,
            })
            .collect();
        NodeView {
            self_ip: node.self_ip,
            config,
            pool_id: node.pool_id,
            participating,
            left: node.left,
            role_label: role.label(),
            members,
        }
    }

    /// 各 PC の確定した変更の番号を問い合わせて、設定の状態を作る
    pub fn sync_state(&self) -> ConfigSyncState {
        let node = self.load();
        let mut state = ConfigSyncState {
            revision: node.confirmed.as_ref().map(|c| c.revision),
            members: Vec::new(),
            last_result: node.result.clone(),
            notices: node.notice.clone().into_iter().collect(),
        };
        if node.join.as_ref().is_some_and(|j| j.waiting()) {
            state.notices.push(
                "参加できたかを確認できていないので、確認を続けています。中止するなら sudo moyai uninstall を実行してください".into(),
            );
        }
        let (Some(config), Some(self_ip)) = (&node.confirmed, node.self_ip) else {
            return state;
        };
        if !node.participating() {
            return state;
        }
        let others: Vec<Ipv4Addr> = config.joined().filter(|ip| *ip != self_ip).collect();
        let replies = self.query_all(&node, &others, false);
        // 同じ共有ストレージの PC が持つ番号のうち最大のもの。これに届かない PC は食い違っている（INV-0013）
        let failed_to_roll_back = node.result.as_ref().filter(|r| r.diverged.contains(&self_ip)).map(|r| r.revision);
        let latest = replies
            .iter()
            .filter_map(|(_, r)| r.as_ref())
            .filter(|r| r.ok || r.refusal == Some(protocol::Refusal::NotMember))
            .filter_map(|r| r.revision)
            .chain(failed_to_roll_back)
            .chain(state.revision)
            .max();
        for m in &config.members {
            let s = if !m.joined {
                MemberState::Pending
            } else if m.ip == self_ip {
                // 確定した設定の適用に失敗してやり直している間も食い違っている
                if state.revision == latest && !node.restore {
                    MemberState::Matching
                } else {
                    MemberState::Diverged
                }
            } else {
                match replies.iter().find(|(ip, _)| *ip == m.ip).and_then(|(_, r)| r.as_ref()) {
                    Some(r) if r.ok && r.revision == latest => MemberState::Matching,
                    Some(_) => MemberState::Diverged,
                    None => MemberState::Unknown,
                }
            };
            state.members.push((m.ip, s));
        }
        state
    }
}
