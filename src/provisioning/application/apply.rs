//! 適用（POL-0102-APPLY-ORDER）：mergerfs → ファイアウォール → NFS の公開 → 他の PC のディスク → 共有ストレージ
use super::{Budget, PlacedUnit, Provisioner, UNIT_DIR};
use crate::provisioning::domain::*;
use std::net::Ipv4Addr;
use std::time::Duration;

const EXPORTS: &str = "/etc/exports.d/moyai.exports";
pub(crate) const DROPIN_DIR: &str = "/etc/systemd/system/nfs-server.service.d";
pub(crate) const DROPIN: &str = "/etc/systemd/system/nfs-server.service.d/moyai-mountd.conf";
/// 切り離しの umount の上限
pub(crate) const UMOUNT_LIMIT: Duration = Duration::from_secs(1);
const PROBE_LIMIT: Duration = Duration::from_secs(2);

impl Provisioner {
    pub(crate) fn apply_role(
        &self,
        role: Role,
        config: &PoolConfig,
        self_ip: Ipv4Addr,
    ) -> Result<Vec<String>, String> {
        let budget = self.budget();
        let storage = role == Role::Storage;
        let pool = PoolUnit {
            pool_dir: config.pool_dir.clone(),
            branches: BranchSet {
                local_branch: storage.then(|| format!("{}/{DATA_SUBDIR}", config.disk_dir)),
                remotes: config
                    .storage_peers(self_ip)
                    .into_iter()
                    .map(|ip| BranchMount::new(ip, &config.branch_dir))
                    .collect(),
            },
            min_free: config.min_free.to_string(),
        };
        // 共有ストレージのパスが変わるときは、何も変える前にマウントを解除できるか確認する
        let moved: Vec<PlacedUnit> = self
            .units("mergerfs")
            .into_iter()
            .filter(|u| u.value("Where") != Some(&config.pool_dir))
            .collect();
        for unit in &moved {
            let path = unit.value("Where").unwrap_or_default();
            if !budget.succeeds("systemctl", &["stop", &unit.name]) {
                return Err(format!(
                    "{path} をマウントし直せません。{path} を使っているプログラムを停止して、もう一度実行してください"
                ));
            }
        }

        self.release_moved(&budget, &pool)?;

        let mut lines = self.ensure_packages(&budget, config.mergerfs_version.as_deref())?;
        let lan = config.lan_range.to_string();
        let mut rules = Vec::new();
        if storage {
            rules.push(FirewallRule::nfs(&lan));
        }
        rules.push(FirewallRule::web(&lan));
        lines.extend(self.set_rules(&budget, &rules)?);
        if storage {
            self.export(&budget, config, self_ip)?;
        } else {
            self.unexport(&budget)?;
        }
        let removed = self.place_branches(&budget, &pool.branches, &config.disk_dir)?;
        self.place_pool(&budget, &pool, &moved)?;
        // 束ねるディスクから外した後で、マウントを解除する
        self.remove_branches(&budget, &removed)?;

        let mut provision = NodeProvision::default();
        let _event = if storage {
            provision.apply_storage(pool.branches)
        } else {
            provision.apply_client(pool.branches)
        };
        Ok(lines)
    }

    /// 他の PC のディスクのマウント先が変わるときは、何も変える前にマウントを解除する。
    /// 使用中なら強制せず、適用の失敗にする
    fn release_moved(&self, budget: &Budget, pool: &PoolUnit) -> Result<(), String> {
        let mut stopped: Vec<String> = Vec::new();
        for unit in self.units("nfs4") {
            let point = unit.value("Where").unwrap_or_default();
            let Some(ip) = unit.value("What").and_then(|w| w.split_once(':')?.0.parse::<Ipv4Addr>().ok()) else {
                continue;
            };
            let moved = pool.branches.remotes.iter().any(|b| b.ip == ip && b.mount_point != point);
            // 応答しない PC のマウントは、後で切り離す
            if !moved || !self.mounted(point) || !self.platform.host.can_connect(ip, NFS_PORT, PROBE_LIMIT) {
                continue;
            }
            if !budget.succeeds("systemctl", &["stop", &unit.name]) {
                for name in &stopped {
                    let _ = budget.run("systemctl", &["start", name]);
                }
                return Err(format!(
                    "{point} をマウントし直せません。{} を使っているプログラムを停止して、もう一度実行してください",
                    self.units("mergerfs").first().and_then(|u| u.value("Where").map(str::to_string)).unwrap_or(pool.pool_dir.clone())
                ));
            }
            stopped.push(unit.name.clone());
        }
        Ok(())
    }

    fn export(&self, budget: &Budget, config: &PoolConfig, self_ip: Ipv4Addr) -> Result<(), String> {
        // シェルを通さないので、パスは 1 つの引数のまま渡る
        budget.check("mkdir", &["-p", "--", &config.disk_dir])?;
        let data = format!("{}/{DATA_SUBDIR}", config.disk_dir);
        self.platform.fs.create_dir_all(&data).map_err(|e| format!("{data} を作れません（{e}）"))?;
        let rule = ExportRule {
            path: config.disk_dir.clone(),
            clients: config.joined().filter(|ip| *ip != self_ip).collect(),
        };
        self.put(EXPORTS, &rule.content())?;
        let enforce = budget.run("getenforce", &[]);
        if enforce.is_ok_and(|o| o.success() && o.stdout.trim() != "Disabled") {
            // setsebool -P は時間がかかるので、未設定のときだけ実行する
            let on = budget.run("getsebool", &["nfs_export_all_rw"])?.stdout.contains("--> on");
            if !on {
                budget.check("setsebool", &["-P", "nfs_export_all_rw", "on"])?;
            }
        }
        // Fedora 45 では nfs-server だけだと mountd が起動せず、マウントが応答しなくなる
        let dropin = format!("{MARKER}\n[Unit]\nWants=nfs-mountd.service\nAfter=nfs-mountd.service\n");
        if self.put(DROPIN, &dropin)? {
            budget.check("systemctl", &["daemon-reload"])?;
        }
        budget.check("systemctl", &["enable", "--now", "nfs-server"])?;
        budget.check("systemctl", &["start", "nfs-mountd"])?;
        budget.check("exportfs", &["-ra"])?;
        Ok(())
    }

    pub(crate) fn unexport(&self, budget: &Budget) -> Result<(), String> {
        if self.managed(DROPIN).is_some() {
            self.delete(DROPIN)?;
            self.platform.fs.remove_empty_dir(DROPIN_DIR);
            budget.check("systemctl", &["daemon-reload"])?;
        }
        if self.managed(EXPORTS).is_some() {
            self.delete(EXPORTS)?;
            budget.check("exportfs", &["-ra"])?;
        }
        Ok(())
    }

    /// 他の PC のディスクの mount ユニットを置く。戻り値は、不要になったユニット
    fn place_branches(
        &self,
        budget: &Budget,
        branches: &BranchSet,
        disk_dir: &str,
    ) -> Result<Vec<PlacedUnit>, String> {
        let mut existing = self.units("nfs4");
        let mut new = Vec::new();
        // (ディスク, 書き換える前の内容)
        let mut changed = Vec::new();
        let result = (|| {
            for branch in &branches.remotes {
                let old = existing.iter().position(|u| u.name == branch.unit.0).map(|i| existing.remove(i));
                self.platform
                    .fs
                    .create_dir_all(&branch.mount_point)
                    .map_err(|e| format!("{} を作れません（{e}）", branch.mount_point))?;
                let path = format!("{UNIT_DIR}/{}", branch.unit);
                if old.is_none() && self.platform.fs.exists(&path) && self.managed(&path).is_none() {
                    return Err(format!("{path} は moyai が置いたものではないので、上書きしません"));
                }
                if self.put(&path, &branch.unit_content(disk_dir))? {
                    match old {
                        Some(old) => changed.push((branch, old.content)),
                        None => new.push(branch),
                    }
                }
            }
            if !branches.remotes.is_empty() {
                budget.check("systemctl", &["daemon-reload"])?;
            }
            for branch in &branches.remotes {
                budget.check("systemctl", &["enable", &branch.unit.0])?;
            }
            // INV-0105-START-NEW-UNITS-ONLY：起動の失敗は監視に任せる
            while let Some((branch, _)) = changed.first() {
                if self.platform.host.can_connect(branch.ip, NFS_PORT, PROBE_LIMIT) {
                    budget.check("systemctl", &["stop", &branch.unit.0])?;
                    let _ = budget.run("systemctl", &["start", &branch.unit.0]);
                } else {
                    let _ = budget.run_for(UMOUNT_LIMIT, "umount", &["-f", "-l", &branch.mount_point]);
                }
                changed.remove(0);
            }
            Ok(())
        })();
        if let Err(e) = result {
            // マウントし直せていないユニットは元の内容に戻し、次の適用で起動し直せるようにする
            for (branch, content) in &changed {
                self.put(&format!("{UNIT_DIR}/{}", branch.unit), content)?;
            }
            if !changed.is_empty() {
                let _ = budget.run("systemctl", &["daemon-reload"]);
            }
            return Err(e);
        }
        for branch in new {
            let _ = budget.run("systemctl", &["start", &branch.unit.0]);
        }
        Ok(existing)
    }

    pub(crate) fn remove_branches(&self, budget: &Budget, units: &[PlacedUnit]) -> Result<(), String> {
        for unit in units {
            let point = unit.value("Where").unwrap_or_default();
            if self.mounted(point) {
                let _ = budget.run_for(UMOUNT_LIMIT, "umount", &["-f", "-l", point]);
            }
            let _ = budget.run("systemctl", &["disable", "--now", &unit.name]);
            self.delete(&format!("{UNIT_DIR}/{}", unit.name))?;
            self.platform.fs.remove_empty_dir(point);
        }
        if !units.is_empty() {
            budget.check("systemctl", &["daemon-reload"])?;
        }
        Ok(())
    }

    fn place_pool(&self, budget: &Budget, pool: &PoolUnit, moved: &[PlacedUnit]) -> Result<(), String> {
        for unit in moved {
            let _ = budget.run("systemctl", &["disable", &unit.name]);
            self.delete(&format!("{UNIT_DIR}/{}", unit.name))?;
        }
        self.platform
            .fs
            .create_dir_all(&pool.pool_dir)
            .map_err(|e| format!("{} を作れません（{e}）", pool.pool_dir))?;
        let name = pool.name().0;
        let path = format!("{UNIT_DIR}/{name}");
        if self.platform.fs.exists(&path) && self.managed(&path).is_none() {
            return Err(format!("{path} は moyai が置いたものではないので、上書きしません"));
        }
        self.put(&path, &pool.content())?;
        budget.check("systemctl", &["daemon-reload"])?;
        budget.check("systemctl", &["enable", &name])?;
        if self.mounted(&pool.pool_dir) {
            // INV-0106-NO-REMOUNT-POOL：マウントしたまま置き換える
            let control = self.platform.fs.real(&format!("{}/.mergerfs", pool.pool_dir));
            for (key, value) in [
                ("user.mergerfs.branches", pool.branches.branches()),
                ("user.mergerfs.minfreespace", pool.min_free.clone()),
            ] {
                self.platform
                    .host
                    .set_xattr(&control, key, &value)
                    .map_err(|e| format!("{} の {key} を変えられません（{e}）", pool.pool_dir))?;
            }
        } else {
            budget.check("systemctl", &["start", &name])?;
        }
        Ok(())
    }
}
