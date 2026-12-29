//! 監視する他の PC のディスク（集約 WatchSet・BranchWatch）
use super::{BranchSet, ConnectionState};
use crate::provisioning::domain::BranchSet as Placed;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchWatch {
    pub ip: Ipv4Addr,
    pub mount_point: String,
    pub unit: String,
    pub state: ConnectionState,
}

impl BranchWatch {
    /// 切り離し。マウントの解除だけで、データは削除しない（INV-0203）
    pub fn detach(&mut self) {
        if self.state != ConnectionState::Removed {
            self.state = ConnectionState::Detached;
        }
    }

    /// INV-0202：接続できることを確かめた後にだけ呼ぶ
    pub fn remount(&mut self) {
        if self.state != ConnectionState::Removed {
            self.state = ConnectionState::Connected;
        }
    }

    pub fn stop_watch(&mut self) {
        self.state = ConnectionState::Removed;
    }
}

#[derive(Debug, Clone, Default)]
pub struct WatchSet {
    pub watches: Vec<BranchWatch>,
}

impl WatchSet {
    /// INV-0201-WATCH-EQUALS-BRANCHSET
    pub fn replace_targets(&mut self, branches: &BranchSet) {
        let branches: &Placed = branches;
        let mut old = std::mem::take(&mut self.watches);
        for branch in &branches.remotes {
            let kept = old.iter().position(|w| w.ip == branch.ip && w.mount_point == branch.mount_point);
            self.watches.push(match kept {
                Some(i) => old.remove(i),
                None => BranchWatch {
                    ip: branch.ip,
                    mount_point: branch.mount_point.clone(),
                    unit: branch.unit.0.clone(),
                    state: ConnectionState::Unmounted,
                },
            });
        }
        old.iter_mut().for_each(BranchWatch::stop_watch);
    }

    pub fn get_mut(&mut self, ip: Ipv4Addr) -> Option<&mut BranchWatch> {
        self.watches.iter_mut().find(|w| w.ip == ip)
    }

    pub fn state_of(&self, ip: Ipv4Addr) -> Option<ConnectionState> {
        self.watches.iter().find(|w| w.ip == ip).map(|w| w.state)
    }
}
