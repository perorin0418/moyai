//! join する PC の手順（常駐プロセスが行う）。POL-0008-JOIN-LISTEN
use super::ports::DaemonOp;
use super::protocol::*;
use super::Membership;
use crate::membership::domain::*;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// join の結果。コマンドに返す
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JoinReport {
    pub success: bool,
    pub lines: Vec<String>,
}

impl JoinReport {
    fn fail(lines: Vec<String>) -> Self {
        JoinReport { success: false, lines }
    }
    fn failed(line: impl Into<String>) -> Self {
        Self::fail(vec![line.into()])
    }
}

const ADD_AGAIN: &str =
    "この PC は参加済みとして載っています。ほかの PC の Web 画面で削除して、参加待ちとして追加し直してください";
const ALREADY_REMOVED: &str = "この PC は既にほかの PC で削除されています。ほかの PC の Web 画面で参加待ちとして追加し、もう一度 sudo moyai join を実行してください";

impl Membership {
    pub fn join(&self, peer: Ipv4Addr, self_ip: Option<Ipv4Addr>) -> JoinReport {
        let node = self.load();
        if node.join.is_some() {
            return JoinReport::failed("ほかの join の途中です。少し待ってから moyai status で確認してください");
        }
        // INV-0018-JOIN-NOT-IDLE
        if node.participating() {
            return JoinReport::failed("この PC は既に参加済みです（moyai status で確認できます）");
        }
        let query = ConfigQuery { format: self.format, pool_id: None };
        let reply = match self.peers.config(self_ip, peer, &query) {
            Ok(r) => r,
            Err(e) => return JoinReport::failed(format!("{peer} に接続できません（{e}）")),
        };
        let (Some(config), Some(pool_id), true) = (reply.config, reply.pool_id, reply.ok) else {
            return JoinReport::failed(match reply.refusal {
                Some(Refusal::NotMember) => format!(
                    "{peer} の設定にこの PC（{}）がありません。ほかの PC の Web 画面で、この PC を参加待ちとして追加してください",
                    reply.requester
                ),
                Some(Refusal::FormatMismatch) => {
                    format!("{peer} と形式番号が違います。全 PC の moyai のバージョンを一致させてください")
                }
                other => format!(
                    "{peer} から設定を取得できません（{}）",
                    other.map(Refusal::label).unwrap_or("理由なし")
                ),
            });
        };
        let self_ip = self_ip.unwrap_or(reply.requester);
        let context = JoinContext {
            peer,
            self_ip,
            pool_id: pool_id.clone(),
            port_added: false,
            fetched: config.clone(),
            pending: None,
            reservation: None,
        };
        if !reply.pending {
            // state.toml を失った PC か、識別子の違う記録を持つ PC は、同じ PC かを確認できない
            if !node.left || node.pool_id != Some(pool_id) {
                return JoinReport::failed(ADD_AGAIN);
            }
            return self.rejoin(context);
        }
        // 変更を頼む前に 8740 番を開けて、予約と配布を受けられるようにする
        let port_added = match self.apply.open_join_port(&config) {
            Ok(added) => added,
            Err(e) => return JoinReport::failed(e),
        };
        let context = JoinContext { port_added, ..context };
        let started = self.update(|n| n.request_join(context).err().map(|e| e.0));
        if let Err(e) = started.and_then(|e| e.map_or(Ok(()), Err)) {
            return JoinReport::failed(e);
        }
        let answer = self.peers.join(Some(self_ip), peer, &JoinRequest { format: self.format });
        let lines = match &answer {
            Ok(a) => a.lines.clone(),
            Err(e) => vec![format!("{peer} から結果を受け取れません（{e}）")],
        };
        let distributed = self.load().join.as_ref().is_some_and(|j| j.pending.is_some());
        if matches!(&answer, Ok(a) if !a.confirmed) && !distributed {
            self.abandon_join();
        } else {
            self.recover_join();
        }
        if self.load().participating() {
            let mut lines = vec![format!("参加しました（この PC：{self_ip}）")];
            if answer.map(|a| !a.confirmed).unwrap_or(false) {
                lines.push("ほかの PC の確定した設定に合わせました".into());
            }
            JoinReport { success: true, lines }
        } else {
            JoinReport::fail(lines)
        }
    }

    /// 参加せずに終える：置いたものと追加した許可を取り除き、始める前の状態に戻す
    fn abandon_join(&self) {
        let node = self.load();
        let Some(join) = node.join.clone() else { return };
        if join.pending.is_some() {
            if let Err(e) = self.remove_placed() {
                self.out.error(&e);
            }
        }
        if join.port_added {
            if let Err(e) = self.apply.close_join_port(&join.fetched) {
                self.out.error(&e);
            }
        }
        let left = node.left;
        let distributed = join.pending.is_some();
        let _ = self.update(|n| {
            let _ = match (distributed, left) {
                (false, false) => n.join_rejected(),
                (false, true) => n.join_rejected_left(),
                (true, false) => n.join_rolled_back(),
                (true, true) => n.join_rolled_back_left(),
            };
        });
    }

    /// 確定もロールバックも受けなかった join：番号を問い合わせて、確定するか取り除くかを決める
    pub fn recover_join(&self) {
        let Ok(_applying) = self.repo.apply_lock() else { return };
        let node = self.load();
        let Some(join) = node.join.clone() else { return };
        let mut others = vec![join.peer];
        others.extend(join.fetched.joined().filter(|ip| *ip != join.self_ip && *ip != join.peer));
        let replies = self.query_all(&node, &others, true);
        let best = replies
            .iter()
            .filter_map(|(ip, r)| r.as_ref().filter(|r| r.ok).and_then(|r| r.revision.map(|v| (v, *ip))))
            .max();
        let config = best.and_then(|(_, ip)| self.fetch(join.self_ip, ip, &join.pool_id));
        match config {
            Some(config) if config.is_joined(join.self_ip) => {
                if join.pending.as_ref() != Some(&config) {
                    if let Err(e) = self.apply.apply(&config, join.self_ip) {
                        // 次の定期の処理か再起動でやり直す
                        self.out.error(&e);
                        return;
                    }
                }
                let saved = config.clone();
                let _ = self.update(|n| {
                    if n.join.as_ref().is_some_and(|j| j.pending.is_none()) {
                        let _ = n.join_distribution(saved.clone());
                    }
                    let _ = n.join_confirmed(saved);
                });
                self.write_file(&config, node.confirmed.as_ref());
                if let Err(e) = self.apply.daemon(DaemonOp::EnableNow) {
                    self.out.error(&e);
                }
            }
            _ => self.abandon_join(),
        }
    }

    /// 参加中に uninstall した PC が、ほかの PC でまだ参加済みなら戻る
    fn rejoin(&self, join: JoinContext) -> JoinReport {
        let (peer, self_ip, pool_id, fetched) =
            (join.peer, join.self_ip, join.pool_id.clone(), join.fetched.clone());
        let started = self.update(|n| n.request_join(join).err().map(|e| e.0));
        if let Err(e) = started.and_then(|e| e.map_or(Ok(()), Err)) {
            return JoinReport::failed(e);
        }
        let fail = |lines: Vec<String>| {
            let _ = self.update(|n| {
                let _ = n.join_rejected_left();
            });
            JoinReport::fail(lines)
        };
        let mut others = vec![peer];
        others.extend(fetched.joined().filter(|ip| *ip != self_ip && *ip != peer));
        let node = self.load();
        let replies = self.query_all(&node, &others, true);
        // 同じ識別子の PC の答えだけを比較する
        let answers: Vec<(ConfigRevision, bool, Ipv4Addr)> = replies
            .iter()
            .filter_map(|(ip, r)| {
                let r = r.as_ref().filter(|r| r.ok || r.refusal == Some(Refusal::NotMember))?;
                Some((r.revision?, !r.ok, *ip))
            })
            .collect();
        // 同じ番号なら「参加済みでない」の答えを優先する
        let Some(&(_, refused, best)) = answers.iter().max() else {
            let silent: Vec<String> =
                replies.iter().filter(|(_, r)| r.is_none()).map(|(ip, _)| format!("{ip} が応答しません")).collect();
            let mut lines = vec!["確定した変更の番号を確認できないので、参加しませんでした".to_string()];
            lines.extend(silent);
            return fail(lines);
        };
        if refused {
            return fail(vec![ALREADY_REMOVED.into()]);
        }
        let Some(config) = self.fetch(self_ip, best, &pool_id) else {
            return fail(vec![format!("{best} から設定を取得できません")]);
        };
        if !config.is_joined(self_ip) {
            return fail(vec![ALREADY_REMOVED.into()]);
        }
        let Ok(_applying) = self.repo.apply_lock() else { return fail(vec!["ロックを取れません".into()]) };
        if let Err(e) = self.apply.apply(&config, self_ip) {
            if let Err(e) = self.remove_placed() {
                self.out.error(&e);
            }
            return fail(vec![e]);
        }
        let saved = config.clone();
        let _ = self.update(|n| {
            let _ = n.join_existing_member(saved);
        });
        self.write_file(&config, node.confirmed.as_ref());
        if let Err(e) = self.apply.daemon(DaemonOp::EnableNow) {
            return JoinReport::failed(e);
        }
        JoinReport { success: true, lines: vec![format!("参加済みに戻りました（この PC：{self_ip}）")] }
    }
}
