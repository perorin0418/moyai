//! この PC のプロセスが、プロジェクトのファイルを使っているかを調べる（POL-0103-ANSWER-IN-USE）
use crate::foundation::infrastructure::platform::{mounts, Platform};
use crate::membership::application::ports::InUsePort;
use crate::provisioning::domain::*;
use nix::sys::stat::makedev;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// （デバイス番号・inode 番号）
type FileIds = HashSet<(u64, u64)>;

pub struct InUseChecker {
    platform: Platform,
    /// 移動の識別子ごとの、名前を変える前に集めた組
    before: Mutex<HashMap<String, FileIds>>,
}

fn gone(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound) || e.raw_os_error() == Some(nix::libc::ESRCH)
}

fn under(path: &str, root: &str) -> bool {
    path.strip_prefix(root).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `path` とその下の全ファイルの組を集める。無いパスは飛ばす
fn collect(path: &Path, ids: &mut FileIds) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if gone(&e) || e.kind() == ErrorKind::NotADirectory => return Ok(()),
        Err(e) => return Err(e),
    };
    ids.insert((meta.dev(), meta.ino()));
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            collect(&entry?.path(), ids)?;
        }
    }
    Ok(())
}

impl InUseChecker {
    pub fn new(platform: Platform) -> Self {
        InUseChecker { platform, before: Mutex::new(HashMap::new()) }
    }

    /// 共有ストレージ・各ディスクの pool-data・moyai-move から見えるプロジェクトのパス
    fn views(&self, config: &PoolConfig, self_ip: Ipv4Addr, project: &str, move_id: &str) -> Vec<PathBuf> {
        let mut disks: Vec<String> = config
            .storage_peers(self_ip)
            .into_iter()
            .map(|ip| BranchMount::new(ip, &config.branch_dir).mount_point)
            .collect();
        if config.role_of(self_ip) == Role::Storage {
            disks.push(config.disk_dir.clone());
        }
        let mut paths = vec![format!("{}/{project}", config.pool_dir)];
        for disk in disks {
            paths.push(format!("{disk}/{DATA_SUBDIR}/{project}"));
            paths.push(format!("{disk}/moyai-move/{move_id}/data"));
        }
        paths.iter().map(|p| self.platform.fs.real(p)).collect()
    }

    /// プロセス 1 つが使っているか。終了したプロセスは使っていないとする
    fn uses(&self, dir: &Path, ids: &FileIds, roots: &[String]) -> io::Result<bool> {
        // デバイス番号が一致しないファイルシステム（btrfs）もあるので、パスでも調べる
        let under_pool = |path: &str| {
            let path = path.strip_suffix(" (deleted)").unwrap_or(path);
            roots.iter().any(|root| under(path, root))
        };
        let mut links = vec![dir.join("cwd"), dir.join("root"), dir.join("exe")];
        match fs::read_dir(dir.join("fd")) {
            Ok(entries) => {
                for entry in entries {
                    links.push(entry?.path());
                }
            }
            Err(e) if gone(&e) => {}
            Err(e) => return Err(e),
        }
        for link in links {
            match fs::read_link(&link) {
                Ok(target) if under_pool(&target.to_string_lossy()) => return Ok(true),
                Ok(_) => {}
                Err(e) if gone(&e) => continue,
                Err(e) => return Err(e),
            }
            // 同じファイルを別の場所（コンテナやバインドマウント）で開いた場合は、番号で見つける。
            // 読めないファイル（ほかのユーザーの FUSE など）は、プロジェクトのファイルではない
            if fs::metadata(&link).is_ok_and(|m| ids.contains(&(m.dev(), m.ino()))) {
                return Ok(true);
            }
        }
        let maps = match fs::read_to_string(dir.join("maps")) {
            Ok(text) => text,
            Err(e) if gone(&e) => return Ok(false),
            Err(e) => return Err(e),
        };
        Ok(maps.lines().any(|line| {
            let mut fields = line.splitn(6, ' ').skip(3);
            let (Some(device), Some(inode)) = (fields.next(), fields.next()) else { return false };
            let path = fields.next().unwrap_or("").trim_start();
            let number = |s: &str| u64::from_str_radix(s, 16).ok();
            let id = device
                .split_once(':')
                .and_then(|(major, minor)| Some(makedev(number(major)?, number(minor)?)))
                .zip(inode.parse::<u64>().ok());
            under_pool(path) || id.is_some_and(|id| id.1 != 0 && ids.contains(&id))
        }))
    }

    fn scan(&self, ids: &FileIds, roots: &[String]) -> io::Result<bool> {
        let proc_dir = self.platform.fs.real("/proc");
        let own = std::process::id().to_string();
        for entry in fs::read_dir(proc_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.bytes().all(|b| b.is_ascii_digit()) || name == own {
                continue;
            }
            let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
            if matches!(comm.trim(), "mergerfs" | "nfsd" | "moyai") {
                continue;
            }
            if self.uses(&entry.path(), ids, roots)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl InUsePort for InUseChecker {
    fn check(
        &self,
        config: &PoolConfig,
        self_ip: Ipv4Addr,
        project: &str,
        move_id: &str,
        renamed: bool,
    ) -> Result<bool, String> {
        ProjectName::parse(project)?;
        ProjectName::parse(move_id)?;
        // ほかの PC のディスクの中にあるマウントは、そのディスクを持つ PC だけが分かる
        if config.role_of(self_ip) == Role::Storage {
            let inside = [
                format!("{}/{DATA_SUBDIR}/{project}", config.disk_dir),
                format!("{}/moyai-move/{move_id}/data", config.disk_dir),
            ];
            if let Some((point, _)) =
                mounts(&self.platform.fs).into_iter().find(|(p, _)| inside.iter().any(|root| under(p, root)))
            {
                return Err(format!("{point} にマウントがあります"));
            }
        }
        let mut ids = FileIds::new();
        let views = self.views(config, self_ip, project, move_id);
        let mut roots: Vec<String> = views.iter().map(|p| p.display().to_string()).collect();
        roots.push(format!("{}/{project}", config.pool_dir));
        for path in views {
            collect(&path, &mut ids).map_err(|e| format!("{} を調べられません（{e}）", path.display()))?;
        }
        {
            let mut before = self.before.lock().map_err(|e| e.to_string())?;
            if renamed {
                let prior = before.get(move_id).ok_or("名前を変える前に調べた結果がありません")?;
                ids.extend(prior.iter().copied());
            } else {
                before.insert(move_id.to_string(), ids.clone());
            }
        }
        self.scan(&ids, &roots).map_err(|e| format!("プロセスを調べられません（{e}）"))
    }
}
