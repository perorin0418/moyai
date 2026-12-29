//! OS のコマンドの実行（POL-0401-COMMAND-NO-SHELL）。シェルを通さず、引数を 1 つずつ渡し、上限の時間を付ける。
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// 1 つのコマンドの上限（ダウンロード・dnf install・切り離しの umount を除く）
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Default)]
pub struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.code == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    TimedOut(String),
    NotStarted(String),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::TimedOut(p) => write!(f, "{p} が時間内に終わりませんでした"),
            CommandError::NotStarted(p) => write!(f, "{p} を実行できませんでした"),
        }
    }
}

pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> Result<CommandOutput, CommandError>;
}

/// 本物のプロセスを起動する実装
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> Result<CommandOutput, CommandError> {
        let mut child = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| CommandError::NotStarted(program.to_string()))?;
        fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<String> {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut buf);
                }
                String::from_utf8_lossy(&buf).into_owned()
            })
        }
        let out = drain(child.stdout.take());
        let err = drain(child.stderr.take());
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    // 中断できない状態（NFS の待ちなど）のプロセスは、終了を待たずに返す
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Err(CommandError::TimedOut(program.to_string()));
                }
            }
        };
        Ok(CommandOutput {
            code: status.code().unwrap_or(-1),
            stdout: out.join().unwrap_or_default(),
            stderr: err.join().unwrap_or_default(),
        })
    }
}
