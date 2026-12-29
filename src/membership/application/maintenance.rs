//! 常駐プロセスの起動と定期の処理：予約の期限、確定していない設定、自動の同期、削除された PC の後片付け
use super::change::parallel;
use super::protocol::*;
use super::Membership;
use crate::membership::domain::*;
use std::net::Ipv4Addr;

pub const REMOVED_NOTICE: &str = "この PC はほかの PC から削除されています。参加し直すには、ほかの PC の Web 画面でこの PC を参加待ちとして追加してから、sudo moyai join <参加中の PC の IP> を実行してください";
const FORMAT_NOTICE: &str =
    "形式番号が違う PC があります。moyai のバージョンを全 PC で一致させてください";

impl Membership {
    /// 相手の確定した変更の番号を並べて問い合わせる。応答が無ければ None
    pub(crate) fn query_all(
        &self,
        node: &NodeConfig,
        ips: &[Ipv4Addr],
        joining: bool,
    ) -> Vec<(Ipv4Addr, Option<StatusReply>)> {
        let (pool_id, self_ip) = match &node.join {
            Some(j) => (Some(j.pool_id.clone()), Some(j.self_ip)),
            None => (node.pool_id.clone(), node.self_ip),
        };
        let Some(pool_id) = pool_id else { return Vec::new() };
        let query = StatusQuery { pool_id, format: self.format, joining };
        parallel(ips, |ip| self.peers.status(self_ip, ip, &query).ok())
    }

    pub(crate) fn fetch(&self, self_ip: Ipv4Addr, from: Ipv4Addr, pool_id: &PoolId) -> Option<PoolConfig> {
        let query = ConfigQuery { format: self.format, pool_id: Some(pool_id.clone()) };
        let reply = self.peers.config(Some(self_ip), from, &query).ok()?;
        reply.config.filter(|_| reply.ok && reply.pool_id.as_ref() == Some(pool_id))
    }

    /// moyai が置いたものを取り除き、知らせることを出力する
    pub(crate) fn remove_placed(&self) -> Result<(), String> {
        let lines = self.apply.remove()?;
        lines.iter().for_each(|l| self.out.info(l));
        if !lines.is_empty() {
            let note = lines.join("。");
            self.update(|n| n.notice = Some(note))?;
        }
        Ok(())
    }

    /// 削除された：取り除いて「参加していない」と残す。適用のロックを取ってから呼ぶ
    pub(crate) fn leave(&self, config: Option<PoolConfig>) -> Result<(), String> {
        let lines = self.apply.remove()?;
        lines.iter().for_each(|l| self.out.info(l));
        let mut notice = vec![REMOVED_NOTICE.to_string()];
        notice.extend(lines);
        let error = self.update(|n| {
            // 確定していない予約や設定は捨てる
            n.pending = None;
            n.reservation = None;
            match n.leave(config) {
                Ok(_event) => {
                    n.notice = Some(notice.join("。"));
                    None
                }
                Err(e) => Some(e.0),
            }
        })?;
        error.map_or(Ok(()), Err)
    }

    /// 常駐プロセスの起動のとき（INV-0005・INV-0006：確定した設定だけを適用する）
    pub fn startup(&self) {
        let node = self.load();
        if node.join.is_some() {
            self.recover_join();
            return;
        }
        let (Some(config), Some(self_ip)) = (&node.confirmed, node.self_ip) else { return };
        if !node.participating() {
            return;
        }
        let Ok(_applying) = self.repo.apply_lock() else { return };
        match self.apply.apply(config, self_ip) {
            Ok(lines) => {
                lines.iter().for_each(|l| self.out.info(l));
                self.restored();
            }
            Err(e) => self.out.error(&e),
        }
    }

    fn restored(&self) {
        if let Err(e) = self.update(|n| n.restore = false) {
            self.out.error(&e);
        }
    }

    /// 復元に失敗した確定した設定を、もう一度適用する
    fn retry_restore(&self) {
        let Ok(_applying) = self.repo.apply_lock() else { return };
        let node = self.load();
        let (Some(config), Some(self_ip)) = (&node.confirmed, node.self_ip) else { return };
        if !node.restore || node.state() != NodeConfigState::Idle {
            return;
        }
        match self.apply.apply(config, self_ip) {
            Ok(lines) => {
                lines.iter().for_each(|l| self.out.info(l));
                self.restored();
            }
            Err(e) => self.out.error(&e),
        }
    }

    /// 5 秒ごとの処理
    pub fn tick(&self) {
        let node = self.load();
        let now = self.clock.now();
        if let Some(join) = &node.join {
            if join.reservation.as_ref().is_some_and(|r| r.expired(now)) {
                self.recover_join();
            }
            return;
        }
        if !node.participating() {
            return;
        }
        match node.state() {
            NodeConfigState::Reserved if node.reservation.as_ref().is_some_and(|r| r.expired(now)) => {
                let _ = self.update(|n| {
                    let _ = n.release_reservation();
                });
            }
            // 予約が切れたか、予約の無い確定していない設定（再起動の後など）
            NodeConfigState::Pending if node.reservation.as_ref().is_none_or(|r| r.expired(now)) => {
                self.recover_unconfirmed()
            }
            NodeConfigState::Idle => {
                if node.restore {
                    self.retry_restore();
                }
                self.auto_sync(&self.load())
            }
            _ => {}
        }
    }

    /// POL-0004-RECOVER-UNCONFIRMED
    fn recover_unconfirmed(&self) {
        // 自分の適用が終わるのを待つ
        let Ok(_applying) = self.repo.apply_lock() else { return };
        let node = self.load();
        let now = self.clock.now();
        if node.state() != NodeConfigState::Pending || node.reservation.as_ref().is_some_and(|r| !r.expired(now)) {
            return;
        }
        let (Some(current), Some(self_ip), Some(pool_id)) = (node.confirmed.clone(), node.self_ip, node.pool_id.clone())
        else {
            return;
        };
        let others: Vec<Ipv4Addr> = current.joined().filter(|ip| *ip != self_ip).collect();
        let best = self
            .query_all(&node, &others, false)
            .into_iter()
            .filter_map(|(ip, r)| r.filter(|r| r.ok).and_then(|r| r.revision.map(|v| (v, ip))))
            .filter(|(v, _)| *v > current.revision)
            .max();
        let config = match best {
            Some((_, ip)) => match self.fetch(self_ip, ip, &pool_id) {
                Some(c) => c,
                None => return,
            },
            None => current.clone(),
        };
        if config.role_of(self_ip) == Role::NotMember {
            if let Err(e) = self.leave(Some(config)) {
                self.out.error(&e);
            }
            return;
        }
        let applied = self.apply.apply(&config, self_ip);
        if let Err(e) = &applied {
            self.out.error(e);
        }
        let ok = applied.is_ok();
        let saved = config.clone();
        let _ = self.update(|n| {
            let _ = if ok {
                n.recover_unconfirmed(saved)
            } else {
                // 予約は解いてほかの変更を受けられるようにし、復元は次の回でやり直す
                n.restore = true;
                n.roll_back(None).map(|_| ())
            };
        });
        if ok {
            self.write_file(&config, Some(&current));
        }
    }

    /// POL-0002-AUTO-SYNC
    fn auto_sync(&self, node: &NodeConfig) {
        let (Some(current), Some(self_ip), Some(pool_id)) = (&node.confirmed, node.self_ip, &node.pool_id) else {
            return;
        };
        let others: Vec<Ipv4Addr> = current.joined().filter(|ip| *ip != self_ip).collect();
        let replies = self.query_all(node, &others, false);
        let mismatch = replies
            .iter()
            .any(|(_, r)| r.as_ref().is_some_and(|r| r.refusal == Some(Refusal::FormatMismatch)));
        if mismatch != (node.notice.as_deref() == Some(FORMAT_NOTICE)) {
            let _ = self.update(|n| n.notice = mismatch.then(|| FORMAT_NOTICE.to_string()));
        }
        // 自分より大きい番号を持つ PC が「参加済みでない」と答えたら、停止している間に削除された
        let removed = replies.iter().any(|(_, r)| {
            r.as_ref().is_some_and(|r| {
                r.refusal == Some(Refusal::NotMember) && r.revision.is_some_and(|v| v > current.revision)
            })
        });
        if removed {
            let Ok(_applying) = self.repo.apply_lock() else { return };
            if self.load().state() == NodeConfigState::Idle {
                if let Err(e) = self.leave(None) {
                    self.out.error(&e);
                }
            }
            return;
        }
        let best = replies
            .iter()
            .filter_map(|(ip, r)| r.as_ref().filter(|r| r.ok).and_then(|r| r.revision.map(|v| (v, *ip))))
            .filter(|(v, _)| *v > current.revision)
            .max();
        let Some((_, from)) = best else { return };
        let Some(config) = self.fetch(self_ip, from, pool_id) else { return };
        let Ok(_applying) = self.repo.apply_lock() else { return };
        let latest = self.load();
        if latest.state() != NodeConfigState::Idle
            || latest.confirmed.as_ref().is_none_or(|c| c.revision >= config.revision)
        {
            return;
        }
        if config.role_of(self_ip) == Role::NotMember {
            if let Err(e) = self.leave(Some(config)) {
                self.out.error(&e);
            }
            return;
        }
        // 失敗したら番号を変えず、次の 5 秒でやり直す
        match self.apply.apply(&config, self_ip) {
            Ok(lines) => lines.iter().for_each(|l| self.out.info(l)),
            Err(e) => {
                self.out.error(&e);
                return;
            }
        }
        let mut result = ChangeResult::new(ChangeKind::AutoSynced, config.revision);
        result.synced.push(self_ip);
        let saved = self.update(|n| {
            let ok = n.sync(config.clone()).is_ok();
            if ok {
                n.result = Some(result.clone().keeping_failure(n.result.as_ref()));
            }
            ok
        });
        if saved != Ok(true) {
            return;
        }
        self.write_file(&config, latest.confirmed.as_ref());
        let notice = ResultNotice { pool_id: pool_id.clone(), result };
        let others: Vec<Ipv4Addr> = config.joined().filter(|ip| *ip != self_ip).collect();
        parallel(&others, |ip| self.peers.result(Some(self_ip), ip, &notice));
    }
}
