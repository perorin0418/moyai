//! OS との境界をまとめたもの。テストは、ここに入れる実装を偽物に差し替える。
use super::command::{CommandRunner, ProcessRunner};
use super::fs::Fs;
use super::http::{HttpTransport, Transport, UreqFetch, WebFetch};
use chrono::{DateTime, Local, TimeZone};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

pub trait Clock: Send + Sync {
    /// UNIX 時刻からの経過時間
    fn now(&self) -> Duration;
    fn sleep(&self, d: Duration);
    /// 周期を数える時計。時刻合わせで戻ったり飛んだりしない
    fn monotonic(&self) -> Duration {
        self.now()
    }
    /// この PC の時刻（タイムゾーン付き）
    fn local(&self) -> DateTime<Local> {
        let now = self.now();
        Local
            .timestamp_opt(now.as_secs() as i64, now.subsec_nanos())
            .single()
            .unwrap_or_else(Local::now)
    }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d)
    }
    fn monotonic(&self) -> Duration {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed()
    }
}

/// カーネルの機能（ネットワークのインターフェース・容量・拡張属性・TCP の接続）
pub trait Host: Send + Sync {
    fn ipv4_addresses(&self) -> Vec<Ipv4Addr>;
    /// (容量, 空き) をバイト数で返す
    fn disk_usage(&self, path: &std::path::Path) -> Option<(u64, u64)>;
    fn set_xattr(&self, path: &std::path::Path, name: &str, value: &str) -> std::io::Result<()>;
    fn can_connect(&self, ip: Ipv4Addr, port: u16, timeout: Duration) -> bool;
}

pub struct LinuxHost;

impl Host for LinuxHost {
    fn ipv4_addresses(&self) -> Vec<Ipv4Addr> {
        let Ok(list) = nix::ifaddrs::getifaddrs() else {
            return Vec::new();
        };
        list.filter_map(|i| i.address?.as_sockaddr_in().map(|a| a.ip()))
            .filter(|ip| !ip.is_loopback())
            .collect()
    }

    fn disk_usage(&self, path: &std::path::Path) -> Option<(u64, u64)> {
        let s = nix::sys::statvfs::statvfs(path).ok()?;
        let unit = s.fragment_size() as u64;
        Some((s.blocks() as u64 * unit, s.blocks_available() as u64 * unit))
    }

    fn set_xattr(&self, path: &std::path::Path, name: &str, value: &str) -> std::io::Result<()> {
        xattr::set(path, name, value.as_bytes())
    }

    fn can_connect(&self, ip: Ipv4Addr, port: u16, timeout: Duration) -> bool {
        TcpStream::connect_timeout(&SocketAddr::from((ip, port)), timeout).is_ok()
    }
}

#[derive(Clone)]
pub struct Platform {
    pub fs: Fs,
    pub runner: Arc<dyn CommandRunner>,
    pub clock: Arc<dyn Clock>,
    pub host: Arc<dyn Host>,
    /// PC の間の通信
    pub transport: Arc<dyn Transport>,
    /// インターネット（GitHub）からの取得
    pub web: Arc<dyn WebFetch>,
}

impl Platform {
    pub fn real() -> Self {
        Platform {
            fs: Fs::new("/"),
            runner: Arc::new(ProcessRunner),
            clock: Arc::new(SystemClock),
            host: Arc::new(LinuxHost),
            transport: Arc::new(HttpTransport::default()),
            web: Arc::new(UreqFetch),
        }
    }
}

use std::io::Write as _;

static TERMINATION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_termination(_: nix::libc::c_int) {
    TERMINATION.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Ctrl-C・kill・端末の切断で終了せず、termination_requested で分かるようにする
pub fn catch_termination() {
    use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};
    let action = SigAction::new(SigHandler::Handler(on_termination), SaFlags::SA_RESTART, SigSet::empty());
    for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
        // SAFETY: ハンドラは atomic の書き込みだけを行う
        let _ = unsafe { sigaction(signal, &action) };
    }
}

pub fn termination_requested() -> bool {
    TERMINATION.load(std::sync::atomic::Ordering::SeqCst)
}

/// 利用者に見せる出力先（標準出力と標準エラー）
pub trait Output: Send + Sync {
    fn info(&self, line: &str);
    fn error(&self, line: &str);
}

pub struct Console;

impl Output for Console {
    fn info(&self, line: &str) {
        let _ = writeln!(std::io::stdout(), "{line}");
    }
    fn error(&self, line: &str) {
        let _ = writeln!(std::io::stderr(), "{line}");
    }
}

/// /proc/self/mountinfo の (マウント先, ファイルシステムの種類)。マウント先には触らない
pub fn mounts(fs: &Fs) -> Vec<(String, String)> {
    let text = fs.read("/proc/self/mountinfo").ok().flatten().unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (head, tail) = line.split_once(" - ")?;
            let point = head.split(' ').nth(4)?;
            let point = point.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
            Some((point, tail.split(' ').next()?.to_string()))
        })
        .collect()
}
