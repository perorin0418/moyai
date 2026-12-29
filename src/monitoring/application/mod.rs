//! monitoring の application 層：監視と状態の収集
mod status;
mod watch;

pub use status::{DiskCapacity, StatusCollector, StatusSource};
pub use watch::Monitor;
