//! console の application 層：画面と moyai status に出す内容を、membership と monitoring から集める
mod size;
pub mod status_text;

pub use size::format_size;

use crate::membership::application::{Membership, NodeView};
use crate::monitoring::application::StatusCollector;
use std::sync::Arc;
use std::time::Duration;

/// membership と monitoring から受け取る値
pub type PoolConfig = crate::membership::domain::PoolConfig;
pub type ConfigSyncState = crate::membership::domain::ConfigSyncState;
pub type NodeStatus = crate::monitoring::domain::NodeStatus;

/// ある時点の状態（POL-0305-READ-THROUGH-MEMBERSHIP：console は値を決めない）
pub struct Snapshot {
    pub view: NodeView,
    pub sync: ConfigSyncState,
    pub nodes: Vec<NodeStatus>,
    pub requested_at: Duration,
}

impl Snapshot {
    /// 容量が分かるディスクだけの合計 (容量, 空き)。1 つも分からなければ None
    pub fn totals(&self) -> Option<(u64, u64)> {
        self.nodes
            .iter()
            .filter_map(|n| match n.capacity {
                crate::monitoring::domain::Capacity::Bytes { total, free } => Some((total, free)),
                _ => None,
            })
            .reduce(|(t, f), (total, free)| (t.saturating_add(total), f.saturating_add(free)))
    }

    pub fn pool_mounted(&self) -> Option<bool> {
        self.nodes.iter().find_map(|n| n.pool_mounted)
    }
}

pub struct StatusBoard {
    pub membership: Arc<Membership>,
    pub collector: StatusCollector,
}

impl StatusBoard {
    pub fn snapshot(&self) -> Snapshot {
        let requested_at = self.membership.clock.now();
        let view = self.membership.view();
        let (sync, nodes) = std::thread::scope(|s| {
            let sync = s.spawn(|| self.membership.sync_state());
            let nodes = match (&view.config, &view.pool_id, view.self_ip) {
                (Some(config), Some(pool_id), Some(ip)) if view.participating => {
                    self.collector.collect(config, pool_id, ip)
                }
                _ => Vec::new(),
            };
            (sync.join().unwrap_or_else(|p| std::panic::resume_unwind(p)), nodes)
        });
        Snapshot { view, sync, nodes, requested_at }
    }
}
