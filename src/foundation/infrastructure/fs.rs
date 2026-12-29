//! ファイルの読み書き。ルートのディレクトリを差し替えられる（テストは一時ディレクトリにする）。
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Fs {
    root: PathBuf,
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
        if let Some(parent) = real.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = PathBuf::from(format!("{}.tmp{}", real.display(), std::process::id()));
        let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&tmp)?;
        file.write_all(content)?;
        file.sync_all()?;
        fs::rename(tmp, real)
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
        fs::create_dir_all(self.real(path))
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
