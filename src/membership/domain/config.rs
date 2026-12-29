//! 設定（PoolConfig）と参加する PC（Member）
use super::values::*;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// 参加する PC。`role` は Storage か Client、`joined` が false なら参加待ち
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub ip: Ipv4Addr,
    pub role: Role,
    pub joined: bool,
}

/// 参加する PC とパスなどをまとめた設定。参加済みの全 PC で同じ内容を持つ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolConfig {
    pub format: FormatNumber,
    pub revision: ConfigRevision,
    pub lan_range: LanRange,
    /// 共有に提供するディレクトリ
    pub disk_dir: String,
    /// 共有ストレージのマウント先
    pub pool_dir: String,
    /// 他の PC のディスクのマウント先の親
    pub branch_dir: String,
    pub min_free: MinFree,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub mergerfs_version: Option<String>,
    pub members: Vec<Member>,
}

impl PoolConfig {
    pub fn member(&self, ip: Ipv4Addr) -> Option<&Member> {
        self.members.iter().find(|m| m.ip == ip)
    }

    pub fn is_joined(&self, ip: Ipv4Addr) -> bool {
        self.member(ip).is_some_and(|m| m.joined)
    }

    pub fn is_pending(&self, ip: Ipv4Addr) -> bool {
        self.member(ip).is_some_and(|m| !m.joined)
    }

    /// 参加済みの PC の IP
    pub fn joined(&self) -> impl Iterator<Item = Ipv4Addr> + '_ {
        self.members.iter().filter(|m| m.joined).map(|m| m.ip)
    }

    /// 自分以外の、参加済みのストレージを提供する PC の IP
    pub fn storage_peers(&self, self_ip: Ipv4Addr) -> Vec<Ipv4Addr> {
        self.members
            .iter()
            .filter(|m| m.joined && m.role == Role::Storage && m.ip != self_ip)
            .map(|m| m.ip)
            .collect()
    }

    /// INV-0012-ROLE-FROM-CONFIG
    pub fn role_of(&self, ip: Ipv4Addr) -> Role {
        match self.member(ip) {
            Some(m) if m.joined => m.role,
            _ => Role::NotMember,
        }
    }

    /// 番号を除いた内容が同じか
    pub fn same_content(&self, other: &PoolConfig) -> bool {
        let mut a = self.clone();
        let mut b = other.clone();
        a.revision = ConfigRevision::FIRST;
        b.revision = ConfigRevision::FIRST;
        a.members.sort_by_key(|m| m.ip);
        b.members.sort_by_key(|m| m.ip);
        a == b
    }

    /// 規約に合わない所を、すべて返す
    pub fn validate(&self) -> Result<(), Vec<DomainError>> {
        let mut errors = Vec::new();
        for (i, m) in self.members.iter().enumerate() {
            if self.members[..i].iter().any(|o| o.ip == m.ip) {
                errors.push(DomainError(format!("{} が 2 回書かれています", m.ip)));
            }
            // INV-0011-MEMBERS-IN-LAN
            if !self.lan_range.contains(m.ip) {
                errors.push(DomainError(format!(
                    "{} は LAN の範囲 {} に入っていません",
                    m.ip, self.lan_range
                )));
            }
        }
        if let Some(v) = &self.mergerfs_version {
            // INV-0015-MERGERFS-VERSION-CHECKED
            match parse_version(v) {
                Some(n) if n >= MERGERFS_MINIMUM => {}
                Some(_) => errors.push(DomainError("mergerfs のバージョンは 2.41.0 以上を指定してください".into())),
                None => errors.push(DomainError(format!(
                    "mergerfs のバージョン「{v}」は 2.41.1 のように x.y.z の形で指定してください（2.41.0 以上）"
                ))),
            }
        }
        for (name, path) in [
            ("共有に提供するディレクトリ", &self.disk_dir),
            ("共有ストレージのマウント先", &self.pool_dir),
            ("他の PC のディスクのマウント先", &self.branch_dir),
        ] {
            // ':' は mergerfs の区切り、改行と引用符はユニットと公開の設定を壊す
            let bad = !path.starts_with('/')
                || path.trim_end_matches('/').is_empty()
                || path.ends_with('/')
                || path.chars().any(|c| c.is_control() || matches!(c, ':' | '"' | '\\' | '%'))
                || path.split('/').any(|p| p == "..");
            if bad {
                errors.push(DomainError(format!(
                    "{name}「{path}」は、/ で始まり / で終わらないパスを指定してください（: \" \\ % は使えません）"
                )));
            }
        }
        // INV-0019-NEEDS-STORAGE
        if !self.members.iter().any(|m| m.joined && m.role == Role::Storage) {
            errors.push(DomainError("ディスクを提供する PC が 1 台は必要です".into()));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = v.split('.').collect();
    let [a, b, c] = parts.as_slice() else { return None };
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse().ok()).flatten();
    Some((number(a)?, number(b)?, number(c)?))
}
