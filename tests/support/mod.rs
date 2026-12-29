//! テストの共通部分。OS のコマンド・時計・ネットワーク・GitHub を偽物にし、
//! ファイルは PC ごとの一時ディレクトリに置く。テストはこの環境の OS を変更しない。
#![allow(dead_code)]

use moyai::app::App;
use moyai::foundation::infrastructure::command::{CommandError, CommandOutput, CommandRunner};
use moyai::foundation::infrastructure::fs::Fs;
use moyai::foundation::infrastructure::http::{Fetched, Request, Transport, WebFetch};
use moyai::foundation::infrastructure::platform::{Clock, Host, Output, Platform};
use moyai::membership::application::ports::DaemonLink;
use moyai::membership::application::JoinReport;
use moyai::membership::domain::*;
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

pub const A: &str = "192.168.1.10";
pub const B: &str = "192.168.1.11";
pub const C: &str = "192.168.1.12";
pub const D: &str = "192.168.1.13";
pub const POOL: &str = "11111111-1111-4111-8111-111111111111";
pub const TIB: u64 = 1 << 40;

pub fn ip(s: &str) -> Ipv4Addr {
    s.parse().unwrap()
}

/// テストが時間を進める時計。sleep は、時刻が進むまで戻らない
pub struct FakeClock {
    now_ms: Mutex<u64>,
    wake: Condvar,
    pub start_ms: u64,
}

impl FakeClock {
    pub fn new() -> Arc<Self> {
        let start_ms = 1_800_000_000_000;
        Arc::new(FakeClock { now_ms: Mutex::new(start_ms), wake: Condvar::new(), start_ms })
    }
    pub fn advance(&self, d: Duration) {
        *self.now_ms.lock().unwrap() += d.as_millis() as u64;
        self.wake.notify_all();
    }
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(*self.now_ms.lock().unwrap() - self.start_ms)
    }
    /// 100 ミリ秒ずつ進めながら、ほかのスレッドが動く時間を与える
    pub fn drive(&self, d: Duration, mut done: impl FnMut() -> bool) {
        let end = self.elapsed() + d;
        while self.elapsed() < end && !done() {
            std::thread::sleep(Duration::from_millis(8));
            self.advance(Duration::from_millis(100));
        }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        Duration::from_millis(*self.now_ms.lock().unwrap())
    }
    fn sleep(&self, d: Duration) {
        let mut now = self.now_ms.lock().unwrap();
        let until = *now + d.as_millis() as u64;
        while *now < until {
            now = self.wake.wait(now).unwrap();
        }
    }
}

#[derive(Debug, Clone)]
pub struct Call {
    pub program: String,
    pub args: Vec<String>,
    pub timeout: Duration,
    pub at: Duration,
}

impl Call {
    pub fn line(&self) -> String {
        format!("{} {}", self.program, self.args.join(" "))
    }
}

#[derive(Clone)]
pub enum Behavior {
    Fail(&'static str),
    /// 終わらないコマンド。上限の時間で停止される
    Hang,
    /// 指定の時間（偽の時計）がかかって成功する
    Slow(Duration),
}

#[derive(Default)]
pub struct RunnerState {
    pub calls: Vec<Call>,
    /// (コマンドの行に含まれる文字列, 振る舞い, 残りの回数)
    pub rules: Vec<(String, Behavior, usize)>,
    pub mergerfs: Option<String>,
    pub rules_in_firewall: HashSet<String>,
    pub daemon_active: bool,
    pub daemon_enabled: bool,
    pub selinux: String,
    pub fedora: String,
    pub arch: String,
}

pub struct FakeRunner {
    pub state: Mutex<RunnerState>,
    fs: Fs,
    clock: Arc<FakeClock>,
}

impl FakeRunner {
    pub fn rule(&self, contains: &str, behavior: Behavior) {
        self.rule_times(contains, behavior, usize::MAX);
    }
    pub fn rule_times(&self, contains: &str, behavior: Behavior, times: usize) {
        self.state.lock().unwrap().rules.push((contains.into(), behavior, times));
    }
    pub fn clear_rules(&self) {
        self.state.lock().unwrap().rules.clear();
    }
    pub fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }
    pub fn lines(&self) -> Vec<String> {
        self.calls().iter().map(Call::line).collect()
    }
    pub fn clear_calls(&self) {
        self.state.lock().unwrap().calls.clear();
    }
    pub fn ran(&self, contains: &str) -> bool {
        self.lines().iter().any(|l| l.contains(contains))
    }
    pub fn position(&self, contains: &str) -> Option<usize> {
        self.lines().iter().position(|l| l.contains(contains))
    }

    fn mountinfo(&self) -> String {
        self.fs.read("/proc/self/mountinfo").unwrap().unwrap_or_default()
    }
    pub fn mount(&self, point: &str, fstype: &str) {
        let mut text = self.mountinfo();
        text.push_str(&format!("36 35 0:31 / {point} rw,relatime shared:1 - {fstype} src rw\n"));
        self.fs.write("/proc/self/mountinfo", text.as_bytes()).unwrap();
    }
    pub fn unmount(&self, point: &str) {
        let text: String = self
            .mountinfo()
            .lines()
            .filter(|l| l.split(' ').nth(4) != Some(point))
            .map(|l| format!("{l}\n"))
            .collect();
        self.fs.write("/proc/self/mountinfo", text.as_bytes()).unwrap();
    }

    /// mount ユニットの起動と停止を mountinfo に反映する
    fn unit_value(&self, unit: &str, key: &str) -> Option<String> {
        let text = self.fs.read(&format!("/etc/systemd/system/{unit}")).ok()??;
        text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(str::to_string)
    }

    fn simulate(&self, program: &str, args: &[&str]) -> CommandOutput {
        let ok = |s: &str| CommandOutput { code: 0, stdout: s.into(), stderr: String::new() };
        let code = |c: i32| CommandOutput { code: c, ..Default::default() };
        match (program, args) {
            ("rpm", ["-q", "--qf", _, "mergerfs"]) => match &self.state.lock().unwrap().mergerfs {
                Some(v) => ok(v),
                None => code(1),
            },
            ("rpm", ["-E", _]) => ok(&format!("{}\n", self.state.lock().unwrap().fedora)),
            ("uname", _) => ok(&format!("{}\n", self.state.lock().unwrap().arch)),
            ("getenforce", _) => ok(&format!("{}\n", self.state.lock().unwrap().selinux)),
            ("getsebool", _) => ok("nfs_export_all_rw --> off\n"),
            ("cp", _) => {
                let out = std::process::Command::new("cp").args(args).output().unwrap();
                CommandOutput {
                    code: out.status.code().unwrap_or(-1),
                    stdout: String::new(),
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                }
            }
            ("firewall-cmd", ["--permanent", rule]) => {
                let mut s = self.state.lock().unwrap();
                if let Some(r) = rule.strip_prefix("--query-rich-rule=") {
                    code(if s.rules_in_firewall.contains(r) { 0 } else { 1 })
                } else if let Some(r) = rule.strip_prefix("--add-rich-rule=") {
                    s.rules_in_firewall.insert(r.into());
                    ok("success\n")
                } else if let Some(r) = rule.strip_prefix("--remove-rich-rule=") {
                    s.rules_in_firewall.remove(r);
                    ok("success\n")
                } else {
                    code(1)
                }
            }
            ("systemctl", ["is-active", "-q", "moyai.service"]) => {
                code(if self.state.lock().unwrap().daemon_active { 0 } else { 3 })
            }
            ("systemctl", ["is-enabled", "-q", "moyai.service"]) => {
                code(if self.state.lock().unwrap().daemon_enabled { 0 } else { 1 })
            }
            ("systemctl", [.., op, "moyai.service"]) => {
                let mut s = self.state.lock().unwrap();
                if args.contains(&"enable") {
                    s.daemon_enabled = true;
                } else if args.contains(&"disable") {
                    s.daemon_enabled = false;
                }
                match *op {
                    "start" | "--now" => s.daemon_active = !args.contains(&"disable"),
                    "stop" => s.daemon_active = false,
                    _ => {}
                }
                ok("")
            }
            ("systemctl", [op, .., unit]) if unit.ends_with(".mount") => {
                let point = self.unit_value(unit, "Where");
                let kind = self.unit_value(unit, "Type");
                if let (Some(point), Some(kind)) = (point, kind) {
                    if *op == "start" {
                        self.unmount(&point);
                        let kind = if kind == "mergerfs" { "fuse.mergerfs" } else { "nfs4" };
                        self.mount(&point, kind);
                    } else if *op == "stop" || args.contains(&"--now") {
                        self.unmount(&point);
                    }
                }
                ok("")
            }
            ("umount", [.., point]) => {
                self.unmount(point);
                ok("")
            }
            _ => ok(""),
        }
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> Result<CommandOutput, CommandError> {
        let call = Call {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            timeout,
            at: self.clock.elapsed(),
        };
        let line = call.line();
        let behavior = {
            let mut s = self.state.lock().unwrap();
            s.calls.push(call);
            s.rules.iter_mut().find(|(c, _, n)| *n > 0 && line.contains(c.as_str())).map(|r| {
                r.2 -= 1;
                r.1.clone()
            })
        };
        match behavior {
            Some(Behavior::Fail(stderr)) => {
                Ok(CommandOutput { code: 1, stdout: String::new(), stderr: stderr.into() })
            }
            Some(Behavior::Hang) => Err(CommandError::TimedOut(program.into())),
            Some(Behavior::Slow(d)) => {
                self.clock.sleep(d);
                Ok(self.simulate(program, args))
            }
            None => Ok(self.simulate(program, args)),
        }
    }
}

/// PC をつなぐ偽のネットワーク。送信は、相手の App の受け付けを直接呼ぶ
pub type Hook = Arc<dyn Fn(Ipv4Addr, &str) + Send + Sync>;

#[derive(Default)]
pub struct Net {
    pub apps: RwLock<HashMap<Ipv4Addr, Arc<App>>>,
    /// 電源が切れている PC
    pub down: Mutex<HashSet<Ipv4Addr>>,
    /// NFS のポートだけ接続できない PC
    pub nfs_down: Mutex<HashSet<Ipv4Addr>>,
    /// (相手, パス) への送信を失敗させる
    pub blocked: Mutex<HashSet<(Ipv4Addr, String)>>,
    /// (送り元, 相手, パス, 偽の時計の経過時間)
    pub log: Mutex<Vec<(Ipv4Addr, Ipv4Addr, String, Duration)>>,
    /// (相手, パス) の応答にかかる時間
    pub delay: Mutex<HashMap<(Ipv4Addr, String), Duration>>,
    /// 送信のたびに呼ぶ
    pub hook: Mutex<Option<Hook>>,
    pub connects: Mutex<Vec<(Ipv4Addr, Duration)>>,
}

impl Net {
    pub fn sent(&self, to: &str, path: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|(_, t, p, _)| *t == ip(to) && p == path).count()
    }
    pub fn count(&self, path: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|(_, _, p, _)| p == path).count()
    }
    pub fn set_down(&self, who: &str, down: bool) {
        let mut set = self.down.lock().unwrap();
        if down {
            set.insert(ip(who));
        } else {
            set.remove(&ip(who));
        }
    }
    pub fn block(&self, to: &str, path: &str) {
        self.blocked.lock().unwrap().insert((ip(to), path.into()));
    }
    pub fn unblock(&self, to: &str, path: &str) {
        self.blocked.lock().unwrap().remove(&(ip(to), path.into()));
    }
    pub fn clear_log(&self) {
        self.log.lock().unwrap().clear();
    }
}

pub struct NodeTransport {
    net: Arc<Net>,
    own: Ipv4Addr,
    clock: Arc<FakeClock>,
}

impl Transport for NodeTransport {
    fn post(
        &self,
        from: Option<Ipv4Addr>,
        to: Ipv4Addr,
        path: &str,
        body: &[u8],
        timeout: Duration,
    ) -> io::Result<(u16, Vec<u8>)> {
        let from = from.unwrap_or(self.own);
        self.net.log.lock().unwrap().push((from, to, path.into(), self.clock.elapsed()));
        let hook = self.net.hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(to, path);
        }
        let delay = self.net.delay.lock().unwrap().get(&(to, path.to_string())).copied();
        if let Some(d) = delay {
            self.clock.sleep(d.min(timeout));
            if d > timeout {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
        }
        let down = self.net.down.lock().unwrap().contains(&to);
        if down || self.net.blocked.lock().unwrap().contains(&(to, path.to_string())) {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        let app = self.net.apps.read().unwrap().get(&to).cloned();
        let Some(app) = app else {
            return Err(io::Error::from(io::ErrorKind::ConnectionRefused));
        };
        let res = app.handle(Request {
            method: "POST".into(),
            target: path.into(),
            headers: vec![
                ("Host".into(), format!("{to}:8740")),
                ("Content-Type".into(), "application/json".into()),
            ],
            body: body.to_vec(),
            remote: from,
        });
        Ok((res.status, res.body))
    }
}

pub struct FakeHost {
    net: Arc<Net>,
    pub addresses: Mutex<Vec<Ipv4Addr>>,
    pub usage: Mutex<(u64, u64)>,
    /// (パス, 名前, 値)
    pub xattrs: Mutex<Vec<(String, String, String)>>,
    clock: Arc<FakeClock>,
    /// 接続に失敗するまでの時間
    pub probe_delay: Mutex<HashMap<Ipv4Addr, Duration>>,
}

impl FakeHost {
    pub fn xattr(&self, name: &str) -> Option<String> {
        self.xattrs.lock().unwrap().iter().rev().find(|x| x.1 == name).map(|x| x.2.clone())
    }
}

impl Host for FakeHost {
    fn ipv4_addresses(&self) -> Vec<Ipv4Addr> {
        self.addresses.lock().unwrap().clone()
    }
    fn disk_usage(&self, _path: &Path) -> Option<(u64, u64)> {
        Some(*self.usage.lock().unwrap())
    }
    fn set_xattr(&self, path: &Path, name: &str, value: &str) -> io::Result<()> {
        self.xattrs.lock().unwrap().push((path.display().to_string(), name.into(), value.into()));
        Ok(())
    }
    fn can_connect(&self, to: Ipv4Addr, _port: u16, _timeout: Duration) -> bool {
        self.net.connects.lock().unwrap().push((to, self.clock.elapsed()));
        let delay = self.probe_delay.lock().unwrap().get(&to).copied();
        if let Some(d) = delay {
            self.clock.sleep(d);
        }
        !self.net.down.lock().unwrap().contains(&to) && !self.net.nfs_down.lock().unwrap().contains(&to)
    }
}

/// (状態コード, x-ratelimit-remaining, 本文)
pub type Page = (u16, Option<String>, Vec<u8>);

#[derive(Default)]
pub struct FakeWeb {
    /// URL → 応答。無い URL は 404
    pub pages: Mutex<HashMap<String, Page>>,
    pub requested: Mutex<Vec<String>>,
}

pub const OFFICIAL_API: &str = "https://api.github.com/repos/trapexit/mergerfs/releases?per_page=100";
pub const OWN_API: &str = "https://api.github.com/repos/perorin0418/moyai/releases?per_page=100";

impl FakeWeb {
    pub fn page(&self, url: &str, status: u16, body: &str) {
        self.pages.lock().unwrap().insert(url.into(), (status, None, body.into()));
    }
    pub fn release(&self, repo: &str, api: &str, tag: &str, name: &str) {
        let body = format!(r#"[{{"tag_name":"{tag}","assets":[{{"name":"{name}"}}]}}]"#);
        self.page(api, 200, &body);
        self.page(&format!("https://github.com/{repo}/releases/download/{tag}/{name}"), 200, "rpm");
    }
    pub fn requested(&self) -> Vec<String> {
        self.requested.lock().unwrap().clone()
    }
}

impl WebFetch for FakeWeb {
    fn get(&self, url: &str, _timeout: Duration) -> io::Result<Fetched> {
        self.requested.lock().unwrap().push(url.into());
        Ok(match self.pages.lock().unwrap().get(url) {
            Some((status, rate, body)) => {
                Fetched { status: *status, rate_limit_remaining: rate.clone(), body: body.clone() }
            }
            None => Fetched { status: 404, ..Default::default() },
        })
    }
}

#[derive(Default)]
pub struct Lines {
    pub lines: Mutex<Vec<String>>,
}

impl Lines {
    pub fn text(&self) -> String {
        self.lines.lock().unwrap().join("\n")
    }
    pub fn clear(&self) {
        self.lines.lock().unwrap().clear();
    }
}

impl Output for Lines {
    fn info(&self, line: &str) {
        self.lines.lock().unwrap().push(line.into());
    }
    fn error(&self, line: &str) {
        self.lines.lock().unwrap().push(line.into());
    }
}

/// 常駐プロセスへの依頼を、同じプロセスの App で処理する
pub struct Link(pub Arc<App>);

impl DaemonLink for Link {
    fn join(&self, peer: Ipv4Addr, self_ip: Option<Ipv4Addr>) -> Option<JoinReport> {
        Some(self.0.membership.join(peer, self_ip))
    }
    fn join_in_progress(&self) -> Option<bool> {
        self.0.membership.repo.load().ok().map(|n| n.join.is_some())
    }
}

pub struct Node {
    pub ip: Ipv4Addr,
    pub app: Arc<App>,
    pub runner: Arc<FakeRunner>,
    pub host: Arc<FakeHost>,
    pub web: Arc<FakeWeb>,
    pub out: Arc<Lines>,
    pub fs: Fs,
    pub platform: Platform,
    _dir: tempfile::TempDir,
}

pub struct World {
    pub net: Arc<Net>,
    pub clock: Arc<FakeClock>,
}

impl World {
    pub fn new() -> World {
        World { net: Arc::new(Net::default()), clock: FakeClock::new() }
    }

    pub fn node(&self, address: &str) -> Node {
        self.node_with_format(address, 1)
    }

    pub fn node_with_format(&self, address: &str, format: u32) -> Node {
        let own = ip(address);
        let dir = tempfile::tempdir().unwrap();
        let fs = Fs::new(dir.path());
        let runner = Arc::new(FakeRunner {
            state: Mutex::new(RunnerState {
                mergerfs: Some("2.41.1".into()),
                selinux: "Enforcing".into(),
                fedora: "45".into(),
                arch: "x86_64".into(),
                ..Default::default()
            }),
            fs: fs.clone(),
            clock: self.clock.clone(),
        });
        let host = Arc::new(FakeHost {
            net: self.net.clone(),
            addresses: Mutex::new(vec![own]),
            usage: Mutex::new((TIB, TIB / 2)),
            xattrs: Default::default(),
            clock: self.clock.clone(),
            probe_delay: Default::default(),
        });
        let web = Arc::new(FakeWeb::default());
        let out = Arc::new(Lines::default());
        let platform = Platform {
            fs: fs.clone(),
            runner: runner.clone(),
            clock: self.clock.clone(),
            host: host.clone(),
            transport: Arc::new(NodeTransport { net: self.net.clone(), own, clock: self.clock.clone() }),
            web: web.clone(),
        };
        let app = Arc::new(App::with_format(platform.clone(), out.clone(), FormatNumber(format)));
        self.net.apps.write().unwrap().insert(own, app.clone());
        Node { ip: own, app, runner, host, web, out, fs, platform, _dir: dir }
    }

    /// 同じ確定した設定を持つ、参加済みの PC をまとめて作る
    pub fn cluster(&self, addresses: &[&str], config: &PoolConfig) -> Vec<Node> {
        addresses
            .iter()
            .map(|a| {
                let node = self.node(a);
                node.set_member(config);
                node
            })
            .collect()
    }
}

/// (IP, ストレージを提供するか, 参加済みか)
pub fn config(revision: u64, members: &[(&str, bool, bool)]) -> PoolConfig {
    PoolConfig {
        format: FORMAT_NUMBER,
        revision: ConfigRevision(revision),
        lan_range: LanRange::parse("192.168.1.0/24").unwrap(),
        disk_dir: "/srv/pool".into(),
        pool_dir: "/mnt/pool".into(),
        branch_dir: "/mnt/branches".into(),
        min_free: MinFree::parse("10G").unwrap(),
        mergerfs_version: None,
        members: members
            .iter()
            .map(|(a, storage, joined)| Member {
                ip: ip(a),
                role: if *storage { Role::Storage } else { Role::Client },
                joined: *joined,
            })
            .collect(),
    }
}

pub fn three(revision: u64) -> PoolConfig {
    config(revision, &[(A, true, true), (B, true, true), (C, true, true)])
}

pub fn two(revision: u64) -> PoolConfig {
    config(revision, &[(A, true, true), (B, true, true)])
}

pub const INSTALL_TOML: &str = r#"
lan_range = "192.168.1.0/24"
disk_dir = "/srv/pool"
min_free = "10G"
storage = ["192.168.1.10", "192.168.1.11"]
"#;

impl Node {
    pub fn update(&self, mut f: impl FnMut(&mut NodeConfig)) {
        self.app.membership.repo.update(&mut |n| f(n)).unwrap();
    }
    pub fn state(&self) -> NodeConfig {
        self.app.membership.repo.load().unwrap()
    }
    pub fn revision(&self) -> u64 {
        self.state().confirmed.map(|c| c.revision.0).unwrap_or(0)
    }
    pub fn confirmed(&self) -> PoolConfig {
        self.state().confirmed.unwrap()
    }

    /// 参加済みの PC にする（state.toml を置く。適用はしない）
    pub fn set_member(&self, config: &PoolConfig) {
        let own = self.ip;
        self.update(|n| {
            n.pool_id = Some(PoolId(POOL.into()));
            n.self_ip = Some(own);
            n.confirmed = Some(config.clone());
        });
        let mut runner = self.runner.state.lock().unwrap();
        runner.daemon_active = true;
        runner.daemon_enabled = true;
    }

    pub fn set_left(&self, config: &PoolConfig) {
        self.set_member(config);
        self.update(|n| n.left = true);
        self.runner.state.lock().unwrap().daemon_active = false;
    }

    pub fn apply(&self, config: &PoolConfig) -> Result<Vec<String>, String> {
        use moyai::membership::application::ports::ApplyPort;
        self.app.provisioner.apply(config, self.ip)
    }

    pub fn write(&self, path: &str, content: &str) {
        self.fs.write(path, content.as_bytes()).unwrap();
    }
    pub fn read(&self, path: &str) -> Option<String> {
        self.fs.read(path).unwrap()
    }
    pub fn unit(&self, name: &str) -> Option<String> {
        self.read(&format!("/etc/systemd/system/{name}"))
    }
    pub fn moyai_toml(&self, content: &str) {
        self.write("/etc/moyai/moyai.toml", content);
    }

    pub fn command(&self, args: &[&str]) -> i32 {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let code = self.app.command(&args, &Link(self.app.clone()));
        println!("実際: 終了コード={code}、出力={:?}", self.out.text());
        code
    }

    pub fn join(&self, peer: &str) -> i32 {
        self.command(&["join", peer])
    }

    pub fn request(&self, method: &str, target: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
        let res = self.app.handle(Request {
            method: method.into(),
            target: target.into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: body.into(),
            remote: ip("192.168.1.99"),
        });
        (res.status, String::from_utf8(res.body).unwrap())
    }

    pub fn get(&self, target: &str) -> String {
        let host = format!("{}:8740", self.ip);
        self.request("GET", target, &[("Host", &host)], "").1
    }

    /// 画面のフォームの送信。revision は指定が無ければ今の番号
    pub fn post(&self, path: &str, fields: &[(&str, &str)]) -> String {
        let host = format!("{}:8740", self.ip);
        let origin = format!("http://{host}");
        let mut body: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
        if !fields.iter().any(|f| f.0 == "revision") {
            body.push(format!("revision={}", self.revision()));
        }
        self.request("POST", path, &[("Host", &host), ("Origin", &origin)], &body.join("&")).1
    }

    /// 空きの下限を 20G にするフォームを送る
    pub fn set_min_free_20g(&self) -> String {
        self.post("/settings", &[("lan_range", "192.168.1.0%2F24"), ("min_free", "20G")])
    }
}

/// 画面の中の、ある PC の行
pub fn row(html: &str, address: &str) -> String {
    let start = html.find(&format!("<tr data-ip=\"{address}\">")).unwrap_or_else(|| panic!("{address} の行がありません"));
    let end = start + html[start..].find("</tr>").unwrap();
    html[start..end].to_string()
}

/// 画面の上の帯（結果や誤り）の文章
pub fn banner(html: &str) -> String {
    let Some(start) = html.find("<div class=\"banner") else { return String::new() };
    let end = start + html[start..].find("</div>").unwrap();
    html[start..end].replace("</h2>", "｜").replace("</p>", "｜")
}
