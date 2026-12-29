//! FEAT-0006-WATCH：停止した PC のディスクを切り離し、戻ったら再マウントする
mod support;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::*;

const B_MOUNT: &str = "/mnt/branches/192.168.1.11";
const B_UNIT: &str = "mnt-branches-192.168.1.11.mount";

/// A が共有ストレージを適用して、ほかの PC のディスクをマウントしている
fn watching(others: &[&str]) -> (World, Node) {
    let w = World::new();
    let mut members = vec![(A, true, true)];
    members.extend(others.iter().map(|o| (*o, true, true)));
    let c = config(1, &members);
    let a = w.node(A);
    a.set_member(&c);
    a.apply(&c).unwrap();
    a.runner.clear_calls();
    (w, a)
}

fn cycle(a: &Node) {
    a.app.monitor.cycle();
    a.app.monitor.wait_remounts();
}

fn state(a: &Node, address: &str) -> &'static str {
    a.app.monitor.watches().state_of(ip(address)).map(|s| s.label()).unwrap_or("監視していない")
}

/// 時計を進めながら、監視の周期を 1 回進める
fn timed_cycle(w: &World, a: &Node) {
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            cycle(a);
            done.store(true, Ordering::SeqCst);
        });
        w.clock.drive(Duration::from_secs(20), || done.load(Ordering::SeqCst));
    });
}

/// 接続の確認が上限の 2 秒かかって失敗する PC にする
fn power_off(w: &World, a: &Node, address: &str) {
    w.net.set_down(address, true);
    a.host.probe_delay.lock().unwrap().insert(ip(address), Duration::from_secs(2));
}

#[test]
fn ac_0006_01_detach() {
    let (w, a) = watching(&[B]);
    cycle(&a);
    power_off(&w, &a, B);
    let started = w.clock.elapsed();
    timed_cycle(&w, &a);
    let calls = a.runner.calls();
    let umount = calls.iter().find(|c| c.line() == format!("umount -f -l {B_MOUNT}")).unwrap();
    let taken = umount.at - started;
    println!("実際: 切り離すまで={taken:?}、状態={}、コマンド={:?}", state(&a, B), a.runner.lines());
    assert!(taken <= Duration::from_secs(3));
    assert_eq!(umount.timeout, Duration::from_secs(1));
    assert_eq!(state(&a, B), "切り離し中");
    assert!(!a.runner.lines().iter().any(|l| l.starts_with("rm ") || l.starts_with("mkfs")));
    assert!(a.fs.real("/srv/pool/pool-data").is_dir());
}

/// 監視を動かしたまま、時計を進める
fn run_monitor(w: &World, a: &Node, during: impl FnOnce()) {
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| a.app.monitor.run(&stop));
        during();
        stop.store(true, Ordering::SeqCst);
        // 次の周期の待ちから抜ける
        w.clock.advance(Duration::from_secs(60));
    });
    a.app.monitor.wait_remounts();
}

#[test]
fn ac_0006_02_worst() {
    let (w, a) = watching(&[B]);
    let mut failed_at = Duration::ZERO;
    run_monitor(&w, &a, || {
        w.clock.drive(Duration::from_secs(1), || !w.net.connects.lock().unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(30));
        power_off(&w, &a, B);
        failed_at = w.clock.elapsed();
        w.clock.drive(Duration::from_secs(10), || false);
    });
    let umount = a.runner.calls().into_iter().find(|c| c.line() == format!("umount -f -l {B_MOUNT}")).unwrap();
    println!("実際: 失敗し始めてから切り離すまで={:?}", umount.at - failed_at);
    assert!(umount.at - failed_at <= Duration::from_secs(8));
}

#[test]
fn ac_0006_03_interval() {
    let (w, a) = watching(&[B, C, D]);
    power_off(&w, &a, B);
    // C は再マウントに 30 秒かかる
    a.runner.unmount("/mnt/branches/192.168.1.12");
    a.runner.rule("systemctl start mnt-branches-192.168.1.12.mount", Behavior::Slow(Duration::from_secs(30)));
    let start = w.clock.elapsed();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| a.app.monitor.run(&stop));
        w.clock.drive(Duration::from_secs(11), || false);
        stop.store(true, Ordering::SeqCst);
        w.clock.advance(Duration::from_secs(60));
    });
    a.app.monitor.wait_remounts();
    let connects = w.net.connects.lock().unwrap().clone();
    let times = |address: &str| -> Vec<u128> {
        connects.iter().filter(|c| c.0 == ip(address)).map(|c| (c.1 - start).as_millis()).take(3).collect()
    };
    let (b, c, d) = (times(B), times(C), times(D));
    println!("実際: 接続を始めた時刻（ミリ秒） B={b:?} C={c:?} D={d:?}");
    assert_eq!(b.len(), 3);
    for k in 0..3 {
        let all = [b[k], c[k], d[k]];
        assert!(all.iter().max().unwrap() - all.iter().min().unwrap() <= 200, "同時に始まる");
    }
    for pair in d.windows(2) {
        assert!((4900..=5600).contains(&(pair[1] - pair[0])), "5 秒ごと");
    }
}

fn detached() -> (World, Node) {
    let (w, a) = watching(&[B]);
    w.net.set_down(B, true);
    cycle(&a);
    assert_eq!(state(&a, B), "切り離し中");
    a.runner.clear_calls();
    (w, a)
}

#[test]
fn ac_0006_04_remount() {
    let (w, a) = detached();
    w.net.set_down(B, false);
    cycle(&a);
    println!("実際: コマンド={:?}、状態={}", a.runner.lines(), state(&a, B));
    assert!(a.runner.ran(&format!("systemctl start {B_UNIT}")));
    assert_eq!(state(&a, B), "接続");
}

#[test]
fn ac_0006_05_no_remount() {
    let (_w, a) = detached();
    cycle(&a);
    cycle(&a);
    println!("実際: コマンド={:?}", a.runner.lines());
    assert!(!a.runner.ran("systemctl start"));
}

#[test]
fn ac_0006_06_follow() {
    let (_w, a) = watching(&[B, C]);
    cycle(&a);
    let new = config(2, &[(A, true, true), (C, true, true), (D, true, true)]);
    a.runner.rule("systemctl start mnt-branches-192.168.1.13.mount", Behavior::Fail("not yet"));
    a.apply(&new).unwrap();
    a.app.monitor.cycle();
    a.app.monitor.wait_remounts();
    let watches = a.app.monitor.watches();
    let targets: Vec<_> = watches.watches.iter().map(|x| (x.ip.to_string(), x.state.label())).collect();
    println!("実際: 監視の対象={targets:?}");
    assert_eq!(targets, [(C.to_string(), "接続"), (D.to_string(), "未接続")]);
}

/// reset-failed が遅くても、周期は終わる
#[test]
fn ac_0006_01_slow_reset_failed() {
    let (w, a) = watching(&[B]);
    cycle(&a);
    a.runner.rule("reset-failed", Behavior::Slow(Duration::from_secs(10)));
    w.net.set_down(B, true);
    let started = w.clock.elapsed();
    a.app.monitor.cycle();
    assert_eq!(w.clock.elapsed(), started);
    assert_eq!(state(&a, B), "切り離し中");
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            a.app.monitor.wait_remounts();
            done.store(true, Ordering::SeqCst);
        });
        w.clock.drive(Duration::from_secs(20), || done.load(Ordering::SeqCst));
    });
    assert!(a.runner.ran("reset-failed"));
}
