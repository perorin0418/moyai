//! ファイルの読み書き。ルートのディレクトリを差し替えられる（テストは一時ディレクトリにする）。
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct Fs {
    root: PathBuf,
}

/// 無いディレクトリを作る。作ったものの権限は、umask に左右されず 0755 にする
fn make_dirs(path: &Path) -> io::Result<()> {
    let missing: Vec<&Path> =
        path.ancestors().take_while(|p| !p.as_os_str().is_empty() && !p.exists()).collect();
    fs::create_dir_all(path)?;
    for dir in missing {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// ファイルロック。値を落とすと解除する
pub struct FileLock {
    _file: nix::fcntl::Flock<File>,
}

impl Fs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Fs { root: root.into() }
    }

    /// OS 上の絶対パスを、ルートの下の実際のパスにする
    pub fn real(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    pub fn exists(&self, path: &str) -> bool {
        self.real(path).exists()
    }

    pub fn read(&self, path: &str) -> io::Result<Option<String>> {
        match fs::read_to_string(self.real(path)) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 一時ファイルに書いてから名前を変え、途中の内容が見えないようにする
    pub fn write(&self, path: &str, content: &[u8]) -> io::Result<()> {
        let real = self.real(path);
        let parent = real.parent().unwrap_or(Path::new("/"));
        make_dirs(parent)?;
        // プロセスの中の別のスレッドとも重ならない名前にする
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = PathBuf::from(format!("{}.tmp{}-{sequence}", real.display(), std::process::id()));
        let written = (|| {
            let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&tmp)?;
            // umask に左右されないようにする
            file.set_permissions(fs::Permissions::from_mode(0o644))?;
            file.write_all(content)?;
            file.sync_all()?;
            fs::rename(&tmp, &real)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written?;
        // 名前の変更も、電源が切れた後に残るようにする
        File::open(parent)?.sync_all()
    }

    pub fn remove(&self, path: &str) -> io::Result<()> {
        match fs::remove_file(self.real(path)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// 空のディレクトリだけを削除する
    pub fn remove_empty_dir(&self, path: &str) {
        let _ = fs::remove_dir(self.real(path));
    }

    pub fn create_dir_all(&self, path: &str) -> io::Result<()> {
        make_dirs(&self.real(path))
    }

    pub fn list(&self, path: &str) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.real(path)) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        names
    }

    pub fn lock(&self, path: &str) -> io::Result<FileLock> {
        let real = self.real(path);
        fs::create_dir_all(real.parent().unwrap_or(Path::new("/")))?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(real)?;
        nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusive)
            .map(|f| FileLock { _file: f })
            .map_err(|(_, e)| io::Error::from(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_from_threads_do_not_collide_and_ignore_umask() {
        let dir = tempfile::tempdir().unwrap();
        let fs = Fs::new(dir.path());
        let old = nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20 {
                        fs.write("/etc/moyai/x", b"content").unwrap();
                    }
                });
            }
        });
        nix::sys::stat::umask(old);
        let mode = |p: &str| std::fs::metadata(fs.real(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("/etc/moyai/x"), mode("/etc/moyai"), mode("/etc")), (0o644, 0o755, 0o755));
        assert_eq!(fs.list("/etc/moyai"), ["x"]);
    }
}
