//! FEAT-0005-SYNC：食い違った PC を自動で一致させる
mod support;
use moyai::membership::domain::*;
use std::time::Duration;
use support::*;

fn newer(revision: u64) -> PoolConfig {
    let mut c = three(revision);
    c.min_free = MinFree::parse("20G").unwrap();
    c
}

fn behind_c() -> (World, Node, Node, Node) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&newer(5));
    let b = w.node(B);
    b.set_member(&newer(5));
    let c = w.node(C);
    c.set_member(&three(3));
    (w, a, b, c)
}

/// 常駐プロセスを 5 秒進める
fn advance(w: &World, n: &Node) {
    w.clock.advance(Duration::from_secs(5));
    n.app.membership.tick();
}

fn units(n: &Node) -> Vec<String> {
    n.fs.list("/etc/systemd/system").into_iter().filter(|x| x.ends_with(".mount")).collect()
}

#[test]
fn ac_0005_01_sync() {
    let (w, a, b, c) = behind_c();
    advance(&w, &c);
    println!("実際: C の番号={}", c.revision());
    assert_eq!(c.confirmed(), a.confirmed());
    for n in [&a, &b, &c] {
        let result = n.state().result.unwrap();
        println!("実際: {} の結果={:?}", n.ip, result.lines());
        assert_eq!(result.kind, ChangeKind::AutoSynced);
        assert_eq!(result.synced, [ip(C)]);
    }
}

#[test]
fn ac_0005_02_retry() {
    let (w, _a, _b, c) = behind_c();
    c.runner.rule_times("exportfs -ra", Behavior::Fail("failed"), 1);
    advance(&w, &c);
    let first = c.revision();
    advance(&w, &c);
    println!("実際: 1 回目の後={first}、2 回目の後={}", c.revision());
    assert_eq!((first, c.revision()), (3, 5));
}

#[test]
fn ac_0005_03_reserved_no_sync() {
    let (w, _a, _b, c) = behind_c();
    c.update(|n| {
        n.reservation = Some(Reservation { id: "r".into(), from: ip(A), touched_ms: w.clock.start_ms + 5_000, moving: false })
    });
    advance(&w, &c);
    println!("実際: 問い合わせ={}、番号={}", w.net.count("/peer/status"), c.revision());
    assert_eq!(w.net.count("/peer/status"), 0);
    assert_eq!(c.revision(), 3);
}

fn join_guide(n: &Node) -> String {
    n.out.clear();
    n.command(&["status"]);
    n.out.text()
}

#[test]
fn ac_0005_04_removed_while_down() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&config(6, &[(A, true, true)]));
    let old = config(4, &[(A, true, true), (B, true, true), (C, true, true)]);
    let others = w.cluster(&[B, C], &old);
    for n in &others {
        n.apply(&old).unwrap();
    }
    for n in &others {
        advance(&w, n);
    }
    for n in &others {
        println!("実際: {} の状態={:?}、ユニット={:?}", n.ip, n.state().state(), units(n));
        assert_eq!(n.state().state(), NodeConfigState::Left);
        assert!(units(n).is_empty());
        assert!(n.read("/etc/exports.d/moyai.exports").is_none());
        let text = join_guide(n);
        assert!(text.contains("参加待ちとして追加") && text.contains("moyai join"));
    }
}

#[test]
fn ac_0005_05_not_counted() {
    let w = World::new();
    let all = config(5, &[(A, true, true), (B, true, true), (C, true, true), (D, true, true)]);
    let b = w.node(B);
    b.set_member(&all);
    // C は番号 4 で B を知らない、D は leave している。A は応答しない
    let c = w.node(C);
    c.set_member(&config(4, &[(C, true, true), (D, true, true)]));
    let d = w.node(D);
    d.set_left(&all);
    advance(&w, &b);
    println!("実際: B の状態={:?}、番号={}、コマンド={:?}", b.state().state(), b.revision(), b.runner.lines());
    assert_eq!(b.state().state(), NodeConfigState::Idle);
    assert_eq!(b.confirmed(), all);
    assert!(b.runner.lines().is_empty());
}

#[test]
fn ac_0005_06_rejoined_pending() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&config(6, &[(A, true, true), (B, true, false)]));
    let x = w.node(B);
    x.set_member(&two(4));
    x.apply(&two(4)).unwrap();
    advance(&w, &x);
    println!("実際: X の状態={:?}", x.state().state());
    assert_eq!(x.state().state(), NodeConfigState::Left);
    assert!(units(&x).is_empty());
    assert!(join_guide(&x).contains("moyai join"));
}

#[test]
fn ac_0005_07_format() {
    let w = World::new();
    let a = w.node_with_format(A, 2);
    a.set_member(&two(5));
    let c = w.node(B);
    c.set_member(&two(4));
    c.apply(&two(4)).unwrap();
    let before = units(&c);
    advance(&w, &c);
    let text = join_guide(&c);
    assert_eq!(units(&c), before);
    assert_eq!(c.state().state(), NodeConfigState::Idle);
    assert!(text.contains("moyai のバージョンを全 PC で一致させてください"));
}

/// B が番号 5 の確定していない設定を持つ
fn pending_b(a_revision: u64) -> (World, Node, Node) {
    let w = World::new();
    let a = w.node(A);
    let mut new = two(5);
    new.min_free = MinFree::parse("20G").unwrap();
    a.set_member(&if a_revision == 5 { new.clone() } else { two(a_revision) });
    let b = w.node(B);
    b.set_member(&two(4));
    let started = w.clock.start_ms;
    b.update(|n| {
        n.reservation = Some(Reservation { id: "r".into(), from: ip(C), touched_ms: started, moving: false });
        n.pending = Some(new.clone());
    });
    (w, a, b)
}

#[test]
fn ac_0005_08_recover_higher() {
    let (w, _a, b) = pending_b(5);
    b.app.membership.tick();
    assert!(b.state().pending.is_some(), "予約が切れる前は待つ");
    w.clock.advance(Duration::from_secs(60));
    b.app.membership.tick();
    println!("実際: 番号={}、確定していない設定={:?}", b.revision(), b.state().pending);
    assert_eq!(b.revision(), 5);
    assert!(b.state().pending.is_none());
}

#[test]
fn ac_0005_09_recover_restore() {
    let (w, _a, b) = pending_b(4);
    w.clock.advance(Duration::from_secs(60));
    b.app.membership.tick();
    let unit = b.unit("mnt-pool.mount").unwrap();
    println!("実際: 番号={}、確定していない設定={:?}、ユニット={unit:?}", b.revision(), b.state().pending);
    assert_eq!(b.confirmed(), two(4));
    assert!(b.state().pending.is_none());
    assert!(unit.contains("minfreespace=10G"));
}

#[test]
fn ac_0005_10_startup() {
    let w = World::new();
    let b = w.node(B);
    b.set_member(&two(4));
    let mut new = two(5);
    new.min_free = MinFree::parse("20G").unwrap();
    b.update(|n| n.pending = Some(new.clone()));
    b.moyai_toml("lan_range = \"192.168.1.0/24\"\nmin_free = \"99G\"\nstorage = [\"192.168.1.11\"]\n");
    b.app.membership.startup();
    let unit = b.unit("mnt-pool.mount").unwrap();
    println!("実際: ユニット={unit:?}");
    assert!(unit.contains("minfreespace=10G"));
    assert!(!unit.contains("20G") && !unit.contains("99G"));
}

#[test]
fn ac_0005_11_startup_left() {
    let w = World::new();
    let b = w.node(B);
    b.set_left(&two(4));
    b.app.membership.startup();
    println!("実際: コマンド={:?}、ユニット={:?}", b.runner.lines(), units(&b));
    assert!(b.runner.lines().is_empty());
    assert!(units(&b).is_empty());
}

#[test]
fn ac_0005_01_failure_result_kept() {
    let (w, a, _b, c) = behind_c();
    let mut failed = ChangeResult::new(ChangeKind::RolledBack, ConfigRevision(5));
    failed.reasons = vec!["192.168.1.12：boom".into()];
    failed.diverged = vec![ip(C)];
    a.update(|n| n.result = Some(failed.clone()));
    c.update(|n| n.result = Some(failed.clone()));
    let before = c.app.membership.sync_state();
    println!("実際: 遅れている C から見た状態={:?}", before.members);
    assert_eq!(before.state_of(ip(C)), MemberState::Diverged);
    assert_eq!(before.state_of(ip(A)), MemberState::Matching);
    assert_eq!(a.app.membership.sync_state().state_of(ip(C)), MemberState::Diverged);
    advance(&w, &c);
    for n in [&a, &c] {
        let result = n.state().result.unwrap();
        println!("実際: {} の結果={:?}", n.ip, result.lines());
        assert_eq!(result.kind, ChangeKind::RolledBack);
        assert_eq!(result.reasons, failed.reasons);
        assert_eq!(result.synced, [ip(C)]);
    }
    assert_eq!(c.app.membership.sync_state().state_of(ip(C)), MemberState::Matching);
}

#[test]
fn ac_0005_09_restore_retried() {
    let (w, _a, b) = pending_b(4);
    b.runner.rule_times("exportfs -ra", Behavior::Fail("boom"), 1);
    w.clock.advance(Duration::from_secs(60));
    b.app.membership.tick();
    assert!(b.state().pending.is_none());
    assert_eq!(b.app.membership.sync_state().state_of(ip(B)), MemberState::Diverged);
    b.runner.clear_calls();
    b.app.membership.tick();
    println!("実際: コマンド={:?}", b.runner.lines());
    assert!(b.runner.ran("exportfs -ra"));
    assert!(!b.state().restore);
    assert_eq!(b.app.membership.sync_state().state_of(ip(B)), MemberState::Matching);
}
