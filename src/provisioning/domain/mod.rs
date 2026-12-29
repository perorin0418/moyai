//! provisioning のドメイン層：この PC に置くものの形
mod mergerfs;
mod node_provision;
mod placed;

pub use mergerfs::{MergerfsVersion, Release};
pub use node_provision::{BranchSetChanged, NodeProvision, NodeProvisionState};
pub use placed::{BranchMount, BranchSet, ExportRule, FirewallRule, MountUnitName, PoolUnit, DATA_SUBDIR, MARKER, NFS_PORT, WEB_PORT};

/// membership から受け取る値（REL-0001-CONFIG-APPLY）
pub type PoolConfig = crate::membership::domain::PoolConfig;
pub type Role = crate::membership::domain::Role;
