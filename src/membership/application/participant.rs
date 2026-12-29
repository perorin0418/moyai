//! ほかの PC（と始めた PC 自身）からの依頼を受ける処理
use super::change::ChangeOutcome;
use super::ports::DaemonOp;
use super::protocol::*;
use super::Membership;
use crate::membership::domain::*;
use std::net::Ipv4Addr;

impl Membership {
    fn now_ms(&self) -> u64 {
        self.clock.now().as_millis() as u64
    }

    /// INV-0001・0003・0004・0007・0016
    pub fn handle_reserve(&self, from: Ipv4Addr, req: &Reserve) -> Ack {
        let now = self.clock.now();
        let reservation =
            Reservation { id: req.reservation_id.clone(), from, touched_ms: self.now_ms(), moving: req.moving };
        let format = self.format;
        self.update(|n| {
            let revision = n.confirmed.as_ref().map(|c| c.revision);
            if let Some(join) = &mut n.join {
                // join を頼んだ PC は、相手の PC からだけ受ける。変更の番号は照合しない
                if from != join.peer {
                    return Some(Ack::refuse(Refusal::NotParticipating, revision));
                }
                if req.format != format {
                    return Some(Ack::refuse(Refusal::FormatMismatch, None));
                }
                if req.pool_id != join.pool_id {
                    return Some(Ack::refuse(Refusal::PoolMismatch, None));
                }
                if join.reservation.as_ref().is_some_and(|r| !r.expired(now)) {
                    return Some(Ack::refuse(Refusal::Busy, None));
                }
                join.reservation = Some(reservation);
                return Some(Ack::ok());
            }
            if let Some(refused) = gate(n, from, req.format, format, &req.pool_id, false) {
                return Some(Ack::refuse(refused, revision));
            }
            if n.state() == NodeConfigState::Reserved && n.reservation.as_ref().is_some_and(|r| r.expired(now)) {
                let _ = n.release_reservation();
            }
            if n.state() != NodeConfigState::Idle {
                let moving = n.reservation.as_ref().is_some_and(|r| r.moving);
                let refusal = if moving { Refusal::Moving } else { Refusal::Busy };
                return Some(Ack::refuse(refusal, revision));
            }
            if revision != Some(req.revision) {
                return Some(Ack::refuse(Refusal::RevisionMismatch, revision));
            }
            match n.accept_reservation(reservation) {
                Ok(()) => Some(Ack { revision, ..Ack::ok() }),
                Err(e) => Some(Ack::failed(e.0)),
            }
        })
        .unwrap_or_else(|e| Some(Ack::failed(e)))
        .unwrap_or_default()
    }

    /// 予約の識別子と送り元が合うときだけ f を実行する
    fn with_reservation(&self, from: Ipv4Addr, id: &str, f: impl FnOnce(&mut NodeConfig)) -> Ack {
        let matched = self.update(|n| {
            let held = match &n.join {
                Some(j) => j.reservation.as_ref(),
                None => n.reservation.as_ref(),
            };
            if !held.is_some_and(|r| r.id == id && r.from == from) {
                return false;
            }
            f(n);
            true
        });
        match matched {
            Ok(true) => Ack::ok(),
            Ok(false) => Ack::failed("予約がありません（期限が切れた可能性があります）"),
            Err(e) => Ack::failed(e),
        }
    }

    pub fn handle_extend(&self, from: Ipv4Addr, req: &ReservationRef) -> Ack {
        let now = self.now_ms();
        // 期限が切れた移動の予約は、延長で復活させない（実行する PC がサスペンドした場合など）
        let node = self.load();
        let expired = node.reservation.as_ref().is_some_and(|r| {
            r.moving && r.id == req.reservation_id && r.expired(self.clock.now())
        });
        if expired {
            return Ack::refuse(Refusal::Busy, node.confirmed.as_ref().map(|c| c.revision));
        }
        self.with_reservation(from, &req.reservation_id, |n| {
            let held = match &mut n.join {
                Some(j) => j.reservation.as_mut(),
                None => n.reservation.as_mut(),
            };
            if let Some(r) = held {
                r.touched_ms = now;
            }
        })
    }

    pub fn handle_release(&self, from: Ipv4Addr, req: &ReservationRef) -> Ack {
        self.with_reservation(from, &req.reservation_id, |n| match &mut n.join {
            Some(j) => j.reservation = None,
            None => {
                let _ = n.release_reservation();
            }
        })
    }

    pub fn handle_distribute(&self, from: Ipv4Addr, req: &Distribute) -> Ack {
        let _applying = match self.repo.apply_lock() {
            Ok(g) => g,
            Err(e) => return Ack::failed(e),
        };
        if req.format != self.format {
            return Ack::refuse(Refusal::FormatMismatch, None);
        }
        let node = self.load();
        let joining = node.join.is_some();
        let Some(self_ip) = node.join.as_ref().map(|j| j.self_ip).or(node.self_ip) else {
            return Ack::refuse(Refusal::NotParticipating, None);
        };
        let pool = node.join.as_ref().map(|j| &j.pool_id).or(node.pool_id.as_ref());
        if pool != Some(&req.pool_id) {
            return Ack::refuse(Refusal::PoolMismatch, None);
        }
        let now = self.now_ms();
        let mut accepted = Ok(());
        let held = self.with_reservation(from, &req.reservation_id, |n| {
            if let Some(r) = match &mut n.join {
                Some(j) => j.reservation.as_mut(),
                None => n.reservation.as_mut(),
            } {
                r.touched_ms = now;
            }
            if req.rollback {
                return;
            }
            accepted = if joining {
                n.join_distribution(req.config.clone())
            } else {
                n.receive_distribution(req.config.clone())
            };
        });
        if !held.ok {
            return held;
        }
        if let Err(e) = accepted {
            return Ack::failed(e.0);
        }
        if req.rollback && joining {
            // join を頼んだ PC の後片付けは、番号を問い合わせて決める（recover_join）
            return Ack::ok();
        }
        let applied = self.apply.apply(&req.config, self_ip);
        if let Ok(lines) = &applied {
            lines.iter().for_each(|l| self.out.info(l));
        }
        if req.rollback {
            let previous = node.confirmed.clone();
            let config = applied.is_ok().then(|| req.config.clone());
            let saved = self.update(|n| n.roll_back(config).map(|_| ()).err());
            if let Err(e) = saved {
                return Ack::failed(e);
            }
            if applied.is_ok() {
                self.write_file(&req.config, previous.as_ref());
            }
        }
        match applied {
            Ok(_) => Ack::ok(),
            Err(e) => {
                self.out.error(&e);
                Ack::failed(e)
            }
        }
    }

    pub(crate) fn write_file(&self, config: &PoolConfig, previous: Option<&PoolConfig>) {
        if let Err(e) = self.repo.write_config_file(config, previous, self.clock.local()) {
            self.out.error(&e);
        }
    }

    pub fn handle_confirm(&self, from: Ipv4Addr, req: &Confirm) -> Ack {
        let previous = self.load().confirmed;
        let mut joined = false;
        let mut confirmed: Option<PoolConfig> = None;
        let mut failure = None;
        let ack = self.with_reservation(from, &req.reservation_id, |n| {
            let result = if let Some(config) = n.join.as_ref().and_then(|j| j.pending.clone()) {
                joined = true;
                n.join_confirmed(config)
            } else {
                n.confirm()
            };
            match result {
                Ok(_event) => {
                    n.result = Some(req.result.clone());
                    n.notice = None;
                    confirmed = n.confirmed.clone();
                }
                Err(e) => failure = Some(e.0),
            }
        });
        if let Some(e) = failure {
            return Ack::failed(e);
        }
        if let Some(config) = &confirmed {
            self.write_file(config, previous.as_ref());
            if joined {
                if let Err(e) = self.apply.daemon(DaemonOp::EnableNow) {
                    self.out.error(&e);
                }
            }
        }
        ack
    }

    pub fn handle_result(&self, from: Ipv4Addr, req: &ResultNotice) -> Ack {
        let format = self.format;
        self.update(|n| match gate(n, from, format, format, &req.pool_id, false) {
            Some(r) => Some(Ack::refuse(r, None)),
            None => {
                n.result = Some(req.result.clone().keeping_failure(n.result.as_ref()));
                Some(Ack::ok())
            }
        })
        .unwrap_or_else(|e| Some(Ack::failed(e)))
        .unwrap_or_default()
    }

    pub fn handle_status(&self, from: Ipv4Addr, req: &StatusQuery) -> StatusReply {
        let node = self.load();
        let mut reply = StatusReply {
            format: self.format.0,
            revision: node.confirmed.as_ref().map(|c| c.revision),
            version: env!("CARGO_PKG_VERSION").into(),
            ..Default::default()
        };
        reply.refusal = gate(&node, from, req.format, self.format, &req.pool_id, req.joining);
        if reply.refusal.is_none() {
            reply.ok = true;
            if let (Some(c), Some(ip)) = (&node.confirmed, node.self_ip) {
                if let Some((capacity, free)) = self.disks.capacity(c, ip) {
                    reply.capacity = Some(capacity);
                    reply.free = Some(free);
                }
            }
        }
        reply
    }

    /// POL-0009-IN-USE-PORT
    pub fn handle_in_use(&self, from: Ipv4Addr, req: &InUseQuery) -> InUseReply {
        let node = self.load();
        let mut reply = InUseReply {
            revision: node.confirmed.as_ref().map(|c| c.revision),
            ..Default::default()
        };
        reply.refusal = gate(&node, from, req.format, self.format, &req.pool_id, false);
        let (None, Some(config), Some(self_ip)) = (reply.refusal, &node.confirmed, node.self_ip) else {
            return reply;
        };
        reply.ok = true;
        match self.in_use.check(config, self_ip, &req.project, &req.move_id, req.renamed) {
            Ok(used) => reply.in_use = used,
            Err(e) => reply.error = Some(e),
        }
        // 調べるのに時間がかかるので、予約は調べた後の状態を返す
        let now = self.clock.now();
        reply.reserved = self.load().reservation.as_ref().is_some_and(|r| {
            r.id == req.reservation_id && r.from == from && !r.expired(now)
        });
        reply
    }

    /// 同期と join の設定の取得
    pub fn handle_config(&self, from: Ipv4Addr, req: &ConfigQuery) -> ConfigReply {
        let node = self.load();
        let mut reply =
            ConfigReply { ok: false, refusal: None, config: None, pool_id: None, pending: false, requester: from };
        let Some(config) = node.confirmed.as_ref().filter(|_| node.participating()) else {
            reply.refusal = Some(Refusal::NotParticipating);
            return reply;
        };
        if req.format != self.format {
            reply.refusal = Some(Refusal::FormatMismatch);
        } else if req.pool_id.is_some() && req.pool_id != node.pool_id {
            reply.refusal = Some(Refusal::PoolMismatch);
        } else if config.member(from).is_none() {
            reply.refusal = Some(Refusal::NotMember);
        } else {
            reply.ok = true;
            reply.pending = config.is_pending(from);
            reply.config = Some(config.clone());
            reply.pool_id = node.pool_id.clone();
        }
        reply
    }

    /// 参加待ちの PC から、参加済みにする変更の依頼を受ける（この PC が始めた PC になる）
    pub fn handle_join(&self, from: Ipv4Addr, req: &JoinRequest) -> JoinReply {
        let node = self.load();
        let refused = |line: &str| JoinReply { confirmed: false, lines: vec![line.to_string()] };
        if req.format != self.format {
            return refused("形式番号が違います。全 PC の moyai のバージョンを一致させてください");
        }
        if !node.participating() {
            return refused("相手の PC は参加していません");
        }
        if !node.confirmed.as_ref().is_some_and(|c| c.is_pending(from)) {
            return refused("この PC は参加待ちではありません。Web 画面で参加待ちとして追加してください");
        }
        match self.change(Change::Join { ip: from }, None) {
            ChangeOutcome::Confirmed(r) => JoinReply { confirmed: true, lines: r.lines() },
            ChangeOutcome::Rejected(p) | ChangeOutcome::RolledBack(p) => {
                JoinReply { confirmed: false, lines: p.lines() }
            }
        }
    }

    /// 削除の通知
    pub fn handle_removed(&self, from: Ipv4Addr, req: &Removed) -> Ack {
        let _applying = match self.repo.apply_lock() {
            Ok(g) => g,
            Err(e) => return Ack::failed(e),
        };
        let node = self.load();
        if let Some(r) = gate(&node, from, self.format, self.format, &req.pool_id, false) {
            return Ack::refuse(r, None);
        }
        let newer = node.confirmed.as_ref().is_some_and(|c| req.config.revision > c.revision);
        if !newer || !node.self_ip.is_some_and(|ip| req.config.role_of(ip) == Role::NotMember) {
            return Ack::failed("削除の通知の内容が合いません");
        }
        match self.leave(Some(req.config.clone())) {
            Ok(()) => Ack::ok(),
            Err(e) => Ack::failed(e),
        }
    }
}

/// 相手を受け付けるかの共通の検査。拒むなら理由を返す
fn gate(
    n: &NodeConfig,
    from: Ipv4Addr,
    format: FormatNumber,
    own_format: FormatNumber,
    pool_id: &PoolId,
    joining: bool,
) -> Option<Refusal> {
    let Some(config) = n.confirmed.as_ref().filter(|_| n.participating()) else {
        return Some(Refusal::NotParticipating);
    };
    if format != own_format {
        Some(Refusal::FormatMismatch)
    } else if n.pool_id.as_ref() != Some(pool_id) {
        Some(Refusal::PoolMismatch)
    } else if !(config.is_joined(from) || (joining && config.is_pending(from)) || n.self_ip == Some(from)) {
        Some(Refusal::NotMember)
    } else {
        None
    }
}
