//! 環境契約のうち、テストで確かめるもの（本物の mergerfs を使う）。
//! root・/dev/fuse・mergerfs が要るので、通常の cargo test では実行しない。
//! CI（.github/workflows/sdh-environment.yml）の特権付きの Fedora のコンテナで
//! `cargo test --test environment -- --include-ignored` として実行する。
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const OPTIONS: &str =
    "allow_other,category.create=epmfs,minfreespace=1M,moveonenospc=true,inodecalc=path-hash,fsname=pool";
const MIB: u64 = 1 << 20;

fn run(program: &str, args: &[&str]) {
    let status = Command::new(program).args(args).status().unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(status.success(), "{program} {args:?}");
}

/// 一時ディレクトリの中の、大きさを指定した tmpfs と mergerfs のマウント。終わったら解除する
struct Mounts {
    root: tempfile::TempDir,
    mounted: Vec<PathBuf>,
}

impl Mounts {
    fn new() -> Self {
        Mounts { root: tempfile::tempdir().unwrap(), mounted: Vec::new() }
    }

    fn disk(&mut self, name: &str, size_mib: u64) -> PathBuf {
        let path = self.root.path().join(name);
        fs::create_dir(&path).unwrap();
        run("mount", &["-t", "tmpfs", "-o", &format!("size={size_mib}m"), "tmpfs", path.to_str().unwrap()]);
        self.mounted.push(path.clone());
        path
    }

    fn pool(&mut self, branches: &[&Path]) -> PathBuf {
        let path = self.root.path().join("pool");
        fs::create_dir(&path).unwrap();
        let list = branches.iter().map(|b| b.to_str().unwrap()).collect::<Vec<_>>().join(":");
        run("mergerfs", &["-o", OPTIONS, &list, path.to_str().unwrap()]);
        self.mounted.push(path.clone());
        path
    }
}

impl Drop for Mounts {
    fn drop(&mut self) {
        for path in self.mounted.iter().rev() {
            let _ = Command::new("umount").arg("-l").arg(path).status();
        }
    }
}

fn set(pool: &Path, name: &str, value: &str) {
    xattr::set(pool.join(".mergerfs"), name, value.as_bytes()).unwrap();
}

#[test]
#[ignore = "root・/dev/fuse・mergerfs が要る"]
fn env_0005_mergerfs_skip() {
    // ENV-0005-MERGERFS-SKIP
    let mut m = Mounts::new();
    let a = m.disk("a", 64);
    let missing = m.root.path().join("not-mounted/pool-data");
    let pool = m.pool(&[&a, &missing]);
    fs::write(pool.join("file"), "x").unwrap();
    println!("実際: a に作られた={}、無いパスが作られた={}", a.join("file").exists(), missing.exists());
    assert!(a.join("file").exists());
    assert!(!missing.exists());
}

#[test]
#[ignore = "root・/dev/fuse・mergerfs が要る"]
fn env_0006_mergerfs_epmfs() {
    // ENV-0006-MERGERFS-EPMFS
    let mut m = Mounts::new();
    let small = m.disk("small", 64);
    let big = m.disk("big", 256);
    let biggest = m.disk("biggest", 512);
    for disk in [&small, &big] {
        fs::create_dir(disk.join("project")).unwrap();
    }
    let pool = m.pool(&[&small, &big, &biggest]);
    fs::write(pool.join("project/file"), "x").unwrap();
    let placed: Vec<bool> = [&small, &big, &biggest].iter().map(|d| d.join("project/file").exists()).collect();
    println!("実際: small・big・biggest に作られた={placed:?}");
    assert_eq!(placed, [false, true, false]);
}

#[test]
#[ignore = "root・/dev/fuse・mergerfs が要る"]
fn env_0008_mergerfs_branches() {
    // ENV-0008-MERGERFS-BRANCHES
    let mut m = Mounts::new();
    let a = m.disk("a", 64);
    let b = m.disk("b", 64);
    fs::write(b.join("from-b"), "b").unwrap();
    let pool = m.pool(&[&a]);
    let mut open = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(pool.join("used")).unwrap();
    open.write_all(b"before").unwrap();
    assert!(!pool.join("from-b").exists());
    set(&pool, "user.mergerfs.branches", &format!("{}:{}", a.display(), b.display()));
    open.write_all(b" after").unwrap();
    open.seek(SeekFrom::Start(0)).unwrap();
    let mut text = String::new();
    open.read_to_string(&mut text).unwrap();
    println!("実際: 使用中のファイル={text:?}、追加したディスクのファイルが見える={}", pool.join("from-b").exists());
    assert_eq!(text, "before after");
    assert!(pool.join("from-b").exists());
}

#[test]
#[ignore = "root・/dev/fuse・mergerfs が要る"]
fn env_0012_mergerfs_minfree() {
    // ENV-0012-MERGERFS-MINFREE
    let mut m = Mounts::new();
    let small = m.disk("small", 64);
    let big = m.disk("big", 256);
    fs::create_dir(small.join("project")).unwrap();
    let pool = m.pool(&[&small, &big]);
    fs::write(pool.join("project/before"), "x").unwrap();
    // small の空きより大きい下限にすると、project のある唯一のディスクが選べなくなる
    set(&pool, "user.mergerfs.minfreespace", &(128 * MIB).to_string());
    let after = fs::write(pool.join("project/after"), "x");
    println!("実際: 変える前に作れた={}、変えた後={after:?}", small.join("project/before").exists());
    assert!(small.join("project/before").exists());
    assert!(after.is_err());
}
