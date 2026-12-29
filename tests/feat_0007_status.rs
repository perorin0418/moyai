//! FEAT-0007-STATUS：各 PC と設定の状態を見る
mod support;
use moyai::membership::domain::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::*;

fn four() -> PoolConfig {
    config(5, &[(A, true, true), (B, true, true), (C, true, true), (D, true, false)])
}

fn nodes() -> (World, Node, Node) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&four());
    let b = w.node(B);
    b.set_member(&four());
    *b.host.usage.lock().unwrap() = (1_099_511_627_776, 549_755_813_888);
    w.net.set_down(C, true);
    a.runner.mount("/mnt/branches/192.168.1.11", "nfs4");
    (w, a, b)
}

fn show(row: &str) -> String {
    println!("実際: 行={row}");
    row.to_string()
}

#[test]
fn ac_0007_01_nodes() {
    let (_w, a, _b) = nodes();
    let html = a.get("/");
    let b = show(&row(&html, B));
    assert!(b.contains(">接続<") && b.contains("1.0 TiB") && b.contains("512.0 GiB"));
    let c = show(&row(&html, C));
    assert!(c.contains(">応答なし<") && c.contains("不明"));
    assert!(show(&row(&html, D)).contains(">参加待ち<"));
}

#[test]
fn ac_0007_02_fresh() {
    let (w, a, _b) = nodes();
    w.net.delay.lock().unwrap().insert((ip(B), "/peer/status".into()), Duration::from_secs(3));
    let done = AtomicBool::new(false);
    let started = w.clock.elapsed();
    let mut html = String::new();
    let mut taken = Duration::ZERO;
    std::thread::scope(|s| {
        let request = s.spawn(|| {
            let html = a.get("/");
            done.store(true, Ordering::SeqCst);
            html
        });
        w.clock.drive(Duration::from_secs(30), || done.load(Ordering::SeqCst));
        taken = w.clock.elapsed() - started;
        html = request.join().unwrap();
    });
    let shown_at = html.split("状態は ").nth(1).unwrap().split(" に取得").next().unwrap();
    let requested = chrono::DateTime::from_timestamp((w.clock.start_ms / 1000) as i64, 0)
        .unwrap()
        .with_timezone(&chrono::Local);
    let shown = chrono::NaiveDateTime::parse_from_str(shown_at, "%Y-%m-%d %H:%M:%S").unwrap();
    let diff = (shown - requested.naive_local()).num_seconds();
    println!("実際: 返るまで={taken:?}、取得の時刻={shown_at}（リクエストから {diff} 秒）");
    assert!(show(&row(&html, B)).contains(">応答なし<"));
    assert!(taken >= Duration::from_secs(2) && taken < Duration::from_secs(3));
    assert!((0..=10).contains(&diff));
}

#[test]
fn ac_0007_03_removed_not_listed() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &two(4));
    nodes[0].command(&["status"]);
    let text = nodes[0].out.text();
    println!("実際: C への問い合わせ={}", w.net.sent(C, "/peer/status"));
    assert!(!text.contains(C));
    assert!(text.contains(B));
    assert_eq!(w.net.sent(C, "/peer/status"), 0);
}

#[test]
fn ac_0007_04_config_state() {
    let w = World::new();
    let nodes = w.cluster(&[A, B], &three(5));
    let c = w.node(C);
    c.set_member(&three(3));
    let mut result = ChangeResult::new(ChangeKind::RolledBack, ConfigRevision(5));
    result.rolled_back = vec![ip(C)];
    result.diverged = vec![ip(C)];
    nodes[0].update(|n| n.result = Some(result.clone()));
    let html = nodes[0].get("/");
    assert!(html.contains("確定した変更の番号</span><strong>5<"));
    assert!(show(&row(&html, B)).contains(">一致している<"));
    assert!(show(&row(&html, C)).contains(">食い違っている<"));
    assert!(html.contains("ロールバックしました") && html.contains("食い違っている PC：192.168.1.12"));
}

#[test]
fn ac_0007_05_size() {
    let w = World::new();
    let nodes = w.cluster(&[A], &two(1));
    *nodes[0].host.usage.lock().unwrap() = (2_147_483_647, 2_147_483_647);
    w.net.set_down(B, true);
    let html = nodes[0].get("/");
    assert!(show(&row(&html, A)).contains("1.9 GiB"));
    assert!(show(&row(&html, B)).contains("不明"));
    let total = html.split("容量の合計</span><strong>").nth(1).unwrap().split('<').next().unwrap();
    println!("実際: 容量の合計={total}");
    assert_eq!(total, "1.9 GiB");
    assert_eq!(moyai::console::application::format_size(1 << 40), "1.0 TiB");
    assert_eq!(moyai::console::application::format_size((1 << 40) - 1), "1023.9 GiB");
}

#[test]
fn ac_0007_06_no_refresh() {
    let (_w, a, _b) = nodes();
    for target in ["/", "/remove?ip=192.168.1.11"] {
        let html = a.get(target).to_lowercase();
        println!("実際: {target} の長さ={}", html.len());
        assert!(!html.contains("<script"));
        assert!(!html.contains("http-equiv"));
    }
}

#[test]
fn ac_0007_07_pool_mount() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(1));
    a.command(&["status"]);
    assert!(a.out.text().contains("共有ストレージ /mnt/pool：マウントしていない"));
    a.out.clear();
    a.runner.mount("/mnt/pool", "fuse.mergerfs");
    a.command(&["status"]);
    assert!(a.out.text().contains("共有ストレージ /mnt/pool：マウントしている"));
}

/// 画面の見た目を確かめるための HTML を書き出す（MOYAI_SCREENS にディレクトリを指定したときだけ）
#[test]
fn screens() {
    let Ok(dir) = std::env::var("MOYAI_SCREENS") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let w = World::new();
    let c = config(12, &[(A, true, true), (B, true, true), (C, true, true), (D, false, false)]);
    let a = w.node(A);
    a.set_member(&c);
    let b = w.node(B);
    b.set_member(&c);
    *b.host.usage.lock().unwrap() = (8 * TIB, 3 * TIB);
    let third = w.node(C);
    third.set_member(&config(10, &[(A, true, true), (C, true, true)]));
    w.net.set_down(C, true);
    a.runner.mount("/mnt/branches/192.168.1.11", "nfs4");
    a.runner.mount("/mnt/pool", "fuse.mergerfs");
    let write = |name: &str, html: String| std::fs::write(format!("{dir}/{name}.html"), html).unwrap();
    write("status", a.get("/"));
    write("remove", a.get("/remove?ip=192.168.1.12"));
    write("error", a.set_min_free_20g());
    w.net.set_down(C, false);
    third.set_member(&c);
    write("success", a.set_min_free_20g());
    write("forbidden", a.request("POST", "/add", &[("Host", "moyai.local")], "").1);
}

/// 参加待ちのストレージを提供する PC の容量は「不明」。1 つも分からなければ合計も「不明」
#[test]
fn ac_0007_05_unknown_total() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&config(5, &[(B, true, true), (A, false, true), (D, true, false)]));
    w.net.set_down(B, true);
    a.command(&["status"]);
    let text = a.out.text();
    assert!(text.lines().any(|l| l.contains(D) && l.contains("容量 不明")), "{text}");
    assert!(text.contains("合計：容量 不明  空き 不明"), "{text}");
    assert!(a.get("/").contains("<span>容量の合計</span><strong>不明</strong>"));
}

/// 問い合わせを拒んだ PC は「応答あり」で、容量は「不明」。問い合わせの形式番号はこのバイナリのもの
#[test]
fn ac_0007_01_refused() {
    let (_w, a, b) = nodes();
    b.update(|n| n.left = true);
    let html = a.get("/");
    let row = show(&row(&html, B));
    assert!(row.contains(">応答あり<") && row.contains("不明"));
    b.update(|n| n.left = false);
    let mut old = four();
    old.format = FormatNumber(9);
    a.set_member(&old);
    assert!(show(&support::row(&a.get("/"), B)).contains("1.0 TiB"));
}
