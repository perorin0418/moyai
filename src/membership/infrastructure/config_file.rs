//! 手で書く設定ファイル /etc/moyai/moyai.toml の形
use crate::membership::domain::*;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

pub const CONFIG_PATH: &str = "/etc/moyai/moyai.toml";

/// 省いた項目は None。何で埋めるかは読む側が決める
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    format: Option<u32>,
    revision: Option<u64>,
    lan_range: Option<String>,
    disk_dir: Option<String>,
    pool_dir: Option<String>,
    branch_dir: Option<String>,
    min_free: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mergerfs_version: Option<String>,
    storage: Option<Vec<String>>,
    clients: Option<Vec<String>>,
    pending_storage: Option<Vec<String>>,
    pending_clients: Option<Vec<String>>,
}

/// 読み込む。LAN の範囲などの組み合わせの規則は、使う側が検査する。
/// 省いた項目は base の値にする。base が None（install）なら既定値にする
pub fn parse(text: &str, base: Option<&PoolConfig>) -> Result<PoolConfig, String> {
    let file: ConfigFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let lists = [
        (file.storage, Role::Storage, true),
        (file.clients, Role::Client, true),
        (file.pending_storage, Role::Storage, false),
        (file.pending_clients, Role::Client, false),
    ];
    let mut members = Vec::new();
    for (list, role, joined) in &lists {
        for text in list.iter().flatten() {
            let ip: Ipv4Addr =
                text.parse().map_err(|_| format!("「{text}」は IPv4 アドレスではありません"))?;
            members.push(Member { ip, role: *role, joined: *joined });
        }
    }
    // 省いた一覧は今のまま。ほかの一覧に書かれた IP は移したとみなす
    let written = members.len();
    for (list, role, joined) in &lists {
        if list.is_some() {
            continue;
        }
        for m in base.iter().flat_map(|b| &b.members).filter(|m| m.role == *role && m.joined == *joined) {
            if !members[..written].iter().any(|w| w.ip == m.ip) {
                members.push(*m);
            }
        }
    }
    let text_or = |value: Option<String>, current: Option<&String>, default: &str| {
        value.or_else(|| current.cloned()).unwrap_or_else(|| default.to_string())
    };
    let lan_range = match (file.lan_range, base) {
        (Some(text), _) => LanRange::parse(&text).map_err(|e| e.0)?,
        (None, Some(b)) => b.lan_range,
        (None, None) => return Err("lan_range がありません".into()),
    };
    let min_free = match (file.min_free, base) {
        (Some(text), _) => MinFree::parse(&text).map_err(|e| e.0)?,
        (None, Some(b)) => b.min_free.clone(),
        (None, None) => MinFree::parse("20G").map_err(|e| e.0)?,
    };
    Ok(PoolConfig {
        format: file.format.map(FormatNumber).or(base.map(|b| b.format)).unwrap_or(FORMAT_NUMBER),
        revision: file.revision.map(ConfigRevision).or(base.map(|b| b.revision)).unwrap_or(ConfigRevision::FIRST),
        lan_range,
        disk_dir: text_or(file.disk_dir, base.map(|b| &b.disk_dir), "/srv/disk"),
        pool_dir: text_or(file.pool_dir, base.map(|b| &b.pool_dir), "/mnt/pool"),
        branch_dir: text_or(file.branch_dir, base.map(|b| &b.branch_dir), "/mnt/branches"),
        min_free,
        // 指定をやめるときは空の文字列を書く
        mergerfs_version: file
            .mergerfs_version
            .or_else(|| base.and_then(|b| b.mergerfs_version.clone()))
            .filter(|v| !v.is_empty()),
        members,
    })
}

pub fn render(config: &PoolConfig) -> Result<String, String> {
    let list = |role: Role, joined: bool| {
        config
            .members
            .iter()
            .filter(|m| m.role == role && m.joined == joined)
            .map(|m| m.ip.to_string())
            .collect::<Vec<_>>()
    };
    let file = ConfigFile {
        format: Some(config.format.0),
        revision: Some(config.revision.0),
        lan_range: Some(config.lan_range.to_string()),
        disk_dir: Some(config.disk_dir.clone()),
        pool_dir: Some(config.pool_dir.clone()),
        branch_dir: Some(config.branch_dir.clone()),
        min_free: Some(config.min_free.to_string()),
        mergerfs_version: config.mergerfs_version.clone(),
        storage: Some(list(Role::Storage, true)),
        clients: Some(list(Role::Client, true)),
        pending_storage: Some(list(Role::Storage, false)),
        pending_clients: Some(list(Role::Client, false)),
    };
    let body = toml::to_string(&file).map_err(|e| e.to_string())?;
    Ok(format!(
        "# moyai の設定。変更が確定するたびに moyai が書き直します。\n# 手で書き換えたら sudo moyai apply で全 PC に配ります。\n{body}"
    ))
}
