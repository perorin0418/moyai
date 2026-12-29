//! FEAT-0008-UNINSTALL：PC から moyai を取り除く
mod support;
use moyai::membership::application::ports::ApplyPort;
use moyai::membership::domain::*;
use support::*;

const UNMARKED_POOL: &str = "mnt-pool.mount";

fn applied() -> (World, Node) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    a.apply(&two(3)).unwrap();
    a.moyai_toml("lan_range = \"192.168.1.0/24\"\nstorage = [\"192.168.1.10\"]\n");
    a.write("/srv/pool/pool-data/file", "data");
    a.runner.clear_calls();
    (w, a)
}

#[test]
fn ac_0008_01_uninstall() {
    let (_w, a) = applied();
    let code = a.command(&["uninstall"]);
    let order = [
        "systemctl disable --now mnt-pool.mount",
        "systemctl disable --now mnt-branches-192.168.1.11.mount",
        "exportfs -ra",
        "--remove-rich-rule",
    ]
    .map(|c| a.runner.position(c).unwrap_or_else(|| panic!("{c} がありません")));
    println!("実際: コマンド={:?}", a.runner.lines());
    assert_eq!(code, 0);
    assert!(order.windows(2).all(|x| x[0] < x[1]));
    assert!(a.runner.ran("systemctl disable --now moyai.service"));
    assert!(!a.runner.state.lock().unwrap().daemon_active);
    assert!(a.unit(UNMARKED_POOL).is_none());
    assert!(a.read("/etc/moyai/moyai.toml").is_some());
    assert_eq!(a.read("/srv/pool/pool-data/file").as_deref(), Some("data"));
}

#[test]
fn ac_0008_02_while_member() {
    let (_w, a) = applied();
    let code = a.command(&["uninstall"]);
    assert_eq!(code, 0);
    assert_eq!(a.state().state(), NodeConfigState::Left);
    let text = a.out.text();
    assert!(text.contains("ほかの PC の Web 画面で、この PC を削除してください"));
    assert!(text.contains("削除せずに sudo moyai join"));
}

#[test]
fn ac_0008_03_in_change() {
    let (w, a) = applied();
    a.update(|n| n.reservation = Some(Reservation { id: "r".into(), from: ip(B), touched_ms: w.clock.start_ms, moving: false }));
    let code = a.command(&["uninstall"]);
    println!("実際: コマンド={:?}", a.runner.lines());
    assert_eq!(code, 1);
    assert!(a.out.text().contains("変更が終わってから"));
    assert!(a.runner.lines().is_empty());
}

#[test]
fn ac_0008_04_again() {
    let w = World::new();
    let a = w.node(A);
    a.set_left(&two(3));
    a.write(
        "/etc/systemd/system/mnt-branches-192.168.1.11.mount",
        "# managed-by: moyai\n[Mount]\nWhat=192.168.1.11:/srv/pool\nWhere=/mnt/branches/192.168.1.11\nType=nfs4\n",
    );
    let before = a.read("/etc/moyai/state.toml");
    let first = a.command(&["uninstall"]);
    let removed = a.unit("mnt-branches-192.168.1.11.mount").is_none();
    a.runner.clear_calls();
    let second = a.command(&["uninstall"]);
    println!("実際: 終了コード={first}・{second}、取り除いた={removed}、2 回目のコマンド={:?}", a.runner.lines());
    assert_eq!((first, second), (0, 0));
    assert!(removed);
    assert!(a.runner.lines().iter().all(|l| l.ends_with("moyai.service")));
    assert_eq!(a.read("/etc/moyai/state.toml"), before);
}

#[test]
fn ac_0008_05_unjoined() {
    let w = World::new();
    let a = w.node(A);
    a.moyai_toml(INSTALL_TOML);
    assert!(a.app.provisioner.open_join_port(&two(1)).unwrap());
    a.runner.state.lock().unwrap().mergerfs = None;
    assert_eq!(a.command(&["install"]), 1);
    let code = a.command(&["uninstall"]);
    let rules = a.runner.state.lock().unwrap().rules_in_firewall.len();
    println!("実際: uninstall の終了コード={code}、規則={rules}");
    assert_eq!((code, rules), (0, 0));
    assert!(a.read("/etc/moyai/state.toml").is_none());
    a.runner.state.lock().unwrap().mergerfs = Some("2.41.1".into());
    a.out.clear();
    assert_eq!(a.command(&["install"]), 0);
    assert!(!a.out.text().contains("前に参加していた記録"));
}

#[test]
fn ac_0008_01_daemon_reload_after_dropin() {
    let (_w, a) = applied();
    assert_eq!(a.command(&["uninstall"]), 0);
    let lines = a.runner.lines();
    let exportfs = lines.iter().position(|l| l == "exportfs -ra").unwrap();
    let before = &lines[..exportfs];
    assert_eq!(before.last().map(String::as_str), Some("systemctl daemon-reload"), "{lines:?}");
}

#[test]
fn ac_0008_01_firewalld_stopped() {
    let (_w, a) = applied();
    a.runner.rule_times("is-active -q firewalld", Behavior::Fail(""), 1);
    assert_eq!(a.command(&["uninstall"]), 0);
    assert!(a.read("/etc/moyai/firewall.rules").is_some());
    assert!(a.out.text().contains("規則を取り除けません"));
    assert_eq!(a.command(&["uninstall"]), 0);
    assert!(a.read("/etc/moyai/firewall.rules").is_none());
    assert!(a.runner.state.lock().unwrap().rules_in_firewall.is_empty());
}

/// reload に失敗したら、次の適用でもう一度 reload する
#[test]
fn ac_0008_01_firewall_reload_retried() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    a.runner.rule_times("firewall-cmd --reload", Behavior::Fail("boom"), 1);
    assert!(a.apply(&two(3)).is_err());
    assert!(a.read("/etc/moyai/firewall.rules").is_some());
    a.runner.clear_calls();
    a.apply(&two(3)).unwrap();
    assert!(a.runner.ran("firewall-cmd --reload"));
}
