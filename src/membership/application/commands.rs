//! 端末のコマンドのうち、この PC で始める処理（install・apply・uninstall）
use super::change::ChangeOutcome;
use super::ports::{DaemonLink, DaemonOp};
use super::Membership;
use crate::membership::domain::*;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub config: Option<String>,
    pub self_ip: Option<Ipv4Addr>,
    pub fresh: bool,
}

/// 終了コードと、利用者に出す文
#[derive(Debug, Clone)]
pub struct CommandError {
    pub code: i32,
    pub message: String,
}

impl CommandError {
    pub fn failed(message: impl Into<String>) -> Self {
        CommandError { code: 1, message: message.into() }
    }
}

impl From<String> for CommandError {
    fn from(message: String) -> Self {
        CommandError::failed(message)
    }
}

const PRIOR_RECORD: &str = "この PC には、前に参加していた記録があります。
元の仲間に戻るなら：sudo moyai join <ほかの PC の IP>（ほかの PC で削除済みなら、先に Web 画面で参加待ちとして追加してください）
新しく作るなら：ほかの PC の Web 画面でこの PC を削除してから、sudo moyai install --fresh";

impl Membership {
    /// 設定にある IP のうち、この PC のインターフェースにあるもの
    fn determine_self(&self, config: &PoolConfig, given: Option<Ipv4Addr>) -> Result<Ipv4Addr, CommandError> {
        if let Some(ip) = given {
            if config.member(ip).is_none() {
                return Err(CommandError::failed(format!("この PC の IP {ip} が設定にありません")));
            }
            return Ok(ip);
        }
        let local = self.host.ipv4_addresses();
        let found: Vec<Ipv4Addr> = config.members.iter().map(|m| m.ip).filter(|ip| local.contains(ip)).collect();
        match found.as_slice() {
            [ip] => Ok(*ip),
            _ => Err(CommandError {
                code: 2,
                message: format!(
                    "この PC の IP を 1 つに決められません。--self <IP> を付けてください（この PC の IP：{}）",
                    local.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("、")
                ),
            }),
        }
    }

    /// 最初の 1 台
    pub fn install(&self, options: &InstallOptions) -> Result<(), CommandError> {
        // 壊れた記録を「参加していない」と扱って上書きしない
        let node = self.repo.load()?;
        // INV-0014-INSTALL-NOT-MEMBER
        if node.has_record() && !options.fresh {
            return Err(CommandError::failed(PRIOR_RECORD));
        }
        if node.join.is_some() {
            return Err(CommandError::failed(
                "join の途中です。終わるのを待つか、中止するなら sudo moyai uninstall を実行してから、もう一度実行してください",
            ));
        }
        if node.pending.is_some() || node.reservation.is_some() {
            return Err(CommandError::failed("ほかの変更の途中です。変更が終わってから実行してください"));
        }
        let mut config = self.repo.read_config_file(options.config.as_deref(), None)?;
        let self_ip = self.determine_self(&config, options.self_ip)?;
        if config.is_pending(self_ip) {
            return Err(CommandError::failed("この PC は参加待ちとして書かれています。storage に書いてください"));
        }
        if config.role_of(self_ip) != Role::Storage {
            return Err(CommandError::failed("ディスクを提供する PC が 1 台は必要です"));
        }
        // INV-0017-FIRST-OTHERS-PENDING
        for m in &mut config.members {
            m.joined = m.ip == self_ip;
        }
        config.revision = ConfigRevision::FIRST;
        config.format = self.format;
        config
            .validate()
            .map_err(|e| CommandError::failed(e.into_iter().map(|e| e.0).collect::<Vec<_>>().join("\n")))?;
        let pool_id = PoolId(uuid::Uuid::new_v4().to_string());
        let _applying = self.repo.apply_lock()?;
        self.out.info(&format!("この PC：{self_ip}（{}）として適用します", config.role_of(self_ip).label()));
        // 失敗したら state.toml は変えない
        for line in self.apply.apply(&config, self_ip)? {
            self.out.info(&line);
        }
        let saved = config.clone();
        self.update(|n| n.initialize_first(saved, pool_id, self_ip))?;
        self.write_file(&config, None);
        self.apply.daemon(DaemonOp::EnableNow)?;
        for m in config.members.iter().filter(|m| !m.joined) {
            self.out.info(&format!("{} を参加待ちにしました", m.ip));
        }
        if config.members.iter().any(|m| !m.joined) {
            self.out.info(&format!("参加待ちの PC では sudo moyai join {self_ip} を実行してください"));
        }
        self.out.info(&format!(
            "共有ストレージ {} を使えます。root の所有なので、使うユーザーに書き込み権限を与えてください（どれか 1 台で 1 回）：sudo chown <ユーザー>:<グループ> {}",
            config.pool_dir, config.pool_dir
        ));
        Ok(())
    }

    /// 手で書き換えた設定ファイルを全 PC に配る
    pub fn apply_file(&self, path: Option<&str>) -> Result<(), CommandError> {
        let node = self.repo.load()?;
        let Some(current) = node.confirmed.as_ref().filter(|_| node.participating()) else {
            return Err(CommandError::failed("この PC は参加していません"));
        };
        // 省いた項目は今の値のままにする
        let file = self.repo.read_config_file(path, Some(current))?;
        let seen = file.revision;
        match self.change(Change::Apply { file }, Some(seen)) {
            ChangeOutcome::Confirmed(result) => {
                result.lines().iter().for_each(|l| self.out.info(l));
                Ok(())
            }
            ChangeOutcome::Rejected(p) | ChangeOutcome::RolledBack(p) => {
                Err(CommandError::failed(p.lines().join("\n")))
            }
        }
    }

    /// `join_in_progress` は常駐プロセスに問い合わせた答え（問い合わせられなければ None）
    pub fn uninstall(&self, join_in_progress: Option<bool>) -> Result<(), CommandError> {
        const BUSY: &str = "設定の変更か join の途中です。変更が終わってから、もう一度実行してください";
        let node = self.repo.load()?;
        // 相手の答えを待っている join と、常駐プロセスが動いていない join は、ここで中止できる
        let cancel = node.join.as_ref().is_some_and(|j| join_in_progress.is_none() || j.waiting());
        if join_in_progress.unwrap_or(node.join.is_some()) && !cancel {
            return Err(CommandError::failed(BUSY));
        }
        let state = node.state();
        let expired = node.reservation.as_ref().is_some_and(|r| r.expired(self.clock.now()));
        if state == NodeConfigState::Pending || (state == NodeConfigState::Reserved && !expired) {
            return Err(CommandError::failed(BUSY));
        }
        // 先に常駐プロセスを停止して、取り除いたものを置き直されないようにする
        self.apply.daemon(DaemonOp::DisableNow)?;
        let _applying = self.repo.apply_lock()?;
        for line in self.apply.remove()? {
            self.out.info(&line);
        }
        let was_member = node.participating();
        if node.has_record() {
            let error = self.update(|n| {
                n.join = None;
                n.reservation = None;
                n.uninstall().err().map(|e| e.0)
            })?;
            if let Some(e) = error {
                return Err(CommandError::failed(e));
            }
        } else {
            // 一度も参加していない PC には記録を作らない（join.toml だけを削除する）
            self.update(|n| n.join = None)?;
        }
        self.out.info("moyai が置いたものを取り除きました。/etc/moyai の下とデータは残しています");
        if cancel {
            self.out.info("join を中止しました。ほかの PC の Web 画面でこの PC が参加済みになっていれば、削除してください");
        }
        if was_member {
            self.out.info("ほかの PC の Web 画面で、この PC を削除してください。削除するまで、ほかの PC で設定を変えられません。元の仲間に戻るなら、削除せずに sudo moyai join <ほかの PC の IP> を実行してください");
        }
        Ok(())
    }

    /// moyai join：常駐プロセスを起動し、join を依頼して結果を待つ
    pub fn join_command(
        &self,
        peer: Ipv4Addr,
        self_ip: Option<Ipv4Addr>,
        link: &dyn DaemonLink,
    ) -> Result<(), CommandError> {
        let running = self.apply.daemon(DaemonOp::IsActive)?;
        if !running {
            self.apply.daemon(DaemonOp::Start)?;
        }
        let Some(report) = link.join(peer, self_ip) else {
            return Err(CommandError::failed(
                "常駐プロセスとの接続が切断されました。結果は moyai status で確認してください",
            ));
        };
        if report.success {
            report.lines.iter().for_each(|l| self.out.info(l));
            return Ok(());
        }
        // この join で起動した常駐プロセスなら停止する
        // 確認を続けている間は停止しない
        if !running && link.join_in_progress() != Some(true) {
            self.apply.daemon(DaemonOp::Stop)?;
        }
        Err(CommandError::failed(report.lines.join("\n")))
    }

}
