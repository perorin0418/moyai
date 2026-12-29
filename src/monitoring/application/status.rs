//! 各 PC の状態を集める（POL-0202-STATUS-FRESH）
use crate::foundation::infrastructure::platform::{mounts, Platform};
use crate::membership::application::ports::DiskReport;
use crate::monitoring::domain::*;
use std::net::Ipv4Addr;
use std::time::Duration;

const NFS_PORT: u16 = 2049;
const NFS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 状態の問い合わせへの答え
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusAnswer {
    /// 問い合わせを拒んだ
    Refused,
    /// 受けた。(容量, 空き) は、分かるときだけ
    Accepted(Option<(u64, u64)>),
}

/// ほかの PC の moyai への状態の問い合わせ。応答が無ければ None
pub trait StatusSource: Send + Sync {
    fn status(&self, from: Ipv4Addr, to: Ipv4Addr, pool_id: &PoolId) -> Option<StatusAnswer>;
}

pub struct StatusCollector {
    pub platform: Platform,
    pub source: Box<dyn StatusSource>,
}

impl StatusCollector {
    /// INV-0204：確定した設定の参加する PC すべてを集める
    pub fn collect(&self, config: &PoolConfig, pool_id: &PoolId, self_ip: Ipv4Addr) -> Vec<NodeStatus> {
        let acquired_at = self.platform.clock.now();
        let storage = config.storage_peers(Ipv4Addr::UNSPECIFIED);
        let mounted = mounts(&self.platform.fs);
        let storage = &storage;
        let mounted = &mounted;
        std::thread::scope(|s| {
            let handles: Vec<_> = config
                .members
                .iter()
                .map(|m| {
                    let (ip, joined) = (m.ip, m.joined);
                    s.spawn(move || {
                        let provides = joined && storage.contains(&ip);
                        // 参加待ちのストレージを提供する PC の容量は、まだ分からない
                        let offers = m.role == crate::membership::domain::Role::Storage;
                        let mut status = NodeStatus {
                            ip,
                            is_self: ip == self_ip,
                            connection: ConnectionState::Silent,
                            capacity: if offers { Capacity::Unknown } else { Capacity::NotProvided },
                            acquired_at,
                            pool_mounted: None,
                        };
                        if ip == self_ip {
                            status.connection = ConnectionState::Connected;
                            if let Some((total, free)) = self.capacity(config, self_ip) {
                                status.capacity = Capacity::Bytes { total, free };
                            }
                            status.pool_mounted = Some(
                                mounted.iter().any(|(p, t)| *p == config.pool_dir && t == "fuse.mergerfs"),
                            );
                            return status;
                        }
                        // 参加待ちの PC には問い合わせない
                        if !joined {
                            status.connection = ConnectionState::Pending;
                            return status;
                        }
                        let reply = self.source.status(self_ip, ip, pool_id);
                        if let Some(StatusAnswer::Accepted(Some((total, free)))) = reply {
                            if provides {
                                status.capacity = Capacity::Bytes { total, free };
                            }
                        }
                        status.connection = match reply {
                            None => ConnectionState::Silent,
                            // 拒む応答は「応答あり」
                            Some(StatusAnswer::Refused) => ConnectionState::Responding,
                            Some(_) if !provides => ConnectionState::Responding,
                            Some(_) if !self.platform.host.can_connect(ip, NFS_PORT, NFS_PROBE_TIMEOUT) => {
                                ConnectionState::Detached
                            }
                            Some(_) => {
                                let point = format!("{}/{ip}", config.branch_dir);
                                if mounted.iter().any(|(p, _)| *p == point) {
                                    ConnectionState::Connected
                                } else {
                                    ConnectionState::Unmounted
                                }
                            }
                        };
                        status
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
        })
    }

    fn capacity(&self, config: &PoolConfig, self_ip: Ipv4Addr) -> Option<(u64, u64)> {
        DiskCapacity { platform: self.platform.clone() }.capacity(config, self_ip)
    }
}

/// この PC の共有に提供するディスクの容量（ほかの PC からの問い合わせにも使う）
pub struct DiskCapacity {
    pub platform: Platform,
}

impl DiskReport for DiskCapacity {
    fn capacity(&self, config: &PoolConfig, self_ip: Ipv4Addr) -> Option<(u64, u64)> {
        if !config.storage_peers(Ipv4Addr::UNSPECIFIED).contains(&self_ip) {
            return None;
        }
        self.platform.host.disk_usage(&self.platform.fs.real(&config.disk_dir))
    }
}
