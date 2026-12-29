//! FEAT-0009-MOVE：プロジェクトの実体を別の PC へ移す
mod support;
use moyai::membership::domain::*;
use moyai::provisioning::domain::{MoveRecord, ProjectMoveState};
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use support::*;

const APP: &str = "/srv/pool/pool-data/app";

/// A で実行する。B と C は、ディスクを A から NFS でマウントしたように見せる
struct Env {
    w: World,
    a: Arc<Node>,
    b: Arc<Node>,
    c: Arc<Node>,
    config: PoolConfig,
}

fn branch(n: &Node) -> String {
    format!("/mnt/branches/{}", n.ip)
}

/// `c_storage` が false なら、C は使うだけ
fn env_with(c_storage: bool) -> Env {
    let w = World::new();
    let config = config(3, &[(A, true, true), (B, true, true), (C, c_storage, true)]);
    let mut nodes = w.cluster(&[A, B, C], &config).into_iter().map(Arc::new);
    let (a, b, c) = (nodes.next().unwrap(), nodes.next().unwrap(), nodes.next().unwrap());
    for n in [&a, &b, &c] {
        fs::create_dir_all(n.fs.real("/srv/pool/pool-data")).unwrap();
        fs::create_dir_all(n.fs.real("/proc")).unwrap();
        n.runner.mount("/", "ext4");
    }
    fs::create_dir_all(a.fs.real("/mnt/branches")).unwrap();
    for n in [&b, &c] {
        if config.role_of(n.ip) == Role::Storage {
            symlink(n.fs.real("/srv/pool"), a.fs.real(&branch(n))).unwrap();
            a.runner.mount(&branch(n), "nfs4");
        }
    }
    Env { w, a, b, c, config }
}

/// B にプロジェクト app を置く
fn env() -> Env {
    let e = env_with(true);
    project(&e.b);
    e
}

fn project(n: &Node) {
    let root = n.fs.real(APP);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
    fs::set_permissions(root.join("src/main.rs"), fs::Permissions::from_mode(0o750)).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    fs::File::options().write(true).open(root.join("src/main.rs")).unwrap().set_modified(old).unwrap();
    fs::hard_link(root.join("src/main.rs"), root.join("hard")).unwrap();
    symlink("src/main.rs", root.join("sym")).unwrap();
}

/// パス・内容・権限・更新日時・所有者・リンクをまとめた一覧
fn snapshot(root: &PathBuf) -> Vec<String> {
    fn walk(root: &PathBuf, rel: PathBuf, out: &mut Vec<String>) {
        let path = root.join(&rel);
        let Ok(m) = fs::symlink_metadata(&path) else { return };
        let content = if m.is_file() {
            fs::read_to_string(&path).unwrap_or_default()
        } else if m.file_type().is_symlink() {
            fs::read_link(&path).unwrap().display().to_string()
        } else {
            String::new()
        };
        out.push(format!(
            "{} {content} {:o} {} {}:{} {}",
            rel.display(), m.mode(), m.mtime(), m.uid(), m.gid(), if m.is_dir() { 0 } else { m.nlink() }
        ));
        if m.is_dir() {
            let mut names: Vec<_> = fs::read_dir(&path).unwrap().map(|e| e.unwrap().file_name()).collect();
            names.sort();
            for name in names {
                walk(root, rel.join(name), out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, PathBuf::new(), &mut out);
    out
}

/// moyai-move の下の移動の識別子
fn moves(n: &Node) -> Vec<String> {
    n.fs.list("/srv/pool/moyai-move")
}

fn hidden(n: &Node) -> PathBuf {
    n.fs.real(&format!("/srv/pool/moyai-move/{}/data", moves(n)[0]))
}

fn record(n: &Node) -> Option<String> {
    n.read(&format!("/srv/pool/moyai-move/{}/record.json", moves(n).first()?))
}

impl Env {
    fn hook(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        *self.a.app.mover.hook.lock().unwrap() = Some(Arc::new(f));
    }
    /// 名前が `step` の `nth` 回目の直前に 1 回だけ実行する
    fn at(&self, step: &'static str, nth: usize, f: impl Fn() + Send + Sync + 'static) {
        let count = Mutex::new(0);
        self.hook(move |s| {
            if s == step {
                let mut n = count.lock().unwrap();
                *n += 1;
                if *n == nth {
                    f();
                }
            }
        });
    }
    /// 時計を進めながら、A で moyai move を実行する
    fn mv(&self, name: &str, target: &str) -> i32 {
        std::thread::scope(|s| {
            let run = s.spawn(|| self.a.command(&["move", name, target]));
            while !run.is_finished() {
                std::thread::sleep(Duration::from_millis(5));
                self.w.clock.advance(Duration::from_millis(500));
            }
            run.join().unwrap()
        })
    }
    fn config_of(&self, n: &Node) -> PoolConfig {
        n.confirmed()
    }
}

/// 中断した移動の状態を作る。移し元は B、移し先は A
fn interrupted(e: &Env, published: Option<bool>) {
    let id = "m1";
    let work = e.b.fs.real(&format!("/srv/pool/moyai-move/{id}"));
    fs::create_dir_all(&work).unwrap();
    fs::rename(e.b.fs.real(APP), work.join("data")).unwrap();
    let mut copy_inode = None;
    let part = e.a.fs.real(&format!("/srv/pool/moyai-move/{id}/data"));
    fs::create_dir_all(&part).unwrap();
    if let Some(same_inode) = published {
        fs::write(part.join("copied"), "copy").unwrap();
        let inode = fs::metadata(&part).unwrap().ino();
        fs::rename(&part, e.a.fs.real(APP)).unwrap();
        copy_inode = Some(if same_inode { inode } else { inode + 1 });
    }
    let record = MoveRecord {
        id: id.into(),
        project: "app".into(),
        runner: ip(A),
        source: ip(B),
        target: ip(A),
        stage: if published.is_some() { ProjectMoveState::Verified } else { ProjectMoveState::Copying },
        revision: 3,
        copy_inode,
    };
    fs::write(work.join("record.json"), serde_json::to_vec(&record).unwrap()).unwrap();
}

#[test]
fn ac_0009_01_move() {
    let e = env();
    let before = snapshot(&e.b.fs.real(APP));
    let during = Arc::new(Mutex::new(None));
    let (seen, source) = (during.clone(), e.b.fs.real(APP));
    e.at("copy", 1, move || *seen.lock().unwrap() = Some(source.exists()));
    let code = e.mv("app", A);
    let after = snapshot(&e.a.fs.real(APP));
    println!("実際: コピー中に元が見える={:?}、移した後={after:?}", during.lock().unwrap());
    assert_eq!(code, 0);
    assert_eq!(after, before);
    assert_eq!(*during.lock().unwrap(), Some(false));
    assert!(!e.b.fs.real(APP).exists());
    assert!(moves(&e.a).is_empty() && moves(&e.b).is_empty());
    assert_eq!(fs::metadata(e.a.fs.real(APP).join("hard")).unwrap().nlink(), 2);
    assert!(e.b.state().reservation.is_none());
}

#[test]
fn ac_0009_02_preconditions() {
    type Setup = fn(&Env) -> (&'static str, &'static str);
    let cases: &[(&str, Setup, &str)] = &[
        ("名前が ..", |_| ("..", A), "直下のディレクトリ"),
        ("移し先が実体のある PC", |_| ("app", B), "すでに"),
        ("2 台にある", |e| { project(&e.c); ("app", A) }, "2 台以上"),
        ("移し先に同じ名前", |e| { e.a.write("/srv/pool/pool-data/app", "x"); ("app", A) }, "2 台以上"),
        ("空きが足りない", |e| { *e.a.host.usage.lock().unwrap() = (TIB, 1); ("app", A) }, "空きが足りません"),
        ("拡張属性", |e| { xattr::set(e.b.fs.real(APP).join("hard"), "user.x", b"1").unwrap(); ("app", A) }, "拡張属性"),
        ("移し先が参加していない", |_| ("app", D), "参加済みの PC ではありません"),
        ("移し先が参加待ち", |e| {
            let mut c = e.config.clone();
            c.members[2].joined = false;
            e.a.set_member(&c);
            ("app", C)
        }, "参加済みの PC ではありません"),
        ("実行する PC が参加していない", |e| { e.a.update(|n| n.left = true); ("app", A) }, "参加していません"),
        ("中にマウント", |e| { e.a.runner.mount(&format!("{}/pool-data/app/src", branch(&e.b)), "ext4"); ("app", A) }, "マウントがあります"),
        ("外にもハードリンク", |e| {
            fs::hard_link(e.b.fs.real(APP).join("hard"), e.b.fs.real("/srv/pool/pool-data/other")).unwrap();
            ("app", A)
        }, "ハードリンク"),
        ("マウントされていない", |e| { e.a.runner.unmount(&branch(&e.c)); ("app", A) }, "マウントされていません"),
    ];
    for (label, setup, reason) in cases {
        let e = env();
        let (name, target) = setup(&e);
        let before = snapshot(&e.b.fs.real("/srv/pool"));
        let code = e.mv(name, target);
        println!("実際: {label}：終了コード={code}");
        assert_eq!(code, 1, "{label}");
        assert!(e.a.out.text().contains(reason), "{label}：{}", e.a.out.text());
        assert_eq!(snapshot(&e.b.fs.real("/srv/pool/pool-data")).len(), before.iter().filter(|l| l.starts_with("pool-data")).count(), "{label}");
        assert!(moves(&e.b).is_empty(), "{label}");
    }
    // 移し先が使うだけの PC
    let e = env_with(false);
    project(&e.b);
    assert_eq!(e.mv("app", C), 1);
    assert!(e.b.fs.real(APP).exists());
    // security.selinux だけなら移せる（付けられない環境では、拡張属性の無いプロジェクトになる）
    let e = env();
    let labeled = xattr::set(e.b.fs.real(APP).join("hard"), "security.selinux", b"system_u:object_r:var_t:s0\0");
    println!("実際: security.selinux を付けた={}", labeled.is_ok());
    assert_eq!(e.mv("app", A), 0, "{}", e.a.out.text());
}

fn use_file(n: &Node, pid: &str, target: &str) {
    fs::create_dir_all(n.fs.real(&format!("/proc/{pid}/fd"))).unwrap();
    symlink(target, n.fs.real(&format!("/proc/{pid}/fd/3"))).unwrap();
}

#[test]
fn ac_0009_03_in_use() {
    for who in 0..3 {
        for silent in [false, true] {
            // 実行した PC 自身は、応答が無い場合が無い
            if who == 0 && silent {
                continue;
            }
            let mut e = env_with(false);
            project(&e.b);
            let node = [&mut e.a, &mut e.b, &mut e.c][who].clone();
            if silent {
                e.w.net.block(&node.ip.to_string(), "/peer/in-use");
            } else {
                use_file(&node, "100", "/mnt/pool/app/src/main.rs");
            }
            let before = snapshot(&e.b.fs.real(APP));
            let hidden_once = Arc::new(Mutex::new(false));
            let seen = hidden_once.clone();
            e.hook(move |s| *seen.lock().unwrap() |= s == "hide");
            let code = e.mv("app", A);
            println!("実際: {}・応答なし={silent}：終了コード={code}", node.ip);
            assert_eq!(code, 1);
            let reason = if silent { "応答がありません" } else { "使用中です" };
            assert!(e.a.out.text().contains(&format!("{}：", node.ip)) && e.a.out.text().contains(reason));
            assert!(!*hidden_once.lock().unwrap());
            assert_eq!(snapshot(&e.b.fs.real(APP)), before);
        }
    }
}

#[test]
fn ac_0009_04_in_use_detect() {
    let e = env();
    let n = &e.b;
    let file = n.fs.real(APP).join("src/main.rs");
    let dir = n.fs.real(APP).join("src");
    let other = n.fs.real("/srv/bind");
    fs::create_dir_all(&other).unwrap();
    fs::hard_link(&file, other.join("same")).unwrap();
    let meta = fs::metadata(&file).unwrap();
    let maps = format!(
        "1000-2000 r-xp 00000000 {:x}:{:x} {} /elsewhere\n",
        nix::sys::stat::major(meta.dev()), nix::sys::stat::minor(meta.dev()), meta.ino()
    );
    let check = |renamed: bool| n.app.membership.in_use.check(&e.config_of(n), n.ip, "app", "m1", renamed);
    let proc_dir = |pid: &str| {
        let path = n.fs.real(&format!("/proc/{pid}"));
        fs::create_dir_all(&path).unwrap();
        path
    };
    let cases: &[(&str, &str, PathBuf)] = &[
        ("開いている", "fd", file.clone()),
        ("名前を変える前に /mnt/pool で開いた", "fd", "/mnt/pool/app/src/main.rs".into()),
        ("別のパスから開いた", "fd", other.join("same")),
        ("作業ディレクトリ", "cwd", dir.clone()),
        ("ルート", "root", dir.clone()),
        ("実行している", "exe", file.clone()),
    ];
    for (label, kind, target) in cases {
        let p = proc_dir("100");
        let link = if *kind == "fd" { fs::create_dir_all(p.join("fd")).unwrap(); p.join("fd/3") } else { p.join(kind) };
        symlink(target, link).unwrap();
        let used = check(false);
        println!("実際: {label}={used:?}");
        assert_eq!(used, Ok(true), "{label}");
        fs::remove_dir_all(p).unwrap();
    }
    fs::write(proc_dir("100").join("maps"), maps).unwrap();
    assert_eq!(check(false), Ok(true), "マップしている");
    fs::remove_dir_all(n.fs.real("/proc/100")).unwrap();
    for (pid, comm) in [("200", "mergerfs\n"), ("201", "moyai\n")] {
        let p = proc_dir(pid);
        fs::write(p.join("comm"), comm).unwrap();
        symlink(&file, p.join("cwd")).unwrap();
    }
    assert_eq!(check(false), Ok(false));
    let unknown = n.app.membership.in_use.check(&e.config_of(n), n.ip, "app", "m2", true);
    println!("実際: 前の組が無い={unknown:?}");
    assert!(unknown.is_err());
    assert_eq!(check(true), Ok(false));
    fs::remove_dir_all(n.fs.real("/proc")).unwrap();
    assert!(check(false).is_err());
}

#[test]
fn ac_0009_05_query() {
    let e = env();
    let body = |pool: &str, format: u32| {
        format!(r#"{{"pool_id":"{pool}","format":{format},"reservation_id":"r","project":"app","move_id":"m1","renamed":false}}"#)
    };
    let ask = |from: &str, body: String| {
        let res = e.b.app.handle(moyai::foundation::infrastructure::http::Request {
            method: "POST".into(),
            target: "/peer/in-use".into(),
            headers: vec![("Host".into(), format!("{B}:8740")), ("Content-Type".into(), "application/json".into())],
            body: body.into(),
            remote: ip(from),
        });
        let text = String::from_utf8(res.body).unwrap();
        println!("実際: {from}={text}");
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let ok = ask(A, body(POOL, 1));
    assert_eq!((&ok["ok"], &ok["in_use"], &ok["reserved"], &ok["revision"]),
        (&true.into(), &false.into(), &false.into(), &3.into()));
    for (from, pool, format, reason) in
        [(D, POOL, 1, "not_member"), (A, "other", 1, "pool_mismatch"), (A, POOL, 2, "format_mismatch")]
    {
        let reply = ask(from, body(pool, format));
        assert_eq!((&reply["ok"], &reply["refusal"]), (&false.into(), &reason.into()));
    }
}

#[test]
fn ac_0009_06_reservation() {
    for case in 0..3 {
        let e = env();
        match case {
            0 => e.b.update(|n| n.reservation = Some(Reservation { id: "r".into(), from: ip(C), touched_ms: e.w.clock.start_ms, moving: false })),
            1 => e.w.net.block(B, "/peer/reserve"),
            _ => e.b.update(|n| n.confirmed = Some(PoolConfig { revision: ConfigRevision(4), ..e.config.clone() })),
        }
        let before = snapshot(&e.b.fs.real(APP));
        let code = e.mv("app", A);
        println!("実際: 場合 {case}：終了コード={code}");
        assert_eq!(code, 1);
        assert!(e.a.out.text().contains(&format!("{B}：")));
        assert_eq!(snapshot(&e.b.fs.real(APP)), before);
        assert!(e.a.state().reservation.is_none());
    }
}

#[test]
fn ac_0009_07_change_during_move() {
    let e = env();
    let answer = Arc::new(Mutex::new(String::new()));
    let (seen, b, clock) = (answer.clone(), e.b.clone(), e.w.clock.clone());
    e.at("compare", 1, move || {
        use moyai::foundation::infrastructure::platform::Clock;
        clock.sleep(Duration::from_secs(65));
        *seen.lock().unwrap() = banner(&b.post("/remove", &[("ip", C), ("revision", "3")]));
    });
    let code = e.mv("app", A);
    let extended = e.w.net.sent(B, "/peer/extend");
    println!("実際: 画面={:?}、延長の回数={extended}、終了コード={code}", answer.lock().unwrap());
    assert!(answer.lock().unwrap().contains("プロジェクトの移動中です"));
    assert!(extended >= 6);
    assert_eq!(code, 0, "{}", e.a.out.text());
}

/// 元のデータが pool-data にあり、移し先に何も残らないこと
fn restored(e: &Env, label: &str) {
    assert!(e.b.fs.real(APP).join("src/main.rs").exists(), "{label}");
    assert!(!e.a.fs.real(APP).exists(), "{label}");
    assert!(moves(&e.a).is_empty() && moves(&e.b).is_empty(), "{label}");
}

#[test]
fn ac_0009_08_verify_fails() {
    for case in ["内容", "権限", "追加", "コピー失敗", "使用中", "番号"] {
        let e = env();
        let (b, data) = (e.b.clone(), e.b.clone());
        match case {
            "内容" => e.at("compare", 1, move || {
                let file = hidden(&data).join("src/main.rs");
                let time = fs::metadata(&file).unwrap().modified().unwrap();
                fs::write(&file, "fn main() {;").unwrap();
                fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
            }),
            "権限" => e.at("compare", 1, move || {
                fs::set_permissions(hidden(&data).join("src/main.rs"), fs::Permissions::from_mode(0o700)).unwrap();
            }),
            "追加" => e.at("compare", 1, move || fs::write(hidden(&data).join("added"), "x").unwrap()),
            "コピー失敗" => e.a.runner.rule("cp -a", Behavior::Fail("No space left on device")),
            "使用中" => e.at("in-use", 3, move || use_file(&b, "100", "/mnt/pool/app/hard")),
            _ => {
                let config = e.config.clone();
                e.at("in-use", 3, move || {
                    b.update(|n| n.confirmed = Some(PoolConfig { revision: ConfigRevision(4), ..config.clone() }))
                })
            }
        }
        let code = e.mv("app", A);
        println!("実際: {case}：終了コード={code}");
        assert_eq!(code, 1, "{case}");
        restored(&e, case);
        match case {
            "内容" => assert_eq!(e.b.read("/srv/pool/pool-data/app/src/main.rs").as_deref(), Some("fn main() {;")),
            "追加" => assert!(e.b.fs.real(APP).join("added").exists()),
            _ => {}
        }
    }
    // FIFO があっても、比較は停止せずに終わる
    let e = env();
    nix::unistd::mkfifo(&e.b.fs.real(APP).join("fifo"), nix::sys::stat::Mode::from_bits_truncate(0o644)).unwrap();
    assert_eq!(e.mv("app", A), 0, "{}", e.a.out.text());
}

#[test]
fn ac_0009_09_order() {
    let e = env();
    let steps = Arc::new(Mutex::new(Vec::new()));
    let (seen, clock) = (steps.clone(), e.w.clock.clone());
    e.hook(move |s| seen.lock().unwrap().push((s.to_string(), clock.elapsed())));
    assert_eq!(e.mv("app", A), 0);
    let steps = steps.lock().unwrap().clone();
    let names: Vec<&str> = steps.iter().map(|s| s.0.as_str()).collect();
    let hide = steps.iter().position(|s| s.0 == "hide").unwrap();
    let waited = steps[hide..].iter().find(|s| s.0 == "in-use").unwrap().1 - steps[hide].1;
    println!("実際: 順序={names:?}、名前の変更からの時間={waited:?}");
    assert!(waited >= Duration::from_secs(70));
    assert_eq!(names, [
        "in-use", "write-record", "hide", "copy", "sync-copy", "in-use", "drop-cache", "compare",
        "in-use", "publish", "sync-dir", "write-record", "delete-source",
    ]);
}

#[test]
fn ac_0009_10_same_name() {
    for (step, after) in [("copy", false), ("publish", false), ("sync-dir", true)] {
        let e = env();
        let c = e.c.clone();
        e.at(step, 1, move || c.write("/srv/pool/pool-data/app/from-c", "c"));
        let code = e.mv("app", A);
        println!("実際: {step}：終了コード={code}、出力={}", e.a.out.text());
        assert_eq!(code, 1);
        let check = || {
            assert_eq!(e.c.read("/srv/pool/pool-data/app/from-c").as_deref(), Some("c"), "{step}");
            assert!(hidden(&e.b).join("src/main.rs").exists(), "{step}");
            assert!(record(&e.b).is_some(), "{step}");
            assert_eq!(e.a.fs.real(APP).join("src/main.rs").exists(), after, "{step}");
            assert!(!e.a.fs.list(&format!("/srv/pool/moyai-move/{}", moves(&e.b)[0])).contains(&"data".to_string()));
        };
        check();
        assert!(e.a.out.text().contains(C));
        *e.a.app.mover.hook.lock().unwrap() = None;
        e.a.app.mover.recover_interrupted();
        assert_eq!(e.mv("app", A), 1);
        check();
    }
}

#[test]
fn ac_0009_11_recover() {
    let e = env();
    let before = snapshot(&e.b.fs.real(APP));
    interrupted(&e, None);
    e.a.app.mover.recover_interrupted();
    println!("実際: コピー中の中断の後={:?}", snapshot(&e.b.fs.real(APP)));
    assert_eq!(snapshot(&e.b.fs.real(APP)), before);
    assert!(moves(&e.a).is_empty() && moves(&e.b).is_empty());

    let e = env();
    interrupted(&e, Some(true));
    e.a.app.mover.recover_interrupted();
    assert_eq!(e.a.read("/srv/pool/pool-data/app/copied").as_deref(), Some("copy"));
    assert!(!e.b.fs.real(APP).exists());
    assert!(moves(&e.a).is_empty() && moves(&e.b).is_empty());

    let e = env();
    interrupted(&e, Some(false));
    e.a.app.mover.recover_interrupted();
    println!("実際: inode の違う同名={}", e.a.out.text());
    assert!(e.a.fs.real(APP).join("copied").exists());
    assert!(hidden(&e.b).join("src/main.rs").exists());
    assert!(record(&e.b).is_some());
    assert!(!e.b.fs.real(APP).exists());
}

#[test]
fn ac_0009_12_signal() {
    for (step, published) in [("sync-copy", false), ("sync-dir", true)] {
        let e = env();
        let a = e.a.clone();
        e.at(step, 1, move || a.app.mover.interrupted.store(true, Ordering::SeqCst));
        let code = e.mv("app", A);
        println!("実際: {step}：終了コード={code}");
        if published {
            assert_eq!(code, 0);
            assert!(!e.b.fs.real(APP).exists() && e.a.fs.real(APP).exists());
            assert!(moves(&e.b).is_empty());
        } else {
            assert_eq!(code, 1);
            restored(&e, step);
        }
    }
}

#[test]
fn ac_0009_13_output() {
    let e = env();
    assert_eq!(e.mv("app", A), 0);
    let text = e.a.out.text();
    let at = ["/mnt/pool/app は見えなくなります", "コピーしています", "待っています", "比較しています", "削除しています"]
        .map(|s| text.find(s).unwrap_or_else(|| panic!("{s} がありません")));
    println!("実際: 出力の位置={at:?}");
    assert!(at.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn ac_0009_14_readme() {
    let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    for item in [
        "sudo moyai move", "移しません", "移している間は見えません", "約 70 秒", "ディスクが満杯", "POSIX ACL",
        "検出できない",
    ] {
        println!("実際: {item}={}", readme.contains(item));
        assert!(readme.contains(item), "{item}");
    }
}

#[test]
fn ac_0009_15_rerun() {
    let e = env();
    interrupted(&e, None);
    assert_eq!(e.mv("app", A), 0, "{}", e.a.out.text());
    assert!(e.a.fs.real(APP).join("src/main.rs").exists() && !e.b.fs.real(APP).exists());

    let e = env();
    interrupted(&e, Some(true));
    assert_eq!(e.mv("app", A), 0);
    assert!(e.a.out.text().contains("移動は完了しています"));
    assert!(moves(&e.b).is_empty());
}

#[test]
fn ac_0009_16_delete_fails() {
    let e = env();
    let (a, b) = (e.a.clone(), e.b.clone());
    e.at("delete-source", 1, move || {
        a.runner.mount(&format!("{}/moyai-move/{}/data", branch(&b), moves(&b)[0]), "ext4")
    });
    let code = e.mv("app", A);
    println!("実際: 終了コード={code}");
    assert_eq!(code, 1);
    assert!(e.a.fs.real(APP).join("src/main.rs").exists());
    assert!(!e.b.fs.real(APP).exists());
    assert!(record(&e.b).is_some());
    fs::rename(e.a.fs.real(APP), e.a.fs.real("/srv/pool/pool-data/renamed")).unwrap();
    *e.a.app.mover.hook.lock().unwrap() = None;
    e.a.app.mover.recover_interrupted();
    assert!(!e.b.fs.real(APP).exists());
    assert!(hidden(&e.b).join("src/main.rs").exists() && record(&e.b).is_some());
}

#[test]
fn ac_0009_17_lost_reservation() {
    for extend_fails in [false, true] {
        let e = env();
        let (b, clock, net) = (e.b.clone(), e.w.clock.clone(), e.w.net.clone());
        e.at("compare", 1, move || {
            use moyai::foundation::infrastructure::platform::Clock;
            if extend_fails {
                net.block(B, "/peer/extend");
                clock.sleep(Duration::from_secs(90));
            } else {
                b.update(|n| n.reservation = None);
            }
        });
        let code = e.mv("app", A);
        println!("実際: 延長の失敗={extend_fails}：終了コード={code}");
        assert_eq!(code, 1);
        assert!(hidden(&e.b).join("src/main.rs").exists() && record(&e.b).is_some());
        assert!(!e.b.fs.real(APP).exists() && !e.a.fs.real(APP).exists());
    }
}

#[test]
fn ac_0009_18_unmounted() {
    for step in ["copy", "compare"] {
        let e = env();
        let (a, point) = (e.a.clone(), branch(&e.b));
        e.at(step, 1, move || a.runner.unmount(&point));
        let code = e.mv("app", A);
        println!("実際: {step}：終了コード={code}");
        assert_eq!(code, 1);
        assert!(hidden(&e.b).join("src/main.rs").exists() && record(&e.b).is_some());
        assert!(!e.b.fs.real(APP).exists() && !e.a.fs.real(APP).exists());
    }
}
