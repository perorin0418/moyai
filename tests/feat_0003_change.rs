//! FEAT-0003-CHANGE：設定を変えて全 PC に反映する
mod support;
use moyai::membership::application::protocol::Reserve;
use moyai::membership::domain::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::*;

const B_UNIT: &str = "mnt-branches-192.168.1.11.mount";
const MINFREE: &str = "/settings";

struct Cluster {
    w: World,
    a: Node,
    b: Node,
    c: Node,
}

/// 参加済みの PC A・B・C（確定した変更の番号 3）
fn cluster() -> Cluster {
    let w = World::new();
    let mut n = w.cluster(&[A, B, C], &three(3)).into_iter();
    let (a, b, c) = (n.next().unwrap(), n.next().unwrap(), n.next().unwrap());
    Cluster { w, a, b, c }
}

impl Cluster {
    fn revisions(&self) -> (u64, u64, u64) {
        let r = (self.a.revision(), self.b.revision(), self.c.revision());
        println!("実際: 確定した変更の番号 A・B・C={r:?}");
        r
    }
    fn settings(&self) -> [PoolConfig; 3] {
        [self.a.confirmed(), self.b.confirmed(), self.c.confirmed()]
    }
}

fn shown(html: &str) -> String {
    let b = banner(html);
    println!("実際: 画面の上の表示={b}");
    b
}

#[test]
fn ac_0003_01_distribute() {
    let s = cluster();
    let html = s.a.set_min_free_20g();
    assert_eq!(s.revisions(), (4, 4, 4));
    for c in s.settings() {
        assert_eq!(c.min_free.to_string(), "20G");
    }
    assert!(shown(&html).contains("変更が確定しました"));
}

#[test]
fn ac_0003_02_reject_silent() {
    let s = cluster();
    s.w.net.set_down(C, true);
    let html = s.a.set_min_free_20g();
    assert_eq!((s.a.revision(), s.b.revision()), (3, 3));
    let b = shown(&html);
    assert!(b.contains("192.168.1.12 が応答しないため、変更しませんでした"));
    assert!(b.contains("起動してから"));
    println!("実際: 配布の回数={}", s.w.net.count("/peer/distribute"));
    assert_eq!(s.w.net.count("/peer/distribute"), 0);
}

fn hold_reservation(s: &Cluster, on: &Node) {
    let ack = on.app.membership.handle_reserve(
        s.c.ip,
        &Reserve {
            pool_id: PoolId(POOL.into()),
            format: FORMAT_NUMBER,
            revision: ConfigRevision(3),
            reservation_id: "other".into(),
            moving: false,
        },
    );
    assert!(ack.ok);
}

#[test]
fn ac_0003_03_reserved() {
    let s = cluster();
    hold_reservation(&s, &s.b);
    s.a.moyai_toml("lan_range = \"192.168.1.0/24\"\nrevision = 3\ndisk_dir = \"/srv/pool\"\nmin_free = \"20G\"\nstorage = [\"192.168.1.10\", \"192.168.1.11\", \"192.168.1.12\"]\n");
    let code = s.a.command(&["apply"]);
    assert_eq!(code, 1);
    assert!(s.a.out.text().contains("192.168.1.11 はほかの変更の途中です"));
    assert_eq!(s.revisions(), (3, 3, 3));
}

#[test]
fn ac_0003_04_rollback() {
    let s = cluster();
    s.c.runner.rule_times("exportfs -ra", Behavior::Fail("failed"), 1);
    let html = s.a.set_min_free_20g();
    assert_eq!(s.revisions(), (5, 5, 5));
    for c in s.settings() {
        assert_eq!(c.min_free.to_string(), "10G");
    }
    let result = s.a.state().result.unwrap();
    println!("実際: 変更の結果={:?}", result.lines());
    assert_eq!(result.kind, ChangeKind::RolledBack);
    assert_eq!(result.rolled_back, [ip(C)]);
    assert_eq!(s.b.state().result, Some(result));
    let b = shown(&html);
    assert!(b.contains("ロールバックした") && b.contains("192.168.1.12"));
    assert!(s.a.get("/").contains("ロールバックした PC：192.168.1.12"));
}

#[test]
fn ac_0003_05_rollback_fail() {
    let s = cluster();
    s.c.runner.rule("exportfs -ra", Behavior::Fail("failed"));
    s.a.set_min_free_20g();
    assert_eq!(s.revisions(), (5, 5, 3));
    let result = s.a.state().result.unwrap();
    println!("実際: 変更の結果={:?}", result.lines());
    assert_eq!(result.diverged, [ip(C)]);
    assert!(result.lines().iter().any(|l| l.contains("食い違っている") && l.contains(C)));
}

#[test]
fn ac_0003_06_stale() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(4));
    let html = nodes[0].post(MINFREE, &[("lan_range", "192.168.1.0%2F24"), ("min_free", "20G"), ("revision", "3")]);
    let b = shown(&html);
    assert!(b.contains("ほかの人が設定を変えました") && b.contains("開き直"));
    assert_eq!(w.net.count("/peer/reserve"), 0);
    assert_eq!(nodes[0].revision(), 4);
}

#[test]
fn ac_0003_07_self_removal() {
    let s = cluster();
    let html = s.a.post("/remove", &[("ip", A)]);
    assert!(shown(&html).contains("ほかの PC の Web 画面で削除してください"));
    assert_eq!(s.w.net.count("/peer/reserve"), 0);
    assert_eq!(s.revisions(), (3, 3, 3));
}

#[test]
fn ac_0003_08_lan() {
    let s = cluster();
    let html = s.a.post("/add", &[("ip", "10.0.0.5"), ("role", "storage")]);
    assert!(shown(&html).contains("10.0.0.5 は LAN の範囲 192.168.1.0/24 に入っていません"));
    assert_eq!(s.w.net.count("/peer/reserve"), 0);
}

#[test]
fn ac_0003_09_min_free() {
    let w = World::new();
    let b = w.node(B);
    b.set_member(&two(3));
    b.apply(&two(3)).unwrap();
    b.runner.clear_calls();
    let mut new = two(4);
    new.min_free = MinFree::parse("20G").unwrap();
    b.apply(&new).unwrap();
    let attr = b.host.xattr("user.mergerfs.minfreespace");
    let unit = b.unit("mnt-pool.mount").unwrap();
    println!("実際: コマンド={:?}、拡張属性={attr:?}、ユニット={unit:?}", b.runner.lines());
    assert!(!b.runner.lines().iter().any(|l| l.starts_with("umount") || l.contains("stop mnt-pool")));
    assert_eq!(attr.as_deref(), Some("20G"));
    let written = b.host.xattrs.lock().unwrap().iter().any(|x| x.0.ends_with("/mnt/pool/.mergerfs"));
    assert!(written);
    assert!(unit.contains("minfreespace=20G"));
}

#[test]
fn ac_0003_10_lan_range() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    a.apply(&two(3)).unwrap();
    let mut new = two(4);
    new.lan_range = LanRange::parse("192.168.0.0/16").unwrap();
    a.apply(&new).unwrap();
    let rules: Vec<String> = a.runner.state.lock().unwrap().rules_in_firewall.iter().cloned().collect();
    println!("実際: 規則={rules:?}");
    assert_eq!(rules.len(), 2);
    assert!(rules.iter().all(|r| r.contains("192.168.0.0/16")));
    assert!(rules.iter().any(|r| r.contains("nfs")) && rules.iter().any(|r| r.contains("8740")));
}

#[test]
fn ac_0003_11_origin() {
    let s = cluster();
    let body = "lan_range=192.168.1.0%2F24&min_free=20G&revision=3";
    let host = ("Host", "192.168.1.10:8740");
    for origin in [Some("http://evil.example"), Some("null"), None] {
        let mut headers = vec![host];
        headers.extend(origin.map(|o| ("Origin", o)));
        let (status, _) = s.a.request("POST", MINFREE, &headers, body);
        println!("実際: Origin={origin:?} 状態コード={status}");
        assert_eq!(status, 403);
    }
    assert_eq!(s.w.net.count("/peer/reserve"), 0);
    assert_eq!(s.a.revision(), 3);
    let (status, _) = s.a.request("POST", MINFREE, &[host, ("Origin", "http://192.168.1.10:8740")], body);
    println!("実際: 一致する Origin の状態コード={status}、番号={}", s.a.revision());
    assert_eq!((status, s.a.revision()), (200, 4));
}

#[test]
fn ac_0003_12_unapplied() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(3));
    let (a, b) = (&nodes[0], &nodes[1]);
    let edited = "lan_range = \"192.168.1.0/24\"\nrevision = 3\nmin_free = \"99G\"\nstorage = [\"192.168.1.10\", \"192.168.1.11\"]\n";
    a.moyai_toml(edited);
    b.set_min_free_20g();
    let backups: Vec<String> =
        a.fs.list("/etc/moyai").into_iter().filter(|n| n.starts_with("moyai.toml.unapplied-")).collect();
    let toml = a.read("/etc/moyai/moyai.toml").unwrap();
    println!("実際: 残したファイル={backups:?}、moyai.toml={toml:?}");
    assert_eq!(backups.len(), 1);
    let stamp = backups[0].trim_start_matches("moyai.toml.unapplied-");
    assert!(chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").is_ok());
    assert_eq!(a.read(&format!("/etc/moyai/{}", backups[0])).unwrap(), edited);
    assert!(toml.contains("20G") && !toml.contains("99G"));
}

fn add(node: &Node, address: &str, role: &str) -> String {
    node.post("/add", &[("ip", address), ("role", role)])
}

#[test]
fn ac_0003_13_add_pending() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(3));
    let html = add(&nodes[0], C, "client");
    shown(&html);
    println!("実際: 予約の送り先 B={}、C={}", w.net.sent(B, "/peer/reserve"), w.net.sent(C, "/peer/reserve"));
    assert_eq!((w.net.sent(B, "/peer/reserve"), w.net.sent(C, "/peer/reserve")), (1, 0));
    for n in &nodes {
        let m = *n.confirmed().member(ip(C)).unwrap();
        println!("実際: {m:?}");
        assert_eq!((m.role, m.joined, n.revision()), (Role::Client, false, 4));
    }
}

#[test]
fn ac_0003_14_pending_down() {
    let w = World::new();
    let c = config(3, &[(A, true, true), (B, true, true), (C, false, false)]);
    let nodes = w.cluster(&[A, B], &c);
    nodes[0].set_min_free_20g();
    println!("実際: 番号={}、C への送信={}", nodes[0].revision(), w.net.sent(C, "/peer/reserve"));
    assert_eq!(nodes[0].revision(), 4);
    assert_eq!(w.net.sent(C, "/peer/reserve") + w.net.sent(C, "/peer/distribute"), 0);
}

#[test]
fn ac_0003_15_web_scope() {
    let s = cluster();
    let html = s.a.get("/");
    let names: Vec<&str> = html.split("name=\"").skip(1).map(|p| p.split('"').next().unwrap()).collect();
    println!("実際: 入力欄の名前={names:?}");
    for name in &names {
        assert!(["viewport", "revision", "ip", "role", "lan_range", "min_free"].contains(name), "{name}");
    }
    // 役割の選択は、追加のフォームの 1 つだけ
    assert_eq!(names.iter().filter(|n| **n == "role").count(), 1);
    s.a.post(MINFREE, &[("lan_range", "192.168.1.0%2F24"), ("min_free", "20G"), ("disk_dir", "%2Ftmp%2Fx"), ("pool_dir", "%2Ftmp%2Fy")]);
    let c = s.a.confirmed();
    println!("実際: disk_dir={}、pool_dir={}", c.disk_dir, c.pool_dir);
    assert_eq!((c.disk_dir.as_str(), c.pool_dir.as_str(), c.revision.0), ("/srv/pool", "/mnt/pool", 4));
}

#[test]
fn ac_0003_16_extend() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(3));
    let (a, b) = (&nodes[0], &nodes[1]);
    b.runner.rule_times("exportfs -ra", Behavior::Slow(Duration::from_secs(70)), 1);
    let done = AtomicBool::new(false);
    let mut held = Vec::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            a.set_min_free_20g();
            done.store(true, Ordering::SeqCst);
        });
        w.clock.drive(Duration::from_secs(400), || {
            if w.clock.elapsed() > Duration::from_secs(1) && !done.load(Ordering::SeqCst) {
                b.app.membership.tick();
                held.push(b.state().reservation.is_some());
            }
            done.load(Ordering::SeqCst)
        });
    });
    let extends: Vec<u64> = w
        .net
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, to, p, _)| *to == b.ip && p == "/peer/extend")
        .map(|x| x.3.as_secs())
        .collect();
    println!("実際: 延長を送った時刻（秒）={extends:?}、番号={}", b.revision());
    assert!(extends.len() >= 3);
    assert!(extends.windows(2).all(|x| (19..=22).contains(&(x[1] - x[0]))));
    assert_eq!((a.revision(), b.revision()), (4, 4));
}

#[test]
fn ac_0003_17_release() {
    let s = cluster();
    let ack = s.c.app.membership.handle_reserve(
        ip(B),
        &Reserve { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, revision: ConfigRevision(3), reservation_id: "other".into(), moving: false },
    );
    assert!(ack.ok);
    let html = s.a.set_min_free_20g();
    assert!(shown(&html).contains("ほかの変更の途中"));
    let held = (s.a.state().reservation, s.b.state().reservation);
    println!("実際: A と B の予約={held:?}");
    assert_eq!(held, (None, None));
    let again = s.b.app.membership.handle_reserve(
        ip(B),
        &Reserve { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, revision: ConfigRevision(3), reservation_id: "next".into(), moving: false },
    );
    println!("実際: B が始めた変更の予約={}", again.ok);
    assert!(again.ok);
}

#[test]
fn ac_0003_18_screen_error() {
    let s = cluster();
    s.w.net.set_down(C, true);
    let html = s.a.set_min_free_20g();
    let b = shown(&html);
    assert!(b.contains("192.168.1.12 が応答しません"));
    assert!(b.contains("192.168.1.12 を起動してから、もう一度実行してください"));
    assert!(html.contains("name=\"min_free\" value=\"20G\""));
}

#[test]
fn ac_0003_19_forbidden() {
    let s = cluster();
    let (status, html) =
        s.a.request("POST", MINFREE, &[("Host", "moyai-a.local"), ("Origin", "http://moyai-a.local")], "min_free=20G");
    println!("実際: 状態コード={status}");
    assert_eq!(status, 403);
    assert!(html.contains("href=\"http://192.168.1.10:8740/\""));
}

#[test]
fn ac_0003_20_path_busy() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(3));
    let (a, b) = (&nodes[0], &nodes[1]);
    a.apply(&two(3)).unwrap();
    b.apply(&two(3)).unwrap();
    b.runner.rule("systemctl stop mnt-pool.mount", Behavior::Fail("umount: /mnt/pool: target is busy."));
    a.moyai_toml("lan_range = \"192.168.1.0/24\"\nrevision = 3\ndisk_dir = \"/srv/pool\"\npool_dir = \"/mnt/pool2\"\nmin_free = \"10G\"\nstorage = [\"192.168.1.10\", \"192.168.1.11\"]\n");
    let code = a.command(&["apply"]);
    println!("実際: マウント先 A={}、B={}", a.confirmed().pool_dir, b.confirmed().pool_dir);
    assert_eq!(code, 1);
    assert_eq!((a.confirmed().pool_dir.as_str(), b.confirmed().pool_dir.as_str()), ("/mnt/pool", "/mnt/pool"));
    assert_eq!((a.revision(), b.revision()), (5, 5));
    assert!(a.out.text().contains("/mnt/pool を使っているプログラムを停止して、もう一度実行してください"));
}

#[test]
fn ac_0003_21_single() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&config(1, &[(A, true, true)]));
    add(&a, B, "storage");
    println!("実際: 送信={}、番号={}", w.net.log.lock().unwrap().len(), a.revision());
    assert!(w.net.log.lock().unwrap().is_empty());
    assert_eq!(a.revision(), 2);
    assert!(a.confirmed().is_pending(ip(B)));
}

#[test]
fn ac_0003_22_other_pool() {
    let s = cluster();
    s.c.update(|n| n.pool_id = Some(PoolId("22222222-2222-4222-8222-222222222222".into())));
    let html = s.a.set_min_free_20g();
    let b = shown(&html);
    assert!(b.contains("192.168.1.12 の共有ストレージが違います"));
    assert!(b.contains("192.168.1.12 を削除してから"));
    assert_eq!((s.a.confirmed(), s.b.confirmed()), (three(3), three(3)));
}

fn toml(revision: u64, storage: &str, rest: &str) -> String {
    format!("lan_range = \"192.168.1.0/24\"\nrevision = {revision}\ndisk_dir = \"/srv/pool\"\nmin_free = \"10G\"\nstorage = [{storage}]\n{rest}")
}

#[test]
fn ac_0003_23_apply_status() {
    let w = World::new();
    let c = config(3, &[(A, true, true), (B, true, false)]);
    let a = w.node(A);
    a.set_member(&c);
    a.moyai_toml(&toml(3, "\"192.168.1.10\", \"192.168.1.11\", \"192.168.1.12\"", ""));
    let code = a.command(&["apply"]);
    let config = a.confirmed();
    println!("実際: 参加する PC={:?}", config.members);
    assert_eq!(code, 0);
    assert!(config.is_pending(ip(B)) && config.is_pending(ip(C)));
}

#[test]
fn ac_0003_24_apply_role() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&config(3, &[(A, true, true), (B, false, true)]));
    a.moyai_toml(&toml(3, "\"192.168.1.10\", \"192.168.1.11\"", ""));
    let code = a.command(&["apply"]);
    assert_eq!(code, 1);
    assert!(a.out.text().contains("削除して参加待ちとして追加し直してください"));
    assert_eq!(w.net.count("/peer/reserve"), 0);
}

#[test]
fn ac_0003_25_last_storage() {
    let w = World::new();
    let c = config(3, &[(A, true, true), (B, false, true)]);
    let nodes = w.cluster(&[A, B], &c);
    let html = nodes[1].post("/remove", &[("ip", A)]);
    assert!(shown(&html).contains("ディスクを提供する PC が 1 台は必要です"));
    assert_eq!(w.net.count("/peer/reserve"), 0);
    assert_eq!((nodes[0].confirmed(), nodes[1].confirmed()), (c.clone(), c));
}

fn unit_changed() -> (World, Node, PoolConfig) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    a.apply(&two(3)).unwrap();
    a.runner.clear_calls();
    let mut new = two(4);
    new.disk_dir = "/srv/pool2".into();
    (w, a, new)
}

#[test]
fn ac_0003_26_unit_changed() {
    let (_w, a, new) = unit_changed();
    let start = format!("systemctl start {B_UNIT}");
    a.runner.rule(&start, Behavior::Fail("failed"));
    let result = a.apply(&new);
    println!("実際: コマンド={:?}、適用={result:?}", a.runner.lines());
    let stop = a.runner.position(&format!("systemctl stop {B_UNIT}")).unwrap();
    assert!(stop < a.runner.position(&start).unwrap());
    assert!(result.is_ok());
}

#[test]
fn ac_0003_27_apply_remove() {
    let s = cluster();
    s.a.moyai_toml(&toml(3, "\"192.168.1.10\", \"192.168.1.11\"", ""));
    let code = s.a.command(&["apply"]);
    assert_eq!(code, 1);
    assert!(s.a.out.text().contains("PC の削除は Web 画面で行ってください"));
    assert_eq!(s.w.net.count("/peer/reserve"), 0);
    assert_eq!(s.a.confirmed(), three(3));
}

#[test]
fn ac_0003_28_unit_unreachable() {
    let (w, a, new) = unit_changed();
    w.net.set_down(B, true);
    let result = a.apply(&new);
    let calls = a.runner.calls();
    let detach = calls.iter().find(|c| c.line() == "umount -f -l /mnt/branches/192.168.1.11").unwrap();
    println!("実際: 適用={result:?}、umount の上限={:?}、時刻={:?}", detach.timeout, detach.at);
    assert!(detach.at + detach.timeout <= Duration::from_secs(3));
    assert!(!a.runner.ran(&format!("systemctl start {B_UNIT}")));
    assert!(result.is_ok());
}

#[test]
fn ac_0003_29_not_member() {
    let w = World::new();
    let a = w.node(A);
    a.set_left(&two(3));
    a.moyai_toml(&toml(3, "\"192.168.1.10\", \"192.168.1.11\"", ""));
    let code = a.command(&["apply"]);
    assert_eq!(code, 1);
    assert!(a.out.text().contains("この PC は参加していません"));
    let html = a.set_min_free_20g();
    assert!(shown(&html).contains("この PC は参加していません"));
    assert_eq!(w.net.count("/peer/reserve"), 0);
}

#[test]
fn ac_0003_06_stale_resubmit() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(4));
    let html = nodes[0].post(MINFREE, &[("lan_range", "192.168.1.0%2F24"), ("min_free", "20G"), ("revision", "3")]);
    let form = html.split("action=\"/settings\">").nth(1).unwrap().split("</form>").next().unwrap();
    println!("実際: フォーム={form}");
    assert!(form.contains("name=\"revision\" value=\"3\"") && form.contains("value=\"20G\""));
    assert!(html.contains("最新の値（変更の番号 4）：LAN の範囲 192.168.1.0/24、空きの下限 10G"));
    assert!(html.contains("最新の内容を読み込む"));
    let html = nodes[0].post("/add", &[("ip", C), ("role", "storage"), ("revision", "3")]);
    let form = html.split("action=\"/add\">").nth(1).unwrap().split("</form>").next().unwrap();
    assert!(form.contains("name=\"revision\" value=\"3\""));
    assert_eq!(nodes[0].revision(), 4);
}

#[test]
fn ac_0003_08_input_error_recorded() {
    let s = cluster();
    s.a.post(MINFREE, &[("lan_range", "192.168.1.0%2F24"), ("min_free", "abc")]);
    let result = s.a.state().result.unwrap();
    println!("実際: 結果={:?}", result.lines());
    assert_eq!(result.kind, ChangeKind::Rejected);
    assert_eq!(result.lines().iter().filter(|l| *l == "変更しませんでした").count(), 1);
    assert!(result.lines().len() > 1);
    s.a.post("/add", &[("ip", "10.0.0.5"), ("role", "storage")]);
    let lines = s.a.state().result.unwrap().lines();
    assert_eq!(lines.iter().filter(|l| *l == "変更しませんでした").count(), 1);
}

#[test]
fn ac_0003_20_branch_dir_busy() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(3));
    let (a, b) = (&nodes[0], &nodes[1]);
    a.apply(&two(3)).unwrap();
    b.apply(&two(3)).unwrap();
    b.runner.rule("systemctl stop mnt-branches-192.168.1.10.mount", Behavior::Fail("target is busy."));
    a.moyai_toml("branch_dir = \"/mnt/other\"\n");
    b.runner.clear_calls();
    let code = a.command(&["apply"]);
    println!("実際: B のコマンド={:?}", b.runner.lines());
    assert_eq!(code, 1);
    assert_eq!(b.confirmed().branch_dir, "/mnt/branches");
    assert!(!b.runner.ran("umount"));
    assert!(a.out.text().contains("/mnt/pool を使っているプログラムを停止して、もう一度実行してください"));
}

#[test]
fn ac_0003_23_omitted_items_kept() {
    let s = cluster();
    let mut current = three(3);
    current.min_free = MinFree::parse("30G").unwrap();
    for n in [&s.a, &s.b, &s.c] {
        n.set_member(&current);
    }
    s.a.moyai_toml("pool_dir = \"/mnt/pool2\"\n");
    assert_eq!(s.a.command(&["apply"]), 0);
    let mut expected = current;
    expected.pool_dir = "/mnt/pool2".into();
    expected.revision = ConfigRevision(4);
    assert_eq!(s.a.confirmed(), expected);
}

#[test]
fn ac_0003_26_stop_failed_retry() {
    let (_w, a, new) = unit_changed();
    a.runner.rule_times(&format!("systemctl stop {B_UNIT}"), Behavior::Fail("busy"), 1);
    assert!(a.apply(&new).is_err());
    a.runner.clear_calls();
    a.apply(&new).unwrap();
    println!("実際: コマンド={:?}", a.runner.lines());
    assert!(a.runner.ran(&format!("systemctl stop {B_UNIT}")));
    assert!(a.runner.ran(&format!("systemctl start {B_UNIT}")));
}
