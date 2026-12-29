//! monitoring のドメイン層：監視の対象と PC の状態
mod status;
mod watch;

pub use status::{Capacity, ConnectionState, NodeStatus};
pub use watch::{BranchWatch, WatchSet};

/// membership から受け取る値（REL-0005-MEMBER-LIST）
pub type PoolConfig = crate::membership::domain::PoolConfig;
pub type PoolId = crate::membership::domain::PoolId;
/// provisioning が置いたディスクの組（REL-0002-BRANCH-SET）
pub type BranchSet = crate::provisioning::domain::BranchSet;
