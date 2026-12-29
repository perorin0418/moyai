//! 設定の状態（ConfigSyncState）と、ドメインイベント
use super::values::*;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigConfirmed {
    pub revision: ConfigRevision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRolledBack {
    pub revision: ConfigRevision,
    pub failed: Vec<Ipv4Addr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRejected {
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberLeft {
    pub ip: Ipv4Addr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Confirmed,
    Rejected,
    RolledBack,
    AutoSynced,
}

/// 直前の変更の結果
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeResult {
    pub kind: ChangeKind,
    pub revision: ConfigRevision,
    /// 拒んだ理由や、適用に失敗した理由
    #[serde(default)]
    pub reasons: Vec<String>,
    /// ロールバックした PC
    #[serde(default)]
    pub rolled_back: Vec<Ipv4Addr>,
    /// ロールバックにも失敗して食い違っている PC
    #[serde(default)]
    pub diverged: Vec<Ipv4Addr>,
    /// 自動で一致させた PC
    #[serde(default)]
    pub synced: Vec<Ipv4Addr>,
}

impl ChangeResult {
    pub fn new(kind: ChangeKind, revision: ConfigRevision) -> Self {
        ChangeResult {
            kind,
            revision,
            reasons: Vec::new(),
            rolled_back: Vec::new(),
            diverged: Vec::new(),
            synced: Vec::new(),
        }
    }

    /// 自動の同期の結果は、前の失敗の内容を消さずに、一致させた PC を追記する
    pub fn keeping_failure(self, previous: Option<&ChangeResult>) -> ChangeResult {
        let failed = |r: &&ChangeResult| matches!(r.kind, ChangeKind::Rejected | ChangeKind::RolledBack);
        match previous.filter(failed) {
            Some(previous) if self.kind == ChangeKind::AutoSynced => {
                let mut kept = previous.clone();
                for ip in self.synced {
                    if !kept.synced.contains(&ip) {
                        kept.synced.push(ip);
                    }
                }
                kept
            }
            _ => self,
        }
    }

    /// 利用者に見せる文
    pub fn lines(&self) -> Vec<String> {
        let list = |ips: &[Ipv4Addr]| ips.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("、");
        let mut out = vec![match self.kind {
            ChangeKind::Confirmed => format!("変更が確定しました（変更の番号 {}）", self.revision),
            ChangeKind::Rejected => "変更しませんでした".to_string(),
            ChangeKind::RolledBack => format!("適用に失敗したので、ロールバックしました（変更の番号 {}）", self.revision),
            ChangeKind::AutoSynced => format!("自動で一致させた PC があります（変更の番号 {}）", self.revision),
        }];
        out.extend(self.reasons.iter().cloned());
        if !self.rolled_back.is_empty() {
            out.push(format!("ロールバックした PC：{}", list(&self.rolled_back)));
        }
        if !self.diverged.is_empty() {
            out.push(format!("食い違っている PC：{}（自動で一致させます）", list(&self.diverged)));
        }
        if !self.synced.is_empty() {
            out.push(format!("自動で一致させた PC：{}", list(&self.synced)));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    Matching,
    Diverged,
    Pending,
    /// 応答が無く判定できない（NodeStatus の応答なしで表す）
    Unknown,
}

impl MemberState {
    pub fn label(self) -> &'static str {
        match self {
            MemberState::Matching => "一致している",
            MemberState::Diverged => "食い違っている",
            MemberState::Pending => "参加待ち",
            MemberState::Unknown => "確認できません",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigSyncState {
    /// この PC の確定した変更の番号
    pub revision: Option<ConfigRevision>,
    pub members: Vec<(Ipv4Addr, MemberState)>,
    pub last_result: Option<ChangeResult>,
    /// 利用者に対処してほしいこと
    pub notices: Vec<String>,
}

impl ConfigSyncState {
    pub fn state_of(&self, ip: Ipv4Addr) -> MemberState {
        self.members.iter().find(|(i, _)| *i == ip).map(|(_, s)| *s).unwrap_or(MemberState::Unknown)
    }
}
