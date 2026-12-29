//! FEAT-0002-JOIN：PC を共有ストレージに参加させる
mod support;
use moyai::foundation::infrastructure::http::{serve, HttpTransport, Response, Transport};
use moyai::membership::application::ports::{DaemonLink, PeerClient};
use moyai::membership::application::protocol::*;
use moyai::membership::application::JoinReport;
use moyai::membership::domain::*;
use moyai::membership::infrastructure::peer_client::HttpPeerClient;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::*;

/// A（参加済み）と、参加待ちの B がいる
fn pending_b() -> (World, Node, Node) {
    let w = World::new();
    let c = config(3, &[(A, true, true), (C, true, false)]);
    let a = w.node(A);
    a.set_member(&c);
    let b = w.node(C);
    (w, a, b)
}

/// A と C(.12) が参加済みで、B(.11) が参加待ち
fn with_third() -> (World, Node, Node, Node, PoolConfig) {
    let w = World::new();
    let c = config(3, &[(A, true, true), (B, true, false), (C, true, true)]);
    let a = w.node(A);
    a.set_member(&c);
    let third = w.node(C);
    third.set_member(&c);
    let b = w.node(B);
    (w, a, b, third, c)
}

fn fail_c_once(c: &Node) {
    c.runner.rule_times("exportfs -ra", Behavior::Fail("exportfs failed"), 1);
}

fn mount_units(node: &Node) -> Vec<String> {
    node.fs.list("/etc/systemd/system").into_iter().filter(|n| n.ends_with(".mount")).collect()
}

fn firewall(node: &Node) -> Vec<String> {
    node.runner.state.lock().unwrap().rules_in_firewall.iter().cloned().collect()
}

fn daemon_active(node: &Node) -> bool {
    node.runner.state.lock().unwrap().daemon_active
}

#[test]
fn ac_0002_01_join() {
    let (_w, a, b) = pending_b();
    let code = b.join(A);
    println!("実際: A の番号={}、B の番号={}、B={:?}", a.revision(), b.revision(), b.confirmed().member(ip(C)));
    assert_eq!(code, 0);
    assert_eq!((a.revision(), b.revision()), (4, 4));
    assert_eq!(a.confirmed(), b.confirmed());
    assert!(b.confirmed().is_joined(ip(C)));
}

#[test]
fn ac_0002_02_branches_replaced_without_remount() {
    let w = World::new();
    let c = config(3, &[(A, true, true), (B, true, false)]);
    let a = w.node(A);
    a.set_member(&c);
    a.apply(&c).unwrap();
    a.runner.clear_calls();
    let b = w.node(B);
    assert_eq!(b.join(A), 0);
    let branches = a.host.xattr("user.mergerfs.branches").unwrap();
    let started: Vec<String> = a.runner.lines().into_iter().filter(|l| l.starts_with("systemctl start mnt-")).collect();
    println!("実際: ブランチ={branches}、起動したユニット={started:?}");
    assert!(!a.runner.lines().iter().any(|l| l.contains("umount") || l.contains("stop mnt-pool")));
    assert!(branches.contains("/mnt/branches/192.168.1.11/pool-data"));
    assert_eq!(started, ["systemctl start mnt-branches-192.168.1.11.mount"]);
}

#[test]
fn ac_0002_03_not_pending() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    let d = w.node(D);
    let code = d.join(A);
    println!("実際: A の番号={}", a.revision());
    assert_eq!(code, 1);
    assert!(d.out.text().contains("参加待ちとして追加してください"));
    assert_eq!(a.confirmed(), two(3));
}

#[test]
fn ac_0002_04_rejected() {
    let (w, _a, b, _c, _) = with_third();
    b.set_left(&two(2));
    w.net.set_down(C, true);
    let before = b.read("/etc/moyai/state.toml");
    let code = b.join(A);
    let lines = b.runner.lines();
    println!("実際: B のコマンド={lines:?}");
    assert_eq!(code, 1);
    assert!(b.out.text().contains("192.168.1.12 が応答しません"));
    assert!(lines.iter().all(|l| l.starts_with("firewall-cmd")
        || l == "systemctl is-active -q firewalld"
        || l.ends_with("moyai.service")));
    assert!(firewall(&b).is_empty());
    assert!(!daemon_active(&b));
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
}

#[test]
fn ac_0002_05_rolled_back() {
    let (_w, a, b, c, _) = with_third();
    fail_c_once(&c);
    let code = b.join(A);
    println!(
        "実際: B のユニット={:?}、規則={:?}、A の番号={}、B の state.toml={:?}",
        mount_units(&b),
        firewall(&b),
        a.revision(),
        b.read("/etc/moyai/state.toml")
    );
    assert_eq!(code, 1);
    assert!(mount_units(&b).is_empty());
    assert!(b.read("/etc/exports.d/moyai.exports").is_none());
    assert!(firewall(&b).is_empty());
    assert!(b.state().confirmed.is_none());
    assert_eq!(a.revision(), 5);
    assert!(a.confirmed().is_pending(ip(B)));
    assert!(b.read("/etc/moyai/join.toml").is_none());
}

/// 参加中に uninstall した B。A（番号 4）と C（番号 6）が確定した設定を持つ
fn left_b(b_in_c: bool) -> (World, Node, Node, Node) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&three(4));
    let c = w.node(C);
    let mut newer = if b_in_c { three(6) } else { config(6, &[(A, true, true), (C, true, true)]) };
    newer.min_free = MinFree::parse("30G").unwrap();
    c.set_member(&newer);
    let b = w.node(B);
    b.set_left(&three(4));
    (w, a, b, c)
}

#[test]
fn ac_0002_06_rejoin() {
    let (w, a, b, c) = left_b(true);
    let code = b.join(A);
    println!("実際: A の番号={}、B の番号={}", a.revision(), b.revision());
    assert_eq!(code, 0);
    assert_eq!(a.revision(), 4);
    assert_eq!(w.net.count("/peer/reserve"), 0);
    assert_eq!(b.revision(), 6);
    assert_eq!(b.confirmed(), c.confirmed());
    assert!(!b.state().left);
    assert!(b.unit("mnt-pool.mount").unwrap().contains("minfreespace=30G"));
    assert!(b.unit("mnt-branches-192.168.1.10.mount").is_some());
    assert!(daemon_active(&b));
    assert!(b.runner.ran("systemctl enable --now moyai.service"));
}

#[test]
fn ac_0002_07_rejoin_after_removed() {
    let (_w, _a, b, _c) = left_b(false);
    let before = b.read("/etc/moyai/state.toml");
    let code = b.join(A);
    assert_eq!(code, 1);
    assert!(b.out.text().contains("既にほかの PC で削除されています"));
    assert!(b.out.text().contains("参加待ちとして追加し"));
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
    assert!(b.read("/etc/moyai/join.toml").is_none());
}

/// 削除した後に参加待ちとして追加し直した PC は、通常の join で参加できる
#[test]
fn ac_0002_07_rejoin_after_added_again() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&config(6, &[(A, true, true), (B, true, false)]));
    let b = w.node(B);
    b.set_left(&two(4));
    let code = b.join(A);
    println!("実際: A の番号={}、B の番号={}", a.revision(), b.revision());
    assert_eq!(code, 0);
    assert_eq!((a.revision(), b.revision()), (7, 7));
    assert!(!b.state().left);
}

#[test]
fn ac_0002_08_peer_timeout() {
    let local: Ipv4Addr = "127.0.0.1".parse().unwrap();
    let address = serve(
        (local, 0).into(),
        Arc::new(|_| {
            std::thread::sleep(Duration::from_secs(3));
            Response::json(200, b"{}".to_vec())
        }),
    )
    .unwrap();
    let transport: Arc<dyn Transport> = Arc::new(HttpTransport { port: address.port() });
    let client = HttpPeerClient { transport };
    let query = StatusQuery { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, joining: false };
    let started = Instant::now();
    let result = client.status(None, local, &query);
    let elapsed = started.elapsed();
    println!("実際: 結果={result:?}、時間={elapsed:?}");
    assert!(result.is_err());
    assert!(elapsed >= Duration::from_millis(1900) && elapsed < Duration::from_millis(2900));
}

#[test]
fn ac_0002_09_member_join() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    let b = w.node(B);
    b.set_member(&two(3));
    let before = b.read("/etc/moyai/state.toml");
    let code = b.join(A);
    println!("実際: 予約の要求={}", w.net.count("/peer/reserve"));
    assert_eq!(code, 1);
    assert!(b.out.text().contains("既に参加済み"));
    assert_eq!(w.net.count("/peer/reserve"), 0);
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
}

fn join_context(fetched: PoolConfig) -> JoinContext {
    JoinContext {
        peer: ip(A),
        self_ip: ip(B),
        pool_id: PoolId(POOL.into()),
        port_added: false,
        enabled_service: false,
        fetched,
        pending: None,
        reservation: None,
    }
}

fn joining(b: &Node, context: JoinContext) {
    b.update(|n| n.request_join(context.clone()).unwrap());
}

#[test]
fn ac_0002_10_joining_reply() {
    let w = World::new();
    let b = w.node(B);
    let c = config(3, &[(A, true, true), (B, true, false), (C, true, true)]);
    joining(&b, join_context(c));
    let before = b.read("/etc/moyai/state.toml");
    let status = b.app.membership.handle_status(
        ip(C),
        &StatusQuery { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, joining: false },
    );
    let reserve = b.app.membership.handle_reserve(
        ip(C),
        &Reserve {
            pool_id: PoolId(POOL.into()),
            format: FORMAT_NUMBER,
            revision: ConfigRevision(3),
            reservation_id: "x".into(),
            moving: false,
        },
    );
    println!("実際: 同期={:?}、予約={:?}", status.refusal.map(Refusal::label), reserve.refusal.map(Refusal::label));
    assert_eq!(status.refusal.map(Refusal::label), Some("応答した PC 自身が参加していない"));
    assert_eq!(reserve.refusal.map(Refusal::label), Some("応答した PC 自身が参加していない"));
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
}

#[test]
fn ac_0002_11_other_pool() {
    let w = World::new();
    let both = config(5, &[(A, true, true), (C, true, true)]);
    let a = w.node(A);
    a.set_member(&both);
    let c = w.node(C);
    c.set_member(&config(7, &[(A, true, true), (C, true, true)]));
    c.update(|n| n.pool_id = Some(PoolId("22222222-2222-4222-8222-222222222222".into())));
    let reply = c.app.membership.handle_status(
        ip(A),
        &StatusQuery { pool_id: PoolId(POOL.into()), format: FORMAT_NUMBER, joining: false },
    );
    a.app.membership.tick();
    println!("実際: C の理由={:?}、A の番号={}", reply.refusal.map(Refusal::label), a.revision());
    assert_eq!(reply.refusal.map(Refusal::label), Some("共有ストレージが違う"));
    assert_eq!(w.net.sent(C, "/peer/status"), 1);
    assert_eq!(a.revision(), 5);
    assert!(!a.state().left);
}

#[test]
fn ac_0002_12_rejoin_without_revision_replies() {
    let (w, _a, b, _c) = left_b(true);
    w.net.block(A, "/peer/status");
    w.net.set_down(C, true);
    let before = b.read("/etc/moyai/state.toml");
    let code = b.join(A);
    assert_eq!(code, 1);
    assert!(b.out.text().contains("192.168.1.10 が応答しません"));
    assert!(b.out.text().contains("192.168.1.12 が応答しません"));
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
    assert!(b.state().left);
}

fn reservation(w: &World) -> Reservation {
    Reservation { id: "r".into(), from: ip(A), touched_ms: w.clock.start_ms, moving: false }
}

#[test]
fn ac_0002_13_recover_as_member() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(6));
    let b = w.node(B);
    let mut context = join_context(config(4, &[(A, true, true), (B, true, false)]));
    context.reservation = Some(reservation(&w));
    joining(&b, context);
    b.app.membership.tick();
    assert!(b.state().join.is_some(), "予約が切れる前は待つ");
    w.clock.advance(Duration::from_secs(60));
    b.app.membership.tick();
    println!("実際: B の番号={}、状態={:?}", b.revision(), b.state().state());
    assert_eq!(b.revision(), 6);
    assert_eq!(b.state().state(), NodeConfigState::Idle);
}

#[test]
fn ac_0002_14_left_record_kept() {
    let (_w, _a, b, c, _) = with_third();
    b.set_left(&two(2));
    fail_c_once(&c);
    let code = b.join(A);
    println!("実際: 状態={:?}、ユニット={:?}", b.state().state(), mount_units(&b));
    assert_eq!(code, 1);
    assert_eq!(b.state().state(), NodeConfigState::Left);
    assert_eq!(b.state().confirmed, Some(two(2)));
    assert!(mount_units(&b).is_empty());
    assert!(firewall(&b).is_empty());
}

#[test]
fn ac_0002_15_rejoin_apply_failure() {
    let (_w, _a, b, _c) = left_b(true);
    b.runner.rule("exportfs -ra", Behavior::Fail("boom"));
    let before = b.read("/etc/moyai/state.toml");
    b.runner.rule_times("systemctl start nfs-mountd", Behavior::Fail("boom"), 1);
    let code = b.join(A);
    println!("実際: ユニット={:?}、規則={:?}", mount_units(&b), firewall(&b));
    assert_eq!(code, 1);
    assert!(mount_units(&b).is_empty());
    assert!(b.read("/etc/exports.d/moyai.exports").is_none());
    assert!(firewall(&b).is_empty());
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
}

#[test]
fn ac_0002_16_pending_without_pool_id() {
    let (w, a, b) = pending_b();
    assert!(b.state().pool_id.is_none());
    let code = b.join(A);
    println!("実際: B の状態={:?}、識別子={:?}", b.state().state(), b.state().pool_id);
    assert_eq!(code, 0);
    assert_eq!(b.state().state(), NodeConfigState::Idle);
    assert_eq!(b.state().pool_id, a.state().pool_id);
    for path in ["/peer/reserve", "/peer/distribute", "/peer/confirm"] {
        assert_eq!(w.net.sent(C, path), 1, "{path}");
    }
}

#[test]
fn ac_0002_17_listen_before_request() {
    let (w, _a, b) = pending_b();
    assert!(!daemon_active(&b));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (record, runner) = (seen.clone(), b.runner.clone());
    *w.net.hook.lock().unwrap() = Some(Arc::new(move |_, path| {
        if path == "/peer/join" {
            *record.lock().unwrap() = runner.lines();
        }
    }));
    let code = b.join(A);
    let seen = seen.lock().unwrap().clone();
    println!("実際: 依頼の前の B のコマンド={seen:?}");
    assert_eq!(code, 0);
    assert!(seen.iter().any(|l| l == "systemctl start moyai.service"));
    assert!(seen.iter().any(|l| l.contains("--add-rich-rule") && l.contains("192.168.1.0/24") && l.contains("8740")));
    assert_eq!(w.net.sent(C, "/peer/reserve"), 1);
    assert_eq!(w.net.sent(C, "/peer/distribute"), 1);
}

#[test]
fn ac_0002_18_listen_rolled_back() {
    let (_w, _a, b, c, _) = with_third();
    fail_c_once(&c);
    let before = b.read("/etc/moyai/state.toml");
    let code = b.join(A);
    println!("実際: 規則={:?}、常駐プロセス={}", firewall(&b), daemon_active(&b));
    assert_eq!(code, 1);
    assert!(b.runner.ran("--add-rich-rule"));
    assert!(firewall(&b).is_empty());
    assert!(!daemon_active(&b));
    assert_eq!(b.read("/etc/moyai/state.toml"), before);
}

/// join の途中で 8740 番を許可した B を作る
fn listening(w: &World, mut context: JoinContext) -> Node {
    use moyai::membership::application::ports::ApplyPort;
    let b = w.node(B);
    assert!(b.app.provisioner.open_join_port(&context.fetched).unwrap());
    context.port_added = true;
    joining(&b, context);
    b
}

fn fetched() -> PoolConfig {
    config(4, &[(A, true, true), (B, true, false)])
}

#[test]
fn ac_0002_18_listen_expired() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&fetched());
    let mut context = join_context(fetched());
    context.reservation = Some(reservation(&w));
    let b = listening(&w, context);
    w.clock.advance(Duration::from_secs(60));
    b.app.membership.tick();
    println!("実際: 規則={:?}", firewall(&b));
    assert!(firewall(&b).is_empty());
    assert!(b.read("/etc/moyai/join.toml").is_none());
    assert!(b.read("/etc/moyai/state.toml").is_none());
}

#[test]
fn ac_0002_19_listen_daemon_already_running() {
    let (w, _a, b, _c, _) = with_third();
    b.set_left(&two(2));
    b.runner.state.lock().unwrap().daemon_active = true;
    w.net.set_down(C, true);
    let code = b.join(A);
    println!("実際: 規則={:?}、常駐プロセス={}", firewall(&b), daemon_active(&b));
    assert_eq!(code, 1);
    assert!(b.runner.ran("--add-rich-rule"));
    assert!(firewall(&b).is_empty());
    assert!(daemon_active(&b));
    assert!(!b.runner.ran("systemctl stop moyai.service"));
}

struct Disconnected;
impl DaemonLink for Disconnected {
    fn join(&self, _: Ipv4Addr, _: Option<Ipv4Addr>) -> Option<JoinReport> {
        None
    }
    fn join_in_progress(&self) -> Option<bool> {
        None
    }
}

#[test]
fn ac_0002_20_restart_during_join() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&fetched());
    let b = listening(&w, join_context(fetched()));
    let code = b.app.command(&["join".into(), A.into()], &Disconnected);
    println!("実際: コマンドの終了コード={code}、出力={:?}", b.out.text());
    assert_eq!(code, 1);
    assert!(b.out.text().contains("moyai status"));
    assert!(!b.runner.ran("systemctl stop moyai.service"));
    b.app.membership.startup();
    println!("実際: 規則={:?}、join.toml={:?}", firewall(&b), b.read("/etc/moyai/join.toml"));
    assert!(firewall(&b).is_empty());
    assert!(b.read("/etc/moyai/join.toml").is_none());
}

#[test]
fn ac_0002_21_restart_after_distribution() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(6));
    let mut context = join_context(fetched());
    context.pending = Some(two(5));
    context.reservation = Some(reservation(&w));
    let b = listening(&w, context);
    b.app.membership.startup();
    println!("実際: B の番号={}、状態={:?}", b.revision(), b.state().state());
    assert_eq!(b.revision(), 6);
    assert_eq!(b.state().state(), NodeConfigState::Idle);
    assert!(b.read("/etc/moyai/join.toml").is_none());
}

#[test]
fn ac_0002_22_peer_unreachable() {
    let (w, _a, b) = pending_b();
    w.net.set_down(A, true);
    let code = b.join(A);
    println!("実際: B のコマンド={:?}", b.runner.lines());
    assert_eq!(code, 1);
    assert!(b.out.text().contains("192.168.1.10 に接続できません（時間内に応答がありません）"));
    assert!(b.runner.lines().iter().all(|l| l.ends_with("moyai.service")));
}

#[test]
fn ac_0002_23_lost_state() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(3));
    let b = w.node(B);
    let code = b.join(A);
    assert_eq!(code, 1);
    assert!(b.out.text().contains("削除して、参加待ちとして追加し直してください"));
    assert!(b.read("/etc/moyai/state.toml").is_none());
}

/// 参加中に uninstall した B の join が、適用の前後で止まった
#[test]
fn ac_0002_07_rejoin_after_removed_restart() {
    let (_w, _a, b, _c) = left_b(false);
    joining(&b, join_context(three(4)));
    b.app.membership.startup();
    println!("実際: B の状態={:?}、ユニット={:?}", b.state().state(), mount_units(&b));
    assert_eq!(b.state().state(), NodeConfigState::Left);
    assert!(mount_units(&b).is_empty());
}

/// 配布を受けた後、相手が一時的に応答しない間は取り除かず、次の回でやり直す
#[test]
fn ac_0002_21_restart_peer_silent() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(6));
    let mut context = join_context(fetched());
    context.pending = Some(two(5));
    let b = listening(&w, context);
    w.net.set_down(A, true);
    b.app.membership.startup();
    b.app.membership.tick();
    assert_eq!(b.state().state(), NodeConfigState::JoinPending);
    assert!(!firewall(&b).is_empty());
    w.net.set_down(A, false);
    b.app.membership.tick();
    println!("実際: B の番号={}、状態={:?}", b.revision(), b.state().state());
    assert_eq!(b.revision(), 6);
    assert_eq!(b.state().state(), NodeConfigState::Idle);
}

/// 確定した番号の適用に失敗しても、次の回でやり直す
#[test]
fn ac_0002_21_restart_apply_retry() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(6));
    let b = listening(&w, join_context(fetched()));
    b.runner.rule_times("exportfs -ra", Behavior::Fail("boom"), 1);
    b.app.membership.startup();
    assert!(b.state().join.as_ref().is_some_and(|j| j.pending.is_some()), "適用の前に記録する");
    b.app.membership.tick();
    assert_eq!(b.state().state(), NodeConfigState::Idle);
    assert_eq!(b.revision(), 6);
}

fn raw_request(address: std::net::SocketAddr, request: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply
}

#[test]
fn ac_0002_08_server_limits() {
    let local: Ipv4Addr = "127.0.0.1".parse().unwrap();
    let address = serve((local, 0).into(), Arc::new(|r| Response::json(200, r.body))).unwrap();
    let ok = raw_request(address, "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc");
    assert!(ok.starts_with("HTTP/1.1 200") && ok.ends_with("abc"), "{ok}");
    let large = raw_request(address, "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 1048577\r\n\r\nabc");
    assert!(large.starts_with("HTTP/1.1 413"), "{large}");
    // 送り切らない接続は、上限の時間で閉じる。その間も、上限の数を超える接続は受けない
    let slow: Vec<_> = (0..64).map(|_| std::net::TcpStream::connect(address).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(300));
    let over = raw_request(address, "");
    assert!(over.starts_with("HTTP/1.1 503"), "{over}");
    let started = Instant::now();
    use std::io::Read;
    let mut stream = &slow[0];
    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    assert_eq!(stream.read(&mut [0u8; 1]).unwrap(), 0);
    println!("実際: 閉じるまで={:?}", started.elapsed());
    assert!(started.elapsed() < Duration::from_secs(20));
}

/// 配布を受けた後に、相手が応答しないままの B
fn stuck() -> (World, Node, Node) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(6));
    let mut context = join_context(fetched());
    context.pending = Some(two(5));
    let b = listening(&w, context);
    b.runner.state.lock().unwrap().daemon_active = true;
    b.apply(&two(5)).unwrap();
    w.net.set_down(A, true);
    b.app.membership.startup();
    (w, a, b)
}

fn daemon_enabled(node: &Node) -> bool {
    node.runner.state.lock().unwrap().daemon_enabled
}

/// 確認を続ける間は有効にし、取り除くときは止めずに無効にする
#[test]
fn ac_0002_21_waiting_enables_daemon() {
    let (w, a, b) = stuck();
    assert!(daemon_enabled(&b));
    a.set_member(&fetched());
    w.net.set_down(A, false);
    b.app.membership.tick();
    assert!(b.state().join.is_none());
    assert!(!daemon_enabled(&b));
    assert!(daemon_active(&b));
}

#[test]
fn ac_0002_21_waiting_cancelled_by_uninstall() {
    let (_w, _a, b) = stuck();
    assert_eq!(b.command(&["status"]), 0);
    assert!(b.out.text().contains("中止するなら sudo moyai uninstall"));
    let code = b.command(&["uninstall"]);
    println!("実際: ユニット={:?}、規則={:?}", mount_units(&b), firewall(&b));
    assert_eq!(code, 0);
    assert!(b.out.text().contains("join を中止しました"));
    assert!(mount_units(&b).is_empty());
    assert!(firewall(&b).is_empty());
    assert!(b.read("/etc/moyai/join.toml").is_none());
    assert!(b.read("/etc/moyai/state.toml").is_none());
    assert!(!daemon_enabled(&b) && !daemon_active(&b));
}
