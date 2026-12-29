//! 手で書く設定ファイル /etc/moyai/moyai.toml の形
use crate::membership::domain::*;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

pub const CONFIG_PATH: &str = "/etc/moyai/moyai.toml";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    #[serde(default = "default_format")]
    format: u32,
    #[serde(default = "default_revision")]
    revision: u64,
    lan_range: String,
    #[serde(default = "default_disk_dir")]
    disk_dir: String,
    #[serde(default = "default_pool_dir")]
    pool_dir: String,
    #[serde(default = "default_branch_dir")]
    branch_dir: String,
    #[serde(default = "default_min_free")]
    min_free: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mergerfs_version: Option<String>,
    #[serde(default)]
    storage: Vec<String>,
    #[serde(default)]
    clients: Vec<String>,
    #[serde(default)]
    pending_storage: Vec<String>,
    #[serde(default)]
    pending_clients: Vec<String>,
}

fn default_format() -> u32 {
    FORMAT_NUMBER.0
}
fn default_revision() -> u64 {
    ConfigRevision::FIRST.0
}
fn default_disk_dir() -> String {
    "/srv/disk".into()
}
fn default_pool_dir() -> String {
    "/mnt/pool".into()
}
fn default_branch_dir() -> String {
    "/mnt/branches".into()
}
fn default_min_free() -> String {
    "20G".into()
}

/// 読み込む。LAN の範囲などの組み合わせの規則は、使う側が検査する
pub fn parse(text: &str) -> Result<PoolConfig, String> {
    let file: ConfigFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut members = Vec::new();
    for (list, role, joined) in [
        (&file.storage, Role::Storage, true),
        (&file.clients, Role::Client, true),
        (&file.pending_storage, Role::Storage, false),
        (&file.pending_clients, Role::Client, false),
    ] {
        for text in list {
            let ip: Ipv4Addr =
                text.parse().map_err(|_| format!("「{text}」は IPv4 アドレスではありません"))?;
            members.push(Member { ip, role, joined });
        }
    }
    Ok(PoolConfig {
        format: FormatNumber(file.format),
        revision: ConfigRevision(file.revision),
        lan_range: LanRange::parse(&file.lan_range).map_err(|e| e.0)?,
        disk_dir: file.disk_dir,
        pool_dir: file.pool_dir,
        branch_dir: file.branch_dir,
        min_free: MinFree::parse(&file.min_free).map_err(|e| e.0)?,
        mergerfs_version: file.mergerfs_version.filter(|v| !v.is_empty()),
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
            .collect()
    };
    let file = ConfigFile {
        format: config.format.0,
        revision: config.revision.0,
        lan_range: config.lan_range.to_string(),
        disk_dir: config.disk_dir.clone(),
        pool_dir: config.pool_dir.clone(),
        branch_dir: config.branch_dir.clone(),
        min_free: config.min_free.to_string(),
        mergerfs_version: config.mergerfs_version.clone(),
        storage: list(Role::Storage, true),
        clients: list(Role::Client, true),
        pending_storage: list(Role::Storage, false),
        pending_clients: list(Role::Client, false),
    };
    let body = toml::to_string(&file).map_err(|e| e.to_string())?;
    Ok(format!(
        "# moyai の設定。変更が確定するたびに moyai が書き直します。\n# 手で書き換えたら sudo moyai apply で全 PC に配ります。\n{body}"
    ))
}
