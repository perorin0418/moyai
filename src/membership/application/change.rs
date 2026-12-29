//! 始めた PC の手順：予約 → 配布 → 確定かロールバック
use super::protocol::*;
use super::Membership;
use crate::membership::domain::*;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 予約を延ばす間隔
const EXTEND_EVERY: Duration = Duration::from_secs(20);

/// 拒んだ理由や失敗の内容と、利用者が取れる直し方
#[derive(Debug, Clone, Default)]
pub struct Problem {
    pub headline: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
}

impl Problem {
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![self.headline.clone()];
        out.extend(self.details.iter().cloned());
        out.extend(self.hints.iter().cloned());
        out
    }
}

#[derive(Debug, Clone)]
pub enum ChangeOutcome {
    Confirmed(ChangeResult),
    Rejected(Problem),
    RolledBack(Problem),
}

impl Default for ChangeOutcome {
    fn default() -> Self {
        ChangeOutcome::Rejected(Problem::default())
    }
}

const NOT_CHANGED: &str = "変更しませんでした";

fn list(ips: &[Ipv4Addr]) -> String {
    ips.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("、")
}

/// 全 PC へ並べて送る
pub(crate) fn parallel<T: Send>(ips: &[Ipv4Addr], f: impl Fn(Ipv4Addr) -> T + Sync) -> Vec<(Ipv4Addr, T)> {
    std::thread::scope(|s| {
        let handles: Vec<_> = ips.iter().map(|&ip| (ip, s.spawn({
            let f = &f;
            move || f(ip)
        }))).collect();
        handles
            .into_iter()
            .map(|(ip, h)| (ip, h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))))
            .collect()
    })
}

/// 始めた PC は自分に HTTP を使わず、直接処理する
macro_rules! send {
    ($name:ident, $handler:ident, $req:ty, $reply:ty) => {
        pub(crate) fn $name(&self, self_ip: Ipv4Addr, to: Ipv4Addr, req: &$req) -> Result<$reply, String> {
            if to == self_ip {
                Ok(self.$handler(self_ip, req))
            } else {
                self.peers.$name(Some(self_ip), to, req)
            }
        }
    };
}

impl Membership {
    send!(reserve, handle_reserve, Reserve, Ack);
    send!(extend, handle_extend, ReservationRef, Ack);
    send!(release, handle_release, ReservationRef, Ack);
    send!(distribute, handle_distribute, Distribute, Ack);
    send!(confirm, handle_confirm, Confirm, Ack);
    send!(result, handle_result, ResultNotice, Ack);

    /// 拒んだ変更の結果は、始めた PC だけが持つ
    fn reject(&self, change: Option<&mut ConfigChange>, revision: ConfigRevision, problem: Problem) -> ChangeOutcome {
        // 結果の表示の見出し（変更しませんでした）と同じ文は繰り返さない
        let mut reasons: Vec<String> =
            Some(problem.headline.clone()).filter(|h| h != NOT_CHANGED).into_iter().collect();
        reasons.extend(problem.details.iter().cloned());
        if let Some(change) = change {
            let _event = change.reject(reasons.clone());
        }
        let mut result = ChangeResult::new(ChangeKind::Rejected, revision);
        result.reasons = reasons;
        if let Err(e) = self.update(|n| n.result = Some(result)) {
            self.out.error(&e);
        }
        ChangeOutcome::Rejected(problem)
    }

    fn not_allowed(&self, headline: &str, hint: &str) -> ChangeOutcome {
        ChangeOutcome::Rejected(Problem {
            headline: headline.into(),
            details: Vec::new(),
            hints: vec![hint.into()],
        })
    }

    /// 画面の入力の誤りで拒んだ変更も、直前の変更の結果に残す
    pub fn reject_input(&self, message: String) -> ChangeOutcome {
        let node = self.load();
        let Some(current) = node.confirmed.as_ref().filter(|_| node.participating()) else {
            return self.not_allowed("この PC は参加していません", "参加している PC の Web 画面で操作してください");
        };
        let problem = Problem {
            headline: NOT_CHANGED.into(),
            details: vec![message],
            hints: vec!["入力した内容を直して、もう一度実行してください".into()],
        };
        self.reject(None, current.revision, problem)
    }

    /// Web 画面・moyai apply・join で設定を変える
    pub fn change(&self, change: Change, seen: Option<ConfigRevision>) -> ChangeOutcome {
        let node = self.load();
        // INV-0005：参加していない PC の古い設定で、参加済みの PC の設定を変えない
        let (Some(current), Some(self_ip), Some(pool_id)) =
            (node.confirmed.clone(), node.self_ip, node.pool_id.clone())
        else {
            return self.not_allowed("この PC は参加していません", "参加している PC の Web 画面で操作してください");
        };
        if !node.participating() {
            return self.not_allowed("この PC は参加していません", "参加している PC の Web 画面で操作してください");
        }
        let mut change = match ConfigChange::start(&current, change, self_ip, seen) {
            Ok(c) => c,
            Err(errors) => {
                let problem = Problem {
                    headline: NOT_CHANGED.into(),
                    details: errors.into_iter().map(|e| e.0).collect(),
                    hints: vec!["入力した内容を直して、もう一度実行してください".into()],
                };
                return self.reject(None, current.revision, problem);
            }
        };
        let id = uuid::Uuid::new_v4().to_string();
        let reserve = Reserve {
            pool_id: pool_id.clone(),
            format: self.format,
            revision: current.revision,
            reservation_id: id.clone(),
            moving: false,
        };
        let targets = change.targets.clone();
        let replies = parallel(&targets, |ip| self.reserve(self_ip, ip, &reserve));
        if replies.iter().any(|(_, r)| !matches!(r, Ok(a) if a.ok)) {
            // 取った予約はすべて解く
            let held: Vec<Ipv4Addr> = replies
                .iter()
                .filter(|(_, r)| !matches!(r, Ok(a) if !a.ok))
                .map(|(ip, _)| *ip)
                .collect();
            let release = ReservationRef { reservation_id: id.clone() };
            parallel(&held, |ip| self.release(self_ip, ip, &release));
            let problem = reservation_problem(&replies);
            return self.reject(Some(&mut change), current.revision, problem);
        }
        change.distribute();
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| self.keep_reserved(self_ip, &targets, &id, &done));
            // 途中で失敗しても、延長のスレッドを必ず終える
            struct Stop<'a>(&'a AtomicBool);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            let _stop = Stop(&done);
            self.deliver(&mut change, self_ip, &pool_id, &id)
        })
    }

    /// POL-0003：配布を始めてから終わるまで、20 秒ごとに予約を延ばす
    fn keep_reserved(&self, self_ip: Ipv4Addr, targets: &[Ipv4Addr], id: &str, done: &AtomicBool) {
        let request = ReservationRef { reservation_id: id.to_string() };
        let mut next = self.clock.monotonic() + EXTEND_EVERY;
        while !done.load(Ordering::SeqCst) {
            if self.clock.monotonic() >= next {
                next += EXTEND_EVERY;
                parallel(targets, |ip| self.extend(self_ip, ip, &request));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn deliver(&self, change: &mut ConfigChange, self_ip: Ipv4Addr, pool_id: &PoolId, id: &str) -> ChangeOutcome {
        let targets = change.targets.clone();
        let message = |config: PoolConfig, rollback| Distribute {
            reservation_id: id.to_string(),
            pool_id: pool_id.clone(),
            format: self.format,
            config,
            rollback,
        };
        let send = message(change.after.clone(), false);
        let replies = parallel(&targets, |ip| self.distribute(self_ip, ip, &send));
        let failures: Vec<(Ipv4Addr, String)> = replies
            .iter()
            .filter_map(|(ip, r)| match r {
                Ok(a) if a.ok => None,
                Ok(a) => Some((
                    *ip,
                    a.error.clone().unwrap_or_else(|| a.refusal.map(|r| r.label()).unwrap_or("失敗").to_string()),
                )),
                Err(e) => Some((*ip, format!("応答がありません（{e}）"))),
            })
            .collect();

        if failures.is_empty() {
            let event = change.confirm_all();
            let result = ChangeResult::new(ChangeKind::Confirmed, event.revision);
            let confirm = Confirm { reservation_id: id.to_string(), result: result.clone() };
            parallel(&targets, |ip| self.confirm(self_ip, ip, &confirm));
            // POL-0005-NOTIFY-REMOVED：応答しなくても変更は失敗にしない
            let removed = Removed { pool_id: pool_id.clone(), config: change.after.clone() };
            parallel(&change.removed, |ip| self.peers.removed(Some(self_ip), ip, &removed));
            return ChangeOutcome::Confirmed(result);
        }

        // POL-0001-ROLLBACK-ON-PARTIAL-FAILURE
        let failed: Vec<Ipv4Addr> = failures.iter().map(|(ip, _)| *ip).collect();
        let (back, event) = change.roll_back_all(failed.clone());
        let send = message(back, true);
        let replies = parallel(&targets, |ip| self.distribute(self_ip, ip, &send));
        let diverged: Vec<Ipv4Addr> =
            replies.iter().filter(|(_, r)| !matches!(r, Ok(a) if a.ok)).map(|(ip, _)| *ip).collect();
        let mut result = ChangeResult::new(ChangeKind::RolledBack, event.revision);
        result.rolled_back = failed;
        result.diverged = diverged;
        result.reasons = failures.iter().map(|(ip, e)| format!("{ip}：{e}")).collect();
        let notice = ResultNotice { pool_id: pool_id.clone(), result: result.clone() };
        // join を頼んだ PC は、結果を残さない（確定した設定を持たない）
        let members: Vec<Ipv4Addr> = change.before.joined().collect();
        parallel(&members, |ip| self.result(self_ip, ip, &notice));
        let mut lines = result.lines();
        let headline = lines.remove(0);
        let hints = if failures.iter().any(|(_, e)| e.contains("使っているプログラム")) {
            vec![]
        } else {
            vec![format!("{} の状態を確認してから、もう一度実行してください", list(&event.failed))]
        };
        ChangeOutcome::RolledBack(Problem { headline, details: lines, hints })
    }
}

fn reservation_problem(replies: &[(Ipv4Addr, Result<Ack, String>)]) -> Problem {
    let mut problem = Problem { headline: NOT_CHANGED.into(), ..Default::default() };
    let mut silent = Vec::new();
    for (ip, reply) in replies {
        let (detail, hint) = match reply {
            Ok(a) if a.ok => continue,
            Err(_) => {
                silent.push(*ip);
                (format!("{ip} が応答しません"), format!("{ip} を起動してから、もう一度実行してください"))
            }
            Ok(a) => match a.refusal {
                Some(Refusal::FormatMismatch) => (
                    format!("{ip} の moyai は形式番号が違います"),
                    "全 PC の moyai のバージョンを一致させてから、もう一度実行してください".into(),
                ),
                Some(Refusal::PoolMismatch) => (
                    format!("{ip} の共有ストレージが違います"),
                    format!("Web 画面で {ip} を削除してから、もう一度実行してください"),
                ),
                Some(Refusal::RevisionMismatch) => (
                    format!("{ip} の確定した変更の番号が違います"),
                    "自動で一致するのを待ってから、画面を開き直して、もう一度実行してください".into(),
                ),
                Some(Refusal::Moving) => (
                    format!("{ip}：プロジェクトの移動中です"),
                    "移動が終わってから、もう一度実行してください".into(),
                ),
                Some(Refusal::Busy) => (
                    format!("{ip} はほかの変更の途中です"),
                    "少し待ってから、もう一度実行してください".into(),
                ),
                _ => (
                    format!("{ip} がこの変更を受け付けません（{}）", a.refusal.map(Refusal::label).unwrap_or("理由なし")),
                    format!("{ip} で moyai status を確認してください"),
                ),
            },
        };
        problem.details.push(detail);
        problem.hints.push(hint);
    }
    if !silent.is_empty() {
        problem.headline = format!("{} が応答しないため、変更しませんでした", list(&silent));
    }
    problem
}
