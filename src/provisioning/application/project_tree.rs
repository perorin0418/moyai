//! プロジェクトのディレクトリの下の全ファイルに対する操作：始める前の検査・比較・ディスクへの書き込み・削除
use nix::fcntl::{posix_fadvise, PosixFadviseAdvice};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

/// ディレクトリ自身と下の全ファイルを、相対パスの順に並べる。リンクはたどらない
fn walk(root: &Path) -> Result<BTreeMap<PathBuf, Metadata>, String> {
    let mut out = BTreeMap::new();
    let mut queue = vec![PathBuf::new()];
    while let Some(rel) = queue.pop() {
        let path = if rel.as_os_str().is_empty() { root.to_path_buf() } else { root.join(&rel) };
        let fail = |e: io::Error| format!("{} を読めません（{e}）", rel.display());
        let meta = fs::symlink_metadata(&path).map_err(fail)?;
        if meta.is_dir() {
            for entry in fs::read_dir(&path).map_err(fail)? {
                queue.push(rel.join(entry.map_err(fail)?.file_name()));
            }
        }
        out.insert(rel, meta);
    }
    Ok(out)
}

/// コピーで失われる拡張属性。security.selinux と、NFS がモードから作る system.nfs4_acl は除く
fn extra_xattr(path: &Path) -> Result<Option<String>, String> {
    match xattr::list(path) {
        Ok(names) => Ok(names
            .map(|n| n.to_string_lossy().into_owned())
            .find(|n| n != "security.selinux" && n != "system.nfs4_acl")),
        Err(e) if e.raw_os_error() == Some(nix::libc::EOPNOTSUPP) => Ok(None),
        Err(e) => Err(format!("{} の拡張属性を読めません（{e}）", path.display())),
    }
}

fn join(root: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    }
}

/// 始める前の検査（INV-0110-MOVE-PRECONDITIONS）。戻り値は使っているバイト数。
/// `shown` は理由に出すパス
pub(super) fn inspect(root: &Path, shown: &str) -> Result<u64, String> {
    let mut bytes = 0;
    // (デバイス番号・inode 番号) → (中で見つけた名前の数, リンクの数, 相対パス)
    let mut links: HashMap<(u64, u64), (u64, u64, PathBuf)> = HashMap::new();
    for (rel, meta) in walk(root)? {
        let name = join(Path::new(shown), &rel);
        if let Some(attr) = extra_xattr(&join(root, &rel))? {
            return Err(format!("{} に拡張属性か ACL（{attr}）が付いています", name.display()));
        }
        if !meta.is_dir() && meta.nlink() > 1 {
            let link = links.entry((meta.dev(), meta.ino())).or_insert((0, meta.nlink(), name));
            if link.0 == 0 {
                bytes += meta.blocks() * 512;
            }
            link.0 += 1;
        } else {
            bytes += meta.blocks() * 512;
        }
    }
    match links.values().find(|(inside, total, _)| inside < total) {
        Some((_, _, name)) => Err(format!("{} は、プロジェクトの外にも名前があるハードリンクです", name.display())),
        None => Ok(bytes),
    }
}

/// 名前ごとに、同じ中身を指す最初の名前を対応させる
fn link_groups(tree: &BTreeMap<PathBuf, Metadata>) -> BTreeMap<&Path, &Path> {
    let mut first: HashMap<(u64, u64), &Path> = HashMap::new();
    tree.iter()
        .filter(|(_, m)| !m.is_dir())
        .map(|(rel, m)| (rel.as_path(), *first.entry((m.dev(), m.ino())).or_insert(rel.as_path())))
        .collect()
}

fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    fn fill(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match file.read(&mut buf[filled..])? {
                0 => break,
                n => filled += n,
            }
        }
        Ok(filled)
    }
    loop {
        let (n, m) = (fill(&mut a, &mut x)?, fill(&mut b, &mut y)?);
        if x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// 元と移し先の全ファイルの内容と属性を比較する。
/// 通常のファイルは内容を読み、FIFO・ソケット・デバイスは開かずに種類と属性を比較する
pub(super) fn compare(source: &Path, copy: &Path, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let (a, b) = (walk(source)?, walk(copy)?);
    let differs = |rel: &Path, what: &str| Err(format!("{} の{what}が一致しません", rel.display()));
    if let Some(rel) = a.keys().find(|k| !b.contains_key(*k)).or_else(|| b.keys().find(|k| !a.contains_key(*k))) {
        return differs(rel, "有無");
    }
    for ((rel, x), y) in a.iter().zip(b.values()) {
        if stop() {
            return Err("中止しました".into());
        }
        let kind = x.file_type();
        if kind != y.file_type() || (kind.is_char_device() || kind.is_block_device()) && x.rdev() != y.rdev() {
            return differs(rel, "種類");
        }
        if (x.mode() & 0o7777, x.uid(), x.gid()) != (y.mode() & 0o7777, y.uid(), y.gid()) {
            return differs(rel, "権限か所有者");
        }
        if (x.mtime(), x.mtime_nsec()) != (y.mtime(), y.mtime_nsec()) {
            return differs(rel, "更新日時");
        }
        if let Some(attr) = extra_xattr(&join(source, rel))? {
            return differs(rel, &format!("拡張属性（{attr}）"));
        }
        let (p, q) = (join(source, rel), join(copy, rel));
        let fail = |e: io::Error| format!("{} を読めません（{e}）", rel.display());
        if kind.is_symlink() && fs::read_link(&p).map_err(fail)? != fs::read_link(&q).map_err(fail)? {
            return differs(rel, "リンク先");
        }
        if kind.is_file() && (x.len() != y.len() || !same_content(&p, &q).map_err(fail)?) {
            return differs(rel, "内容");
        }
    }
    if link_groups(&a) != link_groups(&b) {
        return Err("ハードリンクの組が一致しません".into());
    }
    Ok(())
}

fn each_file(root: &Path, f: impl Fn(&File) -> io::Result<()>) -> Result<(), String> {
    for (rel, meta) in walk(root)? {
        if meta.is_file() || meta.is_dir() {
            let path = join(root, &rel);
            File::open(&path)
                .and_then(|file| f(&file))
                .map_err(|e| format!("{} を処理できません（{e}）", rel.display()))?;
        }
    }
    Ok(())
}

/// 全ファイルとディレクトリをディスクに書き込む
pub(super) fn sync(root: &Path) -> Result<(), String> {
    each_file(root, |f| f.sync_all())
}

/// 次の読み込みがディスクや相手の PC から行われるように、ページキャッシュを破棄する
pub(super) fn drop_cache(root: &Path) -> Result<(), String> {
    each_file(root, |f| {
        posix_fadvise(f.as_raw_fd(), 0, 0, PosixFadviseAdvice::POSIX_FADV_DONTNEED).map_err(io::Error::from)
    })
}

/// ディレクトリを中身ごと削除する。別のファイルシステムには入らない。無ければ何もしない
/// `stop` が true になったら、途中で停止する
pub(super) fn remove(root: &Path, stop: &dyn Fn() -> bool) -> Result<(), String> {
    fn inner(path: &Path, device: u64, stop: &dyn Fn() -> bool) -> io::Result<()> {
        if stop() {
            return Err(io::Error::other("中止しました"));
        }
        let meta = fs::symlink_metadata(path)?;
        if meta.dev() != device {
            return Err(io::Error::other(format!("{} はマウントです", path.display())));
        }
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                inner(&entry?.path(), device, stop)?;
            }
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }
    let device = match fs::symlink_metadata(root) {
        Ok(m) => m.dev(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{} を読めません（{e}）", root.display())),
    };
    inner(root, device, stop).map_err(|e| format!("{} を削除できません（{e}）", root.display()))
}
