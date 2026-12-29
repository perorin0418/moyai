//! 応答しない PC のディスクを切り離し、戻ったら再マウントする（POL-0201-WATCH-INTERVAL）
use crate::foundation::infrastructure::command::COMMAND_TIMEOUT;
use crate::foundation::infrastructure::platform::{mounts, Platform};
use crate::monitoring::domain::{ConnectionState, WatchSet};
use crate::provisioning::application::Provisioner;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

const INTERVAL: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const DETACH_TIMEOUT: Duration = Duration::from_secs(1);
const NFS_PORT: u16 = 2049;

pub struct Monitor {
    platform: Platform,
    provisioner: Arc<Provisioner>,
    watches: Arc<Mutex<WatchSet>>,
    remounts: Mutex<HashMap<Ipv4Addr, JoinHandle<()>>>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Monitor {
    pub fn new(platform: Platform, provisioner: Arc<Provisioner>) -> Self {
        Monitor { platform, provisioner, watches: Default::default(), remounts: Default::default() }
    }

    pub fn watches(&self) -> WatchSet {
        locked(&self.watches).clone()
    }

    /// 5 秒ごとに、前回を始めた時刻から数えて繰り返す
    pub fn run(&self, stop: &AtomicBool) {
        while !stop.load(Ordering::SeqCst) {
            let started = self.platform.clock.monotonic();
            self.cycle();
            let wait = (started + INTERVAL).saturating_sub(self.platform.clock.monotonic());
            self.platform.clock.sleep(wait);
        }
    }

    /// 監視の周期を 1 回進める
    pub fn cycle(&self) {
        // POL-0203-FOLLOW-BRANCHSET
        let branches = self.provisioner.branch_set();
        let targets = {
            let mut watches = locked(&self.watches);
            watches.replace_targets(&branches);
            watches.watches.clone()
        };
        // 1 台の判定の待ちが、ほかの切り離しを遅らせないように並べて実行する
        std::thread::scope(|s| {
            for target in &targets {
                s.spawn(move || {
                    let reachable = self.platform.host.can_connect(target.ip, NFS_PORT, PROBE_TIMEOUT);
                    let mounted = mounts(&self.platform.fs).iter().any(|(p, _)| *p == target.mount_point);
                    if !reachable {
                        if mounted {
                            let runner = &self.platform.runner;
                            let _ = runner.run("umount", &["-f", "-l", &target.mount_point], DETACH_TIMEOUT);
                            // 遅くても周期がずれないように、別に実行する
                            self.reset_failed(target.ip, target.unit.clone());
                        }
                        self.set(target.ip, ConnectionState::Detached);
                    } else if mounted {
                        self.set(target.ip, ConnectionState::Connected);
                    } else {
                        self.remount(target.ip, target.unit.clone());
                    }
                });
            }
        });
    }

    fn set(&self, ip: Ipv4Addr, state: ConnectionState) {
        if let Some(w) = locked(&self.watches).get_mut(ip) {
            match state {
                ConnectionState::Detached => w.detach(),
                ConnectionState::Connected => w.remount(),
                _ => {}
            }
        }
    }

    fn reset_failed(&self, ip: Ipv4Addr, unit: String) {
        let runner = self.platform.runner.clone();
        let handle = std::thread::spawn(move || {
            let _ = runner.run("systemctl", &["reset-failed", &unit], COMMAND_TIMEOUT);
        });
        // 終わるまで、この PC の再マウントは始めない
        locked(&self.remounts).insert(ip, handle);
    }

    /// 再マウントは判定の周期と別に行う
    fn remount(&self, ip: Ipv4Addr, unit: String) {
        let mut remounts = locked(&self.remounts);
        if remounts.get(&ip).is_some_and(|h| !h.is_finished()) {
            return;
        }
        let runner = self.platform.runner.clone();
        let watches = self.watches.clone();
        let handle = std::thread::spawn(move || {
            if runner.run("systemctl", &["start", &unit], COMMAND_TIMEOUT).is_ok_and(|o| o.success()) {
                if let Some(w) = locked(&watches).get_mut(ip) {
                    w.remount();
                }
            }
        });
        remounts.insert(ip, handle);
    }

    /// 進行中の再マウントが終わるのを待つ
    pub fn wait_remounts(&self) {
        let handles: Vec<_> = locked(&self.remounts).drain().collect();
        for (_, h) in handles {
            let _ = h.join();
        }
    }
}
