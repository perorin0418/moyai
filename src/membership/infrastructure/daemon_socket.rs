//! 端末のコマンドと常駐プロセスの間の Unix ソケット（root だけが接続できる）
use crate::foundation::infrastructure::fs::Fs;
use crate::membership::application::ports::DaemonLink;
use crate::membership::application::{JoinReport, Membership};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::time::Duration;

pub const SOCKET_PATH: &str = "/run/moyai/moyai.sock";

#[derive(Serialize, Deserialize)]
enum Command {
    Join { peer: Ipv4Addr, self_ip: Option<Ipv4Addr> },
    JoinInProgress,
}

pub fn listen(fs: &Fs, membership: Arc<Membership>) -> std::io::Result<()> {
    let path = fs.real(SOCKET_PATH);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let membership = membership.clone();
            std::thread::spawn(move || answer(stream, &membership));
        }
    });
    Ok(())
}

fn answer(stream: UnixStream, membership: &Membership) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let reply = match serde_json::from_str(&line) {
        Ok(Command::Join { peer, self_ip }) => serde_json::to_string(&membership.join(peer, self_ip)),
        Ok(Command::JoinInProgress) => {
            serde_json::to_string(&membership.repo.load().map(|n| n.join.is_some()).unwrap_or(false))
        }
        Err(_) => return,
    };
    if let Ok(reply) = reply {
        let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
    }
}

pub struct UnixDaemonLink {
    pub fs: Fs,
}

impl UnixDaemonLink {
    fn ask<A: serde::de::DeserializeOwned>(
        &self,
        command: &Command,
        wait_for_start: Duration,
        timeout: Duration,
    ) -> Option<A> {
        let path = self.fs.real(SOCKET_PATH);
        let deadline = std::time::Instant::now() + wait_for_start;
        let mut stream = loop {
            match UnixStream::connect(&path) {
                Ok(s) => break s,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(_) => return None,
            }
        };
        stream.set_read_timeout(Some(timeout)).ok()?;
        let line = serde_json::to_string(command).ok()?;
        stream.write_all(format!("{line}\n").as_bytes()).ok()?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).ok()?;
        serde_json::from_str(&reply).ok()
    }
}

impl DaemonLink for UnixDaemonLink {
    fn join(&self, peer: Ipv4Addr, self_ip: Option<Ipv4Addr>) -> Option<JoinReport> {
        // 依頼の上限 300 秒と、その後の確定の確認を含める
        self.ask(&Command::Join { peer, self_ip }, Duration::from_secs(10), Duration::from_secs(600))
    }

    fn join_in_progress(&self) -> Option<bool> {
        self.ask(&Command::JoinInProgress, Duration::ZERO, Duration::from_secs(5))
    }
}
