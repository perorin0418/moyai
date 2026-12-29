//! FEAT-0001-INSTALL：最初の 1 台で共有ストレージを始める
mod support;
use moyai::foundation::infrastructure::command::{CommandRunner, ProcessRunner};
use moyai::membership::domain::{Role, PoolId};
use std::time::Duration;
use support::*;

const B_UNIT: &str = "mnt-branches-192.168.1.11.mount";
const POOL_UNIT: &str = "mnt-pool.mount";
const RPM_2411: &str = "mergerfs-2.41.1-1.fc45.x86_64.rpm";

fn first(toml: &str) -> (World, Node) {
    let w = World::new();
    let a = w.node(A);
    a.runner.state.lock().unwrap().daemon_active = false;
    a.moyai_toml(toml);
    (w, a)
}

fn without_mergerfs(node: &Node) {
    node.runner.state.lock().unwrap().mergerfs = None;
}

fn official_release(node: &Node) {
    node.web.release("trapexit/mergerfs", OFFICIAL_API, "2.41.1", RPM_2411);
}

#[test]
fn ac_0001_01_first_install() {
    let (_w, a) = first(INSTALL_TOML);
    let code = a.command(&["install"]);
    let state = a.state();
    let config = state.confirmed.clone().unwrap();
    let id = state.pool_id.clone().unwrap_or(PoolId(String::new()));
    let b = config.member(ip(B)).unwrap();
    println!("実際: 変更の番号={}、識別子={}、192.168.1.11={b:?}", config.revision, id.0);
    assert_eq!(code, 0);
    assert_eq!(config.revision.0, 1);
    assert_eq!(uuid::Uuid::parse_str(&id.0).unwrap().get_version_num(), 4);
    assert!(!b.joined);
    assert_eq!(b.role, Role::Storage);
    assert!(a.out.text().contains("192.168.1.11 を参加待ちにしました"));
    assert!(a.runner.ran("systemctl enable --now moyai.service"));
}

#[test]
fn ac_0001_02_apply_order() {
    let w = World::new();
    let a = w.node(A);
    without_mergerfs(&a);
    official_release(&a);
    a.set_member(&two(1));
    a.apply(&two(1)).unwrap();
    let order = [
        "dnf install -y",
        "firewall-cmd",
        "exportfs -ra",
        "systemctl start mnt-branches-192.168.1.11.mount",
        "systemctl start mnt-pool.mount",
    ]
    .map(|c| a.runner.position(c).unwrap_or_else(|| panic!("{c} がありません")));
    let exports = a.read("/etc/exports.d/moyai.exports").unwrap();
    let branch = a.unit(B_UNIT).unwrap();
    let pool = a.unit(POOL_UNIT).unwrap();
    println!("実際: コマンドの順の位置={order:?}、公開={exports:?}");
    println!("実際: ブランチのユニット={branch:?}、共有ストレージのユニット={pool:?}");
    assert!(order.windows(2).all(|w| w[0] < w[1]));
    let clients: Vec<&str> = exports.lines().skip(1).flat_map(|l| l.split(' ').skip(1)).collect();
    assert_eq!(clients, ["192.168.1.11(rw,sync,no_subtree_check,no_root_squash)"]);
    assert!(branch.contains("nfsvers=4.2,soft,timeo=100,retrans=5,addr=192.168.1.11"));
    assert!(pool.contains("What=/srv/pool/pool-data:/mnt/branches/192.168.1.11/pool-data\n"));
}

#[test]
fn ac_0001_03_mergerfs_official() {
    let (_w, a) = first(INSTALL_TOML);
    without_mergerfs(&a);
    official_release(&a);
    assert_eq!(a.command(&["install"]), 0);
    let dnf = a.runner.lines().into_iter().find(|l| l.starts_with("dnf install")).unwrap();
    println!("実際: dnf={dnf}");
    assert!(dnf.ends_with(RPM_2411));
    assert!(a.out.text().contains("公式の GitHub Releases から mergerfs 2.41.1 を入れました"));
}

#[test]
fn ac_0001_04_mergerfs_from_moyai_releases() {
    let (_w, a) = first(INSTALL_TOML);
    without_mergerfs(&a);
    a.runner.state.lock().unwrap().arch = "aarch64".into();
    a.web.page(OFFICIAL_API, 200, r#"[{"tag_name":"2.42.0","assets":[{"name":"mergerfs-2.42.0-1.fc45.x86_64.rpm"}]}]"#);
    a.web.release("perorin0418/moyai", OWN_API, "v0.1.0", "mergerfs-2.42.0-1.fc45.aarch64.rpm");
    assert_eq!(a.command(&["install"]), 0);
    println!("実際: 取得した URL={:?}", a.web.requested());
    assert!(a.web.requested().iter().any(|u| u
        == "https://github.com/perorin0418/moyai/releases/download/v0.1.0/mergerfs-2.42.0-1.fc45.aarch64.rpm"));
    assert!(a.out.text().contains("moyai の GitHub Releases から mergerfs 2.42.0 を入れました"));
}

#[test]
fn ac_0001_05_mergerfs_pinned() {
    let (_w, a) = first(&format!("{INSTALL_TOML}mergerfs_version = \"2.41.1\"\n"));
    without_mergerfs(&a);
    let url = format!("https://github.com/trapexit/mergerfs/releases/download/2.41.1/{RPM_2411}");
    a.web.page(&url, 200, "rpm");
    assert_eq!(a.command(&["install"]), 0);
    println!("実際: 取得した URL={:?}", a.web.requested());
    assert_eq!(a.web.requested(), [url]);
}

#[test]
fn ac_0001_06_mergerfs_already_installed() {
    let (_w, a) = first(INSTALL_TOML);
    a.runner.state.lock().unwrap().mergerfs = Some("2.41.0".into());
    assert_eq!(a.command(&["install"]), 0);
    println!("実際: 取得した URL={:?}、dnf install={}", a.web.requested(), a.runner.ran("dnf install"));
    assert!(a.web.requested().is_empty());
    assert!(!a.runner.ran("dnf install"));
}

#[test]
fn ac_0001_07_no_rpm_anywhere() {
    let (_w, a) = first(INSTALL_TOML);
    without_mergerfs(&a);
    a.web.page(OFFICIAL_API, 200, "[]");
    a.web.page(OWN_API, 200, "[]");
    let code = a.command(&["install"]);
    let state = a.read("/etc/moyai/state.toml");
    println!("実際: state.toml={state:?}");
    assert_eq!(code, 1);
    assert!(a.out.text().contains("この Fedora 向けの mergerfs の RPM がありません"));
    assert!(state.is_none());
}

#[test]
fn ac_0001_08_rate_limit() {
    let (_w, a) = first(INSTALL_TOML);
    without_mergerfs(&a);
    a.web.pages.lock().unwrap().insert(OFFICIAL_API.into(), (403, Some("0".into()), Vec::new()));
    let code = a.command(&["install"]);
    assert_eq!(code, 1);
    assert!(a.out.text().contains("mergerfs_version で mergerfs のバージョンを指定"));
}

#[test]
fn ac_0001_09_member_outside_lan() {
    let (_w, a) = first("lan_range = \"192.168.1.0/24\"\nstorage = [\"192.168.1.10\", \"10.0.0.5\"]\n");
    let code = a.command(&["install"]);
    println!("実際: 実行したコマンド={:?}", a.runner.lines());
    assert_eq!(code, 1);
    assert!(a.out.text().contains("10.0.0.5 は LAN の範囲 192.168.1.0/24 に入っていません"));
    assert!(a.runner.calls().is_empty());
}

#[test]
fn ac_0001_10_mergerfs_version_too_old() {
    let (_w, a) = first(&format!("{INSTALL_TOML}mergerfs_version = \"2.40.2\"\n"));
    let code = a.command(&["install"]);
    println!("実際: 実行したコマンド={:?}", a.runner.lines());
    assert_eq!(code, 1);
    assert!(a.out.text().contains("mergerfs のバージョンは 2.41.0 以上を指定してください"));
    assert!(a.runner.calls().is_empty());
}

#[test]
fn ac_0001_11_prior_record() {
    let (w, a) = first(INSTALL_TOML);
    a.set_left(&two(3));
    w.net.set_down(B, true);
    let before = a.read("/etc/moyai/state.toml");
    let code = a.command(&["install"]);
    let after = a.read("/etc/moyai/state.toml");
    println!("実際: state.toml の変化={}", before != after);
    assert_eq!(code, 1);
    assert!(a.out.text().contains("sudo moyai join"));
    assert!(a.out.text().contains("sudo moyai install --fresh"));
    assert_eq!(before, after);
}

#[test]
fn ac_0001_12_fresh() {
    let (_w, a) = first(INSTALL_TOML);
    a.set_member(&two(7));
    let code = a.command(&["install", "--fresh"]);
    let c = a.confirmed();
    println!("実際: 変更の番号={}、設定={c:?}", c.revision);
    assert_eq!(code, 0);
    assert_eq!(c.revision.0, 1);
    assert_eq!(c.disk_dir, "/srv/pool");
    assert_eq!(c.min_free.to_string(), "10G");
    assert_eq!(c.members.iter().map(|m| (m.ip, m.joined)).collect::<Vec<_>>(), [(ip(A), true), (ip(B), false)]);
    assert_ne!(a.state().pool_id, Some(PoolId(POOL.into())));
}

#[test]
fn ac_0001_13_no_shell_and_timeout() {
    let w = World::new();
    let a = w.node(A);
    let mut config = two(1);
    config.disk_dir = "/srv/pool; touch /tmp/x".into();
    a.set_member(&config);
    a.runner.rule("exportfs", Behavior::Hang);
    let result = a.apply(&config);
    let calls = a.runner.calls();
    let passed = calls.iter().any(|c| c.args.iter().any(|x| x == "/srv/pool; touch /tmp/x"));
    let exportfs = calls.iter().find(|c| c.program == "exportfs").unwrap();
    println!("実際: 引数のまま渡った={passed}、exportfs の上限={:?}、結果={result:?}", exportfs.timeout);
    assert!(passed);
    assert_eq!(exportfs.timeout, Duration::from_secs(10));
    assert!(result.is_err());

    // 本物の実行の実装も、シェルを通さず、上限の時間で停止する
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("x");
    let arg = format!("/srv/pool; touch {}", target.display());
    let out = ProcessRunner.run("printf", &["%s", &arg], Duration::from_secs(10)).unwrap();
    let started = std::time::Instant::now();
    let hung = ProcessRunner.run("sleep", &["5"], Duration::from_millis(200));
    println!(
        "実際: 出力={:?}、ファイルが作られた={}、停止の結果={hung:?}、{:?}",
        out.stdout,
        target.exists(),
        started.elapsed()
    );
    assert_eq!(out.stdout, arg);
    assert!(!target.exists());
    assert!(hung.is_err());
    assert!(started.elapsed() < Duration::from_secs(4));
}

fn repository_file(path: &str) -> String {
    std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap_or_default()
}

#[test]
fn ac_0001_14_release_workflow() {
    let y = repository_file(".github/workflows/release.yml");
    let at = |s: &str| y.find(s).unwrap_or_else(|| panic!("release.yml に {s} がありません"));
    for s in ["tags:", "\"v*\"", "x86_64", "aarch64", "fedora:44", "fedora:45", "build-mergerfs.sh", "rpmbuild"] {
        at(s);
    }
    let (install, mount, publish) = (at("dnf install -y ./"), at("-t mergerfs"), at("gh release"));
    println!("実際: dnf install の位置={install}、マウントの位置={mount}、Releases に置く位置={publish}");
    assert!(install < mount && mount < publish);
}

#[test]
fn ac_0001_15_client_apply() {
    let w = World::new();
    let n = w.node("192.168.1.20");
    let c = config(1, &[("192.168.1.20", false, true), (A, true, true), (B, true, false)]);
    n.set_member(&c);
    n.apply(&c).unwrap();
    let rules = n.runner.state.lock().unwrap().rules_in_firewall.clone();
    println!("実際: 規則={rules:?}、exportfs={}", n.runner.ran("exportfs"));
    assert!(!n.runner.ran("exportfs"));
    assert_eq!(rules.len(), 1);
    assert!(rules.iter().all(|r| r.contains("8740")));
    assert!(n.unit("mnt-branches-192.168.1.10.mount").is_some());
    assert!(n.unit(POOL_UNIT).is_some());
    assert!(n.unit(B_UNIT).is_none());
}

#[test]
fn ac_0001_16_pending_not_exported() {
    let w = World::new();
    let a = w.node(A);
    let c = config(1, &[(A, true, true), (B, true, false)]);
    a.set_member(&c);
    a.runner.mount("/mnt/pool", "fuse.mergerfs");
    a.apply(&c).unwrap();
    let exports = a.read("/etc/exports.d/moyai.exports").unwrap();
    let branches = a.host.xattr("user.mergerfs.branches").unwrap();
    println!("実際: 公開={exports:?}、ブランチ={branches}");
    assert!(!exports.contains(B));
    assert!(!branches.contains(B));
}

#[test]
fn ac_0001_17_new_unit_start_failure() {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(1));
    a.runner.rule("systemctl start mnt-branches-192.168.1.11.mount", Behavior::Fail("connection refused"));
    let result = a.apply(&two(1));
    a.app.monitor.cycle();
    a.app.monitor.wait_remounts();
    let state = a.app.monitor.watches().state_of(ip(B)).unwrap();
    println!("実際: 適用={result:?}、192.168.1.11={}", state.label());
    assert!(result.is_ok());
    assert_eq!(state.label(), "未接続");
}

#[test]
fn ac_0001_18_readme() {
    let readme = repository_file("README.md");
    for item in [
        "IP アドレスを固定",
        "UID を一致",
        "moyai のバージョンを一致",
        "信頼できる LAN",
        "IP アドレスの URL",
        "最大 60 秒",
        "Fedora 44 の aarch64 は確認していません",
        "実機 2 台で測った待ち時間",
        "sudo dnf install",
        "更新",
        "chown",
    ] {
        println!("実際: {item}={}", readme.contains(item));
        assert!(readme.contains(item), "{item}");
    }
}

#[test]
fn ac_0001_19_config_option() {
    let w = World::new();
    let a = w.node(A);
    a.write("/tmp/test/moyai.toml", INSTALL_TOML);
    let code = a.command(&["install", "--config", "/tmp/test/moyai.toml"]);
    let members: Vec<_> = a.confirmed().members.iter().map(|m| (m.ip, m.joined)).collect();
    println!("実際: 参加する PC={members:?}");
    assert_eq!(code, 0);
    assert_eq!(members, [(ip(A), true), (ip(B), false)]);
}

#[test]
fn ac_0001_20_self_option() {
    let (_w, a) = first("lan_range = \"192.168.1.0/24\"\nstorage = [\"192.168.1.10\", \"192.168.1.20\"]\n");
    *a.host.addresses.lock().unwrap() = vec![ip(A), ip("192.168.1.20")];
    let first_code = a.command(&["install"]);
    println!("実際: 1 回目={first_code}、コマンド={:?}", a.runner.lines());
    assert_eq!(first_code, 2);
    assert!(a.out.text().contains("--self"));
    assert!(a.runner.calls().is_empty());
    assert!(a.read("/etc/moyai/state.toml").is_none());
    let second = a.command(&["install", "--self", A]);
    println!("実際: 2 回目={second}、この PC={:?}", a.state().self_ip);
    assert_eq!(second, 0);
    assert_eq!(a.state().self_ip, Some(ip(A)));
}

#[test]
fn ac_0001_21_needs_storage() {
    let (_w, a) = first("lan_range = \"192.168.1.0/24\"\nclients = [\"192.168.1.10\"]\nstorage = [\"192.168.1.11\"]\n");
    let code = a.command(&["install"]);
    println!("実際: コマンド={:?}", a.runner.lines());
    assert_eq!(code, 1);
    assert!(a.out.text().contains("ディスクを提供する PC が 1 台は必要です"));
    assert!(a.runner.calls().is_empty());
    assert!(a.read("/etc/moyai/state.toml").is_none());
}

#[test]
fn ac_0001_22_fresh_failure_keeps_record() {
    let (_w, a) = first(INSTALL_TOML);
    a.set_member(&two(7));
    without_mergerfs(&a);
    let code = a.command(&["install", "--fresh"]);
    let state = a.state();
    println!("実際: 番号={}、識別子={:?}", a.revision(), state.pool_id);
    assert_eq!(code, 1);
    assert_eq!(state.confirmed, Some(two(7)));
    assert_eq!(state.pool_id, Some(PoolId(POOL.into())));
}

#[test]
fn ac_0001_23_rpm_restarts_service() {
    let spec = repository_file("packaging/moyai.spec");
    let line = spec.lines().find(|l| l.contains("%systemd_postun_with_restart"));
    println!("実際: {line:?}");
    assert_eq!(line.map(str::trim), Some("%systemd_postun_with_restart moyai.service"));
}

fn apply_two_with_10g() -> (World, Node) {
    let w = World::new();
    let a = w.node(A);
    a.set_member(&two(1));
    a.apply(&two(1)).unwrap();
    (w, a)
}

#[test]
fn ac_0001_24_pool_mount_unit() {
    // 自分の IP のほうが大きくても、自分のディスクが先頭になる
    let w = World::new();
    let a = w.node(C);
    let c = config(1, &[(B, true, true), (C, true, true)]);
    a.set_member(&c);
    a.apply(&c).unwrap();
    let pool = a.unit(POOL_UNIT).unwrap();
    let branch = a.unit(B_UNIT).unwrap();
    println!("実際: 共有ストレージのユニット={pool:?}");
    println!("実際: ブランチのユニット={branch:?}");
    for line in [
        "Type=mergerfs",
        "What=/srv/pool/pool-data:/mnt/branches/192.168.1.11/pool-data",
        "Options=allow_other,category.create=epff,minfreespace=10G,passthrough.io=rw,cache.files=auto-full,cache.attr=10,cache.entry=10,inodecalc=path-hash,fsname=pool",
        "Wants=network-online.target mnt-branches-192.168.1.11.mount",
        "After=network-online.target remote-fs-pre.target mnt-branches-192.168.1.11.mount",
        "DefaultDependencies=no",
        "Before=remote-fs.target umount.target",
        "Conflicts=umount.target",
        "WantedBy=remote-fs.target",
    ] {
        assert!(pool.lines().any(|l| l == line), "{line}");
    }
    for line in ["Wants=network-online.target", "After=network-online.target", "WantedBy=remote-fs.target"] {
        assert!(branch.lines().any(|l| l == line), "{line}");
    }
    assert!(a.fs.real("/srv/pool/pool-data").is_dir());
}

#[test]
fn ac_0001_32_client_options() {
    let w = World::new();
    let a = w.node(C);
    let c = config(1, &[(B, true, true), (C, false, true)]);
    a.set_member(&c);
    a.apply(&c).unwrap();
    let pool = a.unit(POOL_UNIT).unwrap();
    let options = pool.lines().find_map(|l| l.strip_prefix("Options=")).unwrap().to_string();
    println!("実際: Options={options}");
    assert_eq!(
        options,
        "allow_other,category.create=epmfs,minfreespace=10G,passthrough.io=rw,cache.files=auto-full,cache.attr=10,cache.entry=10,inodecalc=path-hash,fsname=pool"
    );
}

#[test]
fn ac_0001_25_export() {
    let (_w, a) = apply_two_with_10g();
    let exports = a.read("/etc/exports.d/moyai.exports").unwrap();
    println!("実際: 公開={exports:?}");
    assert!(exports.lines().any(|l| l == "/srv/pool 192.168.1.11(rw,sync,no_subtree_check,no_root_squash)"));
    for command in ["setsebool -P nfs_export_all_rw on", "systemctl enable --now nfs-server", "systemctl start nfs-mountd"] {
        assert!(a.runner.ran(command), "{command}");
    }
    let dropin = a.read("/etc/systemd/system/nfs-server.service.d/moyai-mountd.conf").unwrap();
    assert!(dropin.contains("Wants=nfs-mountd.service") && dropin.contains("After=nfs-mountd.service"));
}

#[test]
fn ac_0001_26_units_enabled_for_boot() {
    let (_w, a) = apply_two_with_10g();
    for unit in [B_UNIT, POOL_UNIT] {
        let ran = a.runner.ran(&format!("systemctl enable {unit}"));
        println!("実際: enable {unit}={ran}");
        assert!(ran);
    }
}

#[test]
fn ac_0001_01_hand_written_file_kept() {
    let toml = format!("# 手で書いたコメント\n{INSTALL_TOML}");
    let (_w, a) = first(&toml);
    assert_eq!(a.command(&["install"]), 0);
    let copy = a.fs.list("/etc/moyai").into_iter().find(|n| n.starts_with("moyai.toml.unapplied-"));
    let copy = copy.expect("コピーがありません");
    assert_eq!(a.read(&format!("/etc/moyai/{copy}")).unwrap(), toml);
}

#[test]
fn ac_0001_06_broken_state() {
    let (_w, a) = first(INSTALL_TOML);
    a.write("/etc/moyai/state.toml", "broken = [");
    for command in [&["install"][..], &["install", "--fresh"], &["uninstall"], &["status"], &["apply"]] {
        a.out.clear();
        assert_eq!(a.command(command), 1, "{command:?}");
        assert!(a.out.text().contains("/etc/moyai/state.toml を読み書きできません"), "{command:?}");
    }
    let html = a.get("/");
    assert!(html.contains("この PC の記録を読めません") && !html.contains("参加していません"));
    assert!(a.runner.calls().is_empty());
    assert_eq!(a.read("/etc/moyai/state.toml").as_deref(), Some("broken = ["));
}
