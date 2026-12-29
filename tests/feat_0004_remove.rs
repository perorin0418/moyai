//! FEAT-0004-REMOVE：Web 画面で PC の登録を解除する
mod support;
use moyai::membership::application::protocol::*;
use moyai::membership::domain::*;
use support::*;

const EXPORTS: &str = "/etc/exports.d/moyai.exports";
const POOL_UNIT: &str = "mnt-pool.mount";

/// 適用済みの A・B・C
fn cluster() -> (World, Vec<Node>) {
    let w = World::new();
    let nodes = w.cluster(&[A, B, C], &three(3));
    for n in &nodes {
        n.apply(&three(3)).unwrap();
        n.moyai_toml("lan_range = \"192.168.1.0/24\"\nstorage = [\"192.168.1.10\"]\n");
    }
    (w, nodes)
}

fn mount_units(n: &Node) -> Vec<String> {
    n.fs.list("/etc/systemd/system").into_iter().filter(|x| x.ends_with(".mount")).collect()
}

fn rules(n: &Node) -> usize {
    n.runner.state.lock().unwrap().rules_in_firewall.len()
}

#[test]
fn ac_0004_01_confirm() {
    let (w, n) = cluster();
    w.net.set_down(C, true);
    let html = n[0].get("/remove?ip=192.168.1.12");
    let body = &html[html.find("<main").unwrap()..];
    println!("実際: 確認の画面={body}");
    assert!(body.contains("192.168.1.12 のディスクにあるファイルは、共有ストレージから見えなくなります"));
    assert!(body.contains("192.168.1.12 の中のマウントと設定は、ここからは取り除けません"));
    assert!(body.contains("192.168.1.12 で sudo moyai join"));
    assert!(body.contains("action=\"/remove\""));
    assert_eq!(w.net.count("/peer/reserve"), 0);
}

#[test]
fn ac_0004_02_exclude() {
    let (w, n) = cluster();
    w.net.set_down(C, true);
    n[0].post("/remove", &[("ip", C)]);
    println!("実際: 番号 A={} B={}、C への予約={}", n[0].revision(), n[1].revision(), w.net.sent(C, "/peer/reserve"));
    assert_eq!((n[0].revision(), n[1].revision()), (4, 4));
    assert!(n[0].confirmed().member(ip(C)).is_none());
    assert_eq!(w.net.sent(C, "/peer/reserve") + w.net.sent(C, "/peer/distribute"), 0);
}

#[test]
fn ac_0004_03_notify() {
    let (_w, n) = cluster();
    let c = &n[2];
    c.write("/srv/pool/pool-data/file", "data");
    n[0].post("/remove", &[("ip", C)]);
    println!(
        "実際: C の状態={:?}、ユニット={:?}、公開={:?}、規則={}",
        c.state().state(),
        mount_units(c),
        c.read(EXPORTS),
        rules(c)
    );
    assert_eq!(c.state().state(), NodeConfigState::Left);
    assert!(mount_units(c).is_empty());
    assert!(c.read(EXPORTS).is_none());
    assert_eq!(rules(c), 0);
    assert_eq!(c.read("/srv/pool/pool-data/file").as_deref(), Some("data"));
    assert!(c.read("/etc/moyai/moyai.toml").is_some());
}

#[test]
fn ac_0004_04_managed_only() {
    let (_w, n) = cluster();
    let a = &n[0];
    a.write("/etc/systemd/system/mnt-mine.mount", "[Mount]\nWhat=x\nWhere=/mnt/mine\nType=nfs4\n");
    a.write("/srv/pool/pool-data/file", "data");
    a.app.membership.apply.remove().unwrap();
    println!("実際: 残った mount ユニット={:?}", mount_units(a));
    assert_eq!(mount_units(a), ["mnt-mine.mount"]);
    assert!(a.read("/srv/pool/pool-data/file").is_some());
}

#[test]
fn ac_0004_05_refuse_removed() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(4));
    let status = a.app.membership.handle_status(
        ip(C),
        &StatusQuery { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, joining: false },
    );
    let reserve = a.app.membership.handle_reserve(
        ip(C),
        &Reserve { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, revision: ConfigRevision(4), reservation_id: "r".into(), moving: false },
    );
    println!("実際: 状態の問い合わせ={status:?}、予約={reserve:?}");
    for (ok, refusal, revision) in [
        (status.ok, status.refusal, status.revision),
        (reserve.ok, reserve.refusal, reserve.revision),
    ] {
        assert!(!ok);
        assert_eq!(refusal.map(Refusal::label), Some("問い合わせた PC が確定した設定で参加済みでない"));
        assert_eq!(revision, Some(ConfigRevision(4)));
    }
}

#[test]
fn ac_0004_06_notify_other_pool() {
    let (w, n) = cluster();
    let c = &n[2];
    c.update(|s| s.pool_id = Some(PoolId("22222222-2222-4222-8222-222222222222".into())));
    let before = (c.read("/etc/moyai/state.toml"), mount_units(c), c.read(EXPORTS), rules(c));
    // C を予約と配布の対象にしないので、削除は確定する
    n[0].post("/remove", &[("ip", C)]);
    let ack = c.app.membership.handle_removed(
        ip(A),
        &Removed { pool_id: PoolId(POOL.into()), config: n[0].confirmed() },
    );
    let after = (c.read("/etc/moyai/state.toml"), mount_units(c), c.read(EXPORTS), rules(c));
    println!("実際: 通知の回数={}、理由={:?}", w.net.sent(C, "/peer/removed"), ack.refusal.map(Refusal::label));
    assert_eq!(n[0].revision(), 4);
    assert_eq!(w.net.sent(C, "/peer/removed"), 1);
    assert_eq!(ack.refusal.map(Refusal::label), Some("共有ストレージが違う"));
    assert_eq!(before, after);
}

#[test]
fn ac_0004_07_busy() {
    let (_w, n) = cluster();
    let c = &n[2];
    c.runner.rule("systemctl disable --now mnt-pool.mount", Behavior::Fail("target is busy"));
    n[0].post("/remove", &[("ip", C)]);
    let notice = c.state().notice.unwrap_or_default();
    println!("実際: C のコマンド={:?}、記録={notice}", c.runner.lines());
    assert!(c.runner.ran("umount -l /mnt/pool"));
    assert!(c.unit(POOL_UNIT).is_none());
    assert!(mount_units(c).is_empty());
    assert!(c.read(EXPORTS).is_none());
    assert_eq!(rules(c), 0);
    assert!(notice.contains("/mnt/pool を使っているプログラムがあります"));
    assert!(c.out.text().contains("/mnt/pool を使っているプログラムがあります"));
}
