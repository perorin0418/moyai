//! 1 回の設定の変更（集約 ConfigChange）
use super::config::{Member, PoolConfig};
use super::sync_state::{ChangeRejected, ConfigConfirmed, ConfigRolledBack};
use super::values::*;
use std::net::Ipv4Addr;

/// 利用者が変えようとしている内容
#[derive(Debug, Clone)]
pub enum Change {
    /// 参加待ちとして追加する
    Add { ip: Ipv4Addr, role: Role },
    Remove { ip: Ipv4Addr },
    Settings { lan_range: LanRange, min_free: MinFree },
    /// 手で書いた設定ファイル（moyai apply）
    Apply { file: PoolConfig },
    /// 参加待ちの PC を参加済みにする
    Join { ip: Ipv4Addr },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigChangeState {
    Reserving,
    Distributing,
    Confirmed,
    RolledBack,
    Rejected,
}

#[derive(Debug, Clone)]
pub struct ConfigChange {
    pub state: ConfigChangeState,
    pub before: PoolConfig,
    pub after: PoolConfig,
    /// 予約と配布の対象（始めた PC を含む）
    pub targets: Vec<Ipv4Addr>,
    /// この変更で削除する PC
    pub removed: Vec<Ipv4Addr>,
    /// この変更で参加済みにする PC
    pub joining: Option<Ipv4Addr>,
}

impl ConfigChange {
    /// 予約を取る前に分かる規則をすべて検査する。`seen` は画面や設定ファイルに書かれた変更の番号
    pub fn start(
        current: &PoolConfig,
        change: Change,
        self_ip: Ipv4Addr,
        seen: Option<ConfigRevision>,
    ) -> Result<ConfigChange, Vec<DomainError>> {
        let one = |m: &str| Err(vec![DomainError(m.into())]);
        // INV-0009-STALE-REVISION-REJECTED
        if seen.is_some_and(|r| r != current.revision) {
            return one("ほかの人が設定を変えました。最新の設定を開き直してから、もう一度実行してください");
        }
        let mut after = current.clone();
        let mut joining = None;
        match change {
            Change::Add { ip, role } => {
                if role == Role::NotMember {
                    return one("役割は「ストレージを提供する」か「使うだけ」を指定してください");
                }
                if current.member(ip).is_some() {
                    return one(&format!("{ip} は既に設定にあります"));
                }
                after.members.push(Member { ip, role, joined: false });
            }
            Change::Remove { ip } => {
                // INV-0010-NO-SELF-REMOVAL
                if ip == self_ip {
                    return one("この PC 自身は削除できません。ほかの PC の Web 画面で削除してください");
                }
                if current.member(ip).is_none() {
                    return one(&format!("{ip} は設定にありません"));
                }
                after.members.retain(|m| m.ip != ip);
            }
            Change::Settings { lan_range, min_free } => {
                after.lan_range = lan_range;
                after.min_free = min_free;
            }
            Change::Apply { file } => {
                // INV-0020-APPLY-KEEPS-STATUS
                let mut errors = Vec::new();
                for old in &current.members {
                    match file.member(old.ip) {
                        None => errors.push(DomainError(format!(
                            "{} が設定ファイルにありません。PC の削除は Web 画面で行ってください",
                            old.ip
                        ))),
                        Some(new) if new.role != old.role => errors.push(DomainError(format!(
                            "{} の役割は変えられません。削除して参加待ちとして追加し直してください",
                            old.ip
                        ))),
                        Some(_) => {}
                    }
                }
                if !errors.is_empty() {
                    return Err(errors);
                }
                after = file.clone();
                after.format = current.format;
                after.members = current.members.clone();
                for new in &file.members {
                    if current.member(new.ip).is_none() {
                        after.members.push(Member { joined: false, ..*new });
                    }
                }
            }
            Change::Join { ip } => {
                match after.members.iter_mut().find(|m| m.ip == ip && !m.joined) {
                    Some(m) => m.joined = true,
                    None => return one(&format!("{ip} は参加待ちではありません")),
                }
                joining = Some(ip);
            }
        }
        after.revision = current.revision.next();
        after.validate()?;
        let removed: Vec<Ipv4Addr> =
            current.members.iter().map(|m| m.ip).filter(|ip| after.member(*ip).is_none()).collect();
        // 参加待ちの PC は対象にしない（参加済みにする PC は除く）
        let mut targets: Vec<Ipv4Addr> = current.joined().filter(|ip| !removed.contains(ip)).collect();
        targets.extend(joining);
        Ok(ConfigChange {
            state: ConfigChangeState::Reserving,
            before: current.clone(),
            after,
            targets,
            removed,
            joining,
        })
    }

    /// INV-0007-ALL-JOINED-UP：1 台でも予約が取れなければ拒む
    pub fn reject(&mut self, reasons: Vec<String>) -> ChangeRejected {
        self.state = ConfigChangeState::Rejected;
        ChangeRejected { reasons }
    }

    pub fn distribute(&mut self) {
        self.state = ConfigChangeState::Distributing;
    }

    /// INV-0008-CONFIRM-AFTER-ALL：全 PC の適用が成功した後にだけ呼ぶ
    pub fn confirm_all(&mut self) -> ConfigConfirmed {
        self.state = ConfigChangeState::Confirmed;
        ConfigConfirmed { revision: self.after.revision }
    }

    /// 変更前の内容を N+2 にしたものを返す
    pub fn roll_back_all(&mut self, failed: Vec<Ipv4Addr>) -> (PoolConfig, ConfigRolledBack) {
        self.state = ConfigChangeState::RolledBack;
        let mut back = self.before.clone();
        back.revision = self.after.revision.next();
        let event = ConfigRolledBack { revision: back.revision, failed };
        (back, event)
    }
}
