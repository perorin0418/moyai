//! membership のドメイン層：共有ストレージの構成の規則。外の機能に依存しない。
mod config;
mod config_change;
mod node_config;
mod sync_state;
mod values;

pub use config::{Member, PoolConfig};
pub use config_change::{Change, ConfigChange, ConfigChangeState};
pub use node_config::{JoinContext, NodeConfig, NodeConfigState, Reservation, RESERVATION_TTL};
pub use sync_state::{ChangeKind, ChangeRejected, ChangeResult, ConfigConfirmed, ConfigRolledBack, ConfigSyncState, MemberLeft, MemberState};
pub use values::{ConfigRevision, DomainError, FormatNumber, LanRange, MinFree, PoolId, Role, FORMAT_NUMBER, MERGERFS_MINIMUM};
