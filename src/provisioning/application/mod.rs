//! provisioning の application 層：設定をこの PC に適用し、取り除く
mod apply;
mod firewall;
mod in_use;
mod move_project;
mod project_tree;
mod mergerfs;
mod remove;

pub use in_use::InUseChecker;
pub use move_project::{ProjectMover, StepHook};

use crate::foundation::infrastructure::command::{CommandOutput, COMMAND_TIMEOUT};
use crate::foundation::infrastructure::platform::Platform;
use crate::membership::application::ports::{ApplyPort, DaemonOp};
use crate::provisioning::domain::*;
use std::net::Ipv4Addr;
use std::time::Duration;

/// 1 回の適用の合計の上限
const APPLY_LIMIT: Duration = Duration::from_secs(110);
pub(crate) const UNIT_DIR: &str = "/etc/systemd/system";
pub(crate) const SERVICE: &str = "moyai.service";

/// 1 回の適用で使える残りの時間
pub(crate) struct Budget<'a> {
    platform: &'a Platform,
    deadline: Duration,
}

impl Budget<'_> {
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_sub(self.platform.clock.now())
    }

    /// コマンドを実行する。終了コードは呼び出し側が確認する
    pub(crate) fn run_for(&self, limit: Duration, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let timeout = limit.min(self.remaining());
        if timeout.is_zero() {
            return Err("適用が上限の時間を超えました".into());
        }
        self.platform.runner.run(program, args, timeout).map_err(|e| e.to_string())
    }

    pub(crate) fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.run_for(COMMAND_TIMEOUT, program, args)
    }

    /// 終了コードが 0 でなければ失敗にする
    pub(crate) fn check(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let out = self.run(program, args)?;
        if out.success() {
            Ok(out)
        } else {
            Err(format!("{program} {} が失敗しました：{}", args.join(" "), out.stderr.trim()))
        }
    }

    pub(crate) fn succeeds(&self, program: &str, args: &[&str]) -> bool {
        self.run(program, args).is_ok_and(|o| o.success())
    }
}

pub struct Provisioner {
    pub platform: Platform,
    /// この PC の moyai のバージョン（moyai の Releases のタグに使う）
    pub version: String,
}

/// 目印の付いた mount ユニット
pub(crate) struct PlacedUnit {
    pub name: String,
    pub content: String,
}

impl PlacedUnit {
    pub(crate) fn value(&self, key: &str) -> Option<&str> {
        self.content.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
    }
}

impl Provisioner {
    pub(crate) fn budget(&self) -> Budget<'_> {
        Budget { platform: &self.platform, deadline: self.platform.clock.now() + APPLY_LIMIT }
    }

    /// moyai が置いたファイルなら中身を返す
    pub(crate) fn managed(&self, path: &str) -> Option<String> {
        let content = self.platform.fs.read(path).ok().flatten()?;
        (content.lines().next() == Some(MARKER)).then_some(content)
    }

    /// 内容が違うときだけ書く。書いたら true
    pub(crate) fn put(&self, path: &str, content: &str) -> Result<bool, String> {
        if self.platform.fs.read(path).ok().flatten().as_deref() == Some(content) {
            return Ok(false);
        }
        self.platform
            .fs
            .write(path, content.as_bytes())
            .map_err(|e| format!("{path} を書けません（{e}）"))?;
        Ok(true)
    }

    pub(crate) fn delete(&self, path: &str) -> Result<(), String> {
        self.platform.fs.remove(path).map_err(|e| format!("{path} を削除できません（{e}）"))
    }

    /// 目印の付いた mount ユニットのうち、種類が合うもの
    pub(crate) fn units(&self, kind: &str) -> Vec<PlacedUnit> {
        self.platform
            .fs
            .list(UNIT_DIR)
            .into_iter()
            .filter(|n| n.ends_with(".mount"))
            .filter_map(|name| {
                let content = self.managed(&format!("{UNIT_DIR}/{name}"))?;
                Some(PlacedUnit { name, content })
            })
            .filter(|u| u.value("Type") == Some(kind))
            .collect()
    }

    pub(crate) fn mounted(&self, path: &str) -> bool {
        crate::foundation::infrastructure::platform::mounts(&self.platform.fs).iter().any(|(p, _)| p == path)
    }

    /// この PC に置いたディスクの組（監視の対象の出どころ）
    pub fn branch_set(&self) -> BranchSet {
        let remotes: Vec<BranchMount> = self
            .units("nfs4")
            .iter()
            .filter_map(|u| {
                let (ip, _) = u.value("What")?.split_once(':')?;
                Some(BranchMount {
                    ip: ip.parse::<Ipv4Addr>().ok()?,
                    mount_point: u.value("Where")?.to_string(),
                    unit: MountUnitName(u.name.clone()),
                })
            })
            .collect();
        let local_branch = self.units("mergerfs").first().and_then(|u| {
            u.value("What")?
                .split(':')
                .find(|p| !remotes.iter().any(|r| r.branch_path() == *p))
                .map(str::to_string)
        });
        BranchSet { local_branch, remotes }
    }
}

impl ApplyPort for Provisioner {
    fn apply(&self, config: &PoolConfig, self_ip: Ipv4Addr) -> Result<Vec<String>, String> {
        match config.role_of(self_ip) {
            Role::NotMember => self.remove_all(),
            role => self.apply_role(role, config, self_ip),
        }
    }

    fn remove(&self) -> Result<Vec<String>, String> {
        self.remove_all()
    }

    fn open_join_port(&self, config: &PoolConfig) -> Result<bool, String> {
        self.add_web_rule(&self.budget(), config)
    }

    fn close_join_port(&self, config: &PoolConfig) -> Result<(), String> {
        self.remove_web_rule(&self.budget(), config)
    }

    fn daemon(&self, op: DaemonOp) -> Result<bool, String> {
        let budget = self.budget();
        let args: &[&str] = match op {
            DaemonOp::IsActive => return Ok(budget.succeeds("systemctl", &["is-active", "-q", SERVICE])),
            DaemonOp::IsEnabled => return Ok(budget.succeeds("systemctl", &["is-enabled", "-q", SERVICE])),
            DaemonOp::Disable => &["disable", SERVICE],
            DaemonOp::EnableNow => &["enable", "--now", SERVICE],
            DaemonOp::Start => &["start", SERVICE],
            DaemonOp::Stop => &["stop", SERVICE],
            DaemonOp::DisableNow => &["disable", "--now", SERVICE],
        };
        let out = budget.run("systemctl", args)?;
        // 入れていない常駐プロセスの無効化は失敗にしない
        if !out.success() && op != DaemonOp::DisableNow {
            return Err(format!("{SERVICE} を操作できません：{}", out.stderr.trim()));
        }
        Ok(true)
    }
}
