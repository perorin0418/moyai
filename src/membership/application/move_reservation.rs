//! 移動の予約（POL-0010-MOVE-RESERVATION）と、全参加済み PC への使用中の問い合わせ
use super::change::parallel;
use super::protocol::*;
use super::Membership;
use crate::membership::domain::*;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// 予約を延ばす間隔
const EXTEND_EVERY: Duration = Duration::from_secs(20);
/// 最後に成功した延長を始めてからこの時間がたったら、予約を失ったとみなす（期限は 60 秒）
const EXTEND_LIMIT: Duration = Duration::from_secs(40);

/// （周期を数える時計, この PC の時刻）。サスペンド中は前者が進まないので、両方で数える
type Seen = (Duration, Duration);

/// 取った移動の予約。持っている間は 20 秒ごとに延ばし、落とすと解く
pub struct MoveLease {
    membership: Arc<Membership>,
    pub self_ip: Ipv4Addr,
    pub config: PoolConfig,
    pool_id: PoolId,
    targets: Vec<Ipv4Addr>,
    id: String,
    done: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
    /// 全 PC のうち、最後の延長が最も古い PC の、その延長を始めた時刻
    seen: Arc<Mutex<Seen>>,
    keeper: Option<JoinHandle<()>>,
}

impl Membership {
    /// 参加済みの全 PC の予約を取る。取れなければ理由
    pub fn reserve_move(self: &Arc<Self>) -> Result<MoveLease, Vec<String>> {
        let node = self.load();
        let (Some(config), Some(self_ip), Some(pool_id)) = (&node.confirmed, node.self_ip, &node.pool_id) else {
            return Err(vec!["この PC は参加していません".into()]);
        };
        if !node.participating() {
            return Err(vec!["この PC は参加していません".into()]);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let reserve = Reserve {
            pool_id: pool_id.clone(),
            format: self.format,
            revision: config.revision,
            reservation_id: id.clone(),
            moving: true,
        };
        let targets: Vec<Ipv4Addr> = config.joined().collect();
        let asked = self.now_both();
        let replies = parallel(&targets, |ip| self.reserve(self_ip, ip, &reserve));
        let refused: Vec<String> = replies
            .iter()
            .filter_map(|(ip, r)| match r {
                Ok(a) if a.ok => None,
                Ok(a) => Some(format!(
                    "{ip}：{}",
                    a.error.clone().unwrap_or_else(|| a.refusal.map(Refusal::label).unwrap_or("理由なし").into())
                )),
                Err(e) => Some(format!("{ip}：応答がありません（{e}）")),
            })
            .collect();
        let release = ReservationRef { reservation_id: id.clone() };
        if !refused.is_empty() {
            parallel(&targets, |ip| self.release(self_ip, ip, &release));
            return Err(refused);
        }
        let done = Arc::new(AtomicBool::new(false));
        let lost = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(asked));
        let keeper = {
            let (m, targets, done, lost, seen) =
                (self.clone(), targets.clone(), done.clone(), lost.clone(), seen.clone());
            std::thread::spawn(move || m.keep_move(self_ip, &targets, &release, &done, &lost, &seen))
        };
        Ok(MoveLease {
            membership: self.clone(),
            self_ip,
            config: config.clone(),
            pool_id: pool_id.clone(),
            targets,
            id,
            done,
            lost,
            seen,
            keeper: Some(keeper),
        })
    }

    fn now_both(&self) -> Seen {
        (self.clock.monotonic(), self.clock.now())
    }

    fn keep_move(
        &self,
        self_ip: Ipv4Addr,
        targets: &[Ipv4Addr],
        request: &ReservationRef,
        done: &AtomicBool,
        lost: &AtomicBool,
        oldest: &Mutex<Seen>,
    ) {
        let Ok(first) = oldest.lock().map(|s| *s) else { return };
        let mut seen = vec![first; targets.len()];
        let mut next = first.0 + EXTEND_EVERY;
        while !done.load(Ordering::SeqCst) {
            if self.clock.monotonic() >= next {
                next += EXTEND_EVERY;
                let asked = self.now_both();
                let replies = parallel(targets, |ip| self.extend(self_ip, ip, request));
                for ((_, reply), seen) in replies.iter().zip(seen.iter_mut()) {
                    match reply {
                        Ok(a) if a.ok => *seen = asked,
                        Ok(_) => lost.store(true, Ordering::SeqCst),
                        Err(_) => {}
                    }
                }
                if let (Some(value), Ok(mut oldest)) = (seen.iter().min(), oldest.lock()) {
                    *oldest = *value;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl MoveLease {
    /// 予約を失ったか。一度失ったら戻らない
    pub fn lost(&self) -> bool {
        let now = self.membership.now_both();
        let late = self.seen.lock().map_or(true, |seen| {
            now.0.saturating_sub(seen.0) >= EXTEND_LIMIT || now.1.saturating_sub(seen.1) >= EXTEND_LIMIT
        });
        if late {
            self.lost.store(true, Ordering::SeqCst);
        }
        self.lost.load(Ordering::SeqCst)
    }

    /// 全 PC の予約をいま延ばす。元に戻せない操作の直前に呼ぶ
    pub fn confirm_held(&self) -> Result<(), String> {
        let request = ReservationRef { reservation_id: self.id.clone() };
        let replies = parallel(&self.targets, |ip| self.membership.extend(self.self_ip, ip, &request));
        if replies.iter().any(|(_, r)| !matches!(r, Ok(a) if a.ok)) {
            self.lost.store(true, Ordering::SeqCst);
        }
        if self.lost() {
            Err("移動の予約を持ち続けられなくなりました".into())
        } else {
            Ok(())
        }
    }

    /// 参加済みの全 PC に使用中かを問い合わせる。
    /// どの PC も使用中でなく、予約を持ち、確定した変更の番号が始めたときと同じなら Ok
    pub fn confirm_unused(&self, project: &str, move_id: &str, renamed: bool) -> Result<(), String> {
        let query = InUseQuery {
            pool_id: self.pool_id.clone(),
            format: self.membership.format,
            reservation_id: self.id.clone(),
            project: project.into(),
            move_id: move_id.into(),
            renamed,
        };
        let replies = parallel(&self.targets, |ip| {
            if ip == self.self_ip {
                Ok(self.membership.handle_in_use(ip, &query))
            } else {
                self.membership.peers.in_use(Some(self.self_ip), ip, &query)
            }
        });
        let mut problems = Vec::new();
        for (ip, reply) in replies {
            let problem = match reply {
                Err(e) => Some(format!("{ip}：使用中かを確認できません（応答がありません：{e}）")),
                Ok(r) if !r.ok => Some(format!(
                    "{ip}：使用中かを確認できません（{}）",
                    r.refusal.map(Refusal::label).unwrap_or("理由なし")
                )),
                Ok(r) => {
                    if !r.reserved {
                        self.lost.store(true, Ordering::SeqCst);
                        Some(format!("{ip}：移動の予約がありません"))
                    } else if r.revision != Some(self.config.revision) {
                        Some(format!("{ip}：確定した変更の番号が違います"))
                    } else if let Some(e) = r.error {
                        Some(format!("{ip}：使用中かを確認できません（{e}）"))
                    } else {
                        r.in_use.then(|| format!("{ip}：使用中です"))
                    }
                }
            };
            problems.extend(problem);
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("\n"))
        }
    }
}

impl Drop for MoveLease {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(t) = self.keeper.take() {
            let _ = t.join();
        }
        let release = ReservationRef { reservation_id: self.id.clone() };
        let m = &self.membership;
        parallel(&self.targets, |ip| m.release(self.self_ip, ip, &release));
    }
}
