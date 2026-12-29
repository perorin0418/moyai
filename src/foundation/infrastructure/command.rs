//! OS のコマンドの実行（POL-0401-COMMAND-NO-SHELL）。シェルを通さず、引数を 1 つずつ渡し、上限の時間を付ける。
use nix::sys::signal::{killpg, Signal};
use nix::unistd::Pid;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::sync::mpsc::{channel, Receiver};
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

    /// `cancel` が true になったら、コマンドを停止して終了を待つ
    fn run_cancellable(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
        _cancel: &dyn Fn() -> bool,
    ) -> Result<CommandOutput, CommandError> {
        self.run(program, args, timeout)
    }
}

/// 本物のプロセスを起動する実装
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> Result<CommandOutput, CommandError> {
        self.run_cancellable(program, args, timeout, &|| false)
    }

    fn run_cancellable(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
        cancel: &dyn Fn() -> bool,
    ) -> Result<CommandOutput, CommandError> {
        let mut child = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 孫プロセスもまとめて停止できるようにする
            .process_group(0)
            .spawn()
            .map_err(|_| CommandError::NotStarted(program.to_string()))?;
        fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> Receiver<String> {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut buf);
                }
                let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
            });
            rx
        }
        let out = drain(child.stdout.take());
        let err = drain(child.stderr.take());
        let deadline = Instant::now() + timeout;
        let group = Pid::from_raw(child.id() as i32);
        let status = loop {
            if cancel() {
                let _ = killpg(group, Signal::SIGKILL);
                // 後始末で削除する場所に書き続けないように、終了を待つ
                let _ = child.wait();
                return Err(CommandError::NotStarted(program.to_string()));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = killpg(group, Signal::SIGKILL);
                    // 中断できない状態（NFS の待ちなど）のプロセスは、終了を待たずに返す
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Err(CommandError::TimedOut(program.to_string()));
                }
            }
        };
        // 孫プロセスがパイプを持ち続けても、上限の時間で打ち切る
        let read = |rx: Receiver<String>| {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|_| {
                let _ = killpg(group, Signal::SIGKILL);
                CommandError::TimedOut(program.to_string())
            })
        };
        Ok(CommandOutput { code: status.code().unwrap_or(-1), stdout: read(out)?, stderr: read(err)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grandchild_holding_the_pipe_is_stopped() {
        for script in ["sleep 30 & echo a", "sleep 30 & sleep 30"] {
            let started = Instant::now();
            let result = ProcessRunner.run("sh", &["-c", script], Duration::from_millis(500));
            assert!(matches!(result, Err(CommandError::TimedOut(_))), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(5));
        }
    }
}
