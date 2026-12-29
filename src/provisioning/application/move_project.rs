//! moyai move：プロジェクトの実体を別の PC のディスクへ移し、中断した移動を後始末する
use super::project_tree as tree;
use crate::foundation::infrastructure::platform::{mounts, termination_requested, Output, Platform};
use crate::membership::application::{Membership, MoveLease};
use crate::provisioning::domain::*;
use std::fs::{self, File};
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 名前を変えてから比較するまでの待ち時間。他の PC は古い名前と属性を最大約 70 秒キャッシュする
/// （INV-0113-WAIT-CACHE-EXPIRY）
const CACHE_EXPIRY: Duration = Duration::from_secs(70);
/// コピーはプロジェクトの大きさに応じて時間がかかるので、実質的に上限を付けない
const COPY_LIMIT: Duration = Duration::from_secs(7 * 24 * 3600);
/// 後始末をやり直す間隔。失敗が続けば、上限まで 2 倍にする（予約を頻繁に取ると、設定の変更が拒まれる）
const RETRY_EVERY: Duration = Duration::from_secs(30);
const RETRY_LIMIT: Duration = Duration::from_secs(3600);
const MOVE_DIR: &str = "moyai-move";

fn same_name(places: &[String]) -> String {
    format!("同じ名前が作られています。どちらも削除も上書きもしません\n{}", places.join("\n"))
}

/// 後始末できなかった理由。Manual は人の判断が要るので、繰り返さない
enum Unrecovered {
    Retry(String),
    Manual(String),
}

impl From<String> for Unrecovered {
    fn from(reason: String) -> Self {
        Unrecovered::Retry(reason)
    }
}

impl Unrecovered {
    fn reason(self) -> String {
        match self {
            Unrecovered::Retry(r) | Unrecovered::Manual(r) => r,
        }
    }
}

/// 各段階の直前に呼ぶ（テストが順序の記録と失敗の再現に使う）
pub type StepHook = Arc<dyn Fn(&str) + Send + Sync>;

pub struct ProjectMover {
    platform: Platform,
    membership: Arc<Membership>,
    out: Arc<dyn Output>,
    pub hook: Mutex<Option<StepHook>>,
    /// 終了を求められた（テスト用。コマンドではシグナルでも分かる）
    pub interrupted: AtomicBool,
}

/// ストレージを提供する PC のディスク。他の PC のディスクは、開いたマウント先を基準に使う
/// （INV-0116-ONLY-REAL-MOUNT）
struct Disk {
    ip: Ipv4Addr,
    local: bool,
    /// この PC から見たパス（マウント先か、共有に提供するディレクトリ）
    shown: String,
    base: PathBuf,
    _open: File,
}

impl Disk {
    fn data(&self, project: &str) -> PathBuf {
        self.base.join(DATA_SUBDIR).join(project)
    }
    fn work(&self, id: &str) -> PathBuf {
        self.base.join(MOVE_DIR).join(id)
    }
    fn exists(&self, project: &str) -> Result<bool, String> {
        Ok(metadata(&self.data(project))?.is_some())
    }
    /// 理由に出すパス
    fn place(&self, rest: &str) -> String {
        format!("{}：{}/{rest}", self.ip, self.shown)
    }
}

fn find(disks: &[Disk], ip: Ipv4Addr) -> Result<&Disk, String> {
    disks.iter().find(|d| d.ip == ip).ok_or_else(|| format!("{ip} はストレージを提供する参加済みの PC ではありません"))
}

/// 無ければ None。調べられないときは、無いとは扱わない
fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} を調べられません（{e}）", path.display())),
    }
}

fn sync_dir(path: &Path) -> Result<(), String> {
    File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{} をディスクに書き込めません（{e}）", path.display()))
}

fn rename(from: &Path, to: &Path) -> Result<(), String> {
    fs::rename(from, to).map_err(|e| format!("{} の名前を変えられません（{e}）", from.display()))
}

fn make_private_dir(path: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| format!("{} を作れません（{e}）", path.display()))
}

fn write_record(source: &Disk, record: &MoveRecord) -> Result<(), String> {
    let dir = source.work(&record.id);
    let (tmp, path) = (dir.join("record.tmp"), dir.join("record.json"));
    let text = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let written = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(&text)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        File::open(&dir)?.sync_all()
    })();
    written.map_err(|e: io::Error| format!("移動の記録を書けません（{e}）"))
}

/// 移動の予約を失ったら、名前の変更・削除・元の名前の復元をしない（REQ-0009-06）
fn require_lease(lease: &MoveLease) -> Result<(), String> {
    if lease.lost() {
        Err("移動の予約を持ち続けられなくなりました".into())
    } else {
        Ok(())
    }
}

/// 予約を持っている間だけ削除する
fn remove(lease: &MoveLease, path: &Path) -> Result<(), String> {
    require_lease(lease)?;
    tree::remove(path, &|| lease.lost())
}

/// 記録と、移し元の作業用のディレクトリを削除する。データが残っていれば何も削除しない
fn delete_record(lease: &MoveLease, source: &Disk, id: &str) -> Result<(), String> {
    require_lease(lease)?;
    let dir = source.work(id);
    if metadata(&dir.join("data"))?.is_some() {
        return Err(format!("{} にデータが残っているので、記録を削除しません", source.place(&format!("{MOVE_DIR}/{id}"))));
    }
    for name in ["record.tmp", "record.json"] {
        if metadata(&dir.join(name))?.is_some() {
            fs::remove_file(dir.join(name)).map_err(|e| format!("移動の記録を削除できません（{e}）"))?;
        }
    }
    match fs::remove_dir(&dir) {
        // 作業用のディレクトリを作る前の中止
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{} を削除できません（{e}）", dir.display())),
        _ => Ok(()),
    }
}

impl ProjectMover {
    pub fn new(platform: Platform, membership: Arc<Membership>, out: Arc<dyn Output>) -> Self {
        ProjectMover { platform, membership, out, hook: Mutex::new(None), interrupted: AtomicBool::new(false) }
    }

    /// 終了コードを返す
    pub fn command(&self, args: &[String]) -> i32 {
        let usage = "使い方：sudo moyai move <プロジェクト> <移し先の PC の IP>";
        let [project, ip] = args else {
            self.out.error(usage);
            return 2;
        };
        let Ok(target) = ip.parse::<Ipv4Addr>() else {
            self.out.error(&format!("「{ip}」は IPv4 アドレスではありません\n{usage}"));
            return 2;
        };
        match self.run(project, target) {
            Ok(()) => 0,
            Err(e) => {
                self.out.error(&e);
                1
            }
        }
    }

    fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst) || termination_requested()
    }

    fn step(&self, name: &str) {
        let hook = self.hook.lock().ok().and_then(|h| h.clone());
        if let Some(hook) = hook {
            hook(name);
        }
    }

    fn mounted(&self, disk: &Disk) -> bool {
        disk.local
            || mounts(&self.platform.fs)
                .iter()
                .rev()
                .find(|(point, _)| *point == disk.shown)
                .is_some_and(|(_, kind)| kind.starts_with("nfs"))
    }

    fn require_mounted(&self, disks: &[&Disk]) -> Result<(), String> {
        match disks.iter().find(|d| !self.mounted(d)) {
            Some(d) => Err(format!("{}：{} がマウントされていません", d.ip, d.shown)),
            None => Ok(()),
        }
    }

    /// 次の段階に進んでよいか
    fn proceed(&self, name: &str, lease: &MoveLease, disks: &[&Disk]) -> Result<(), String> {
        self.step(name);
        if self.interrupted() {
            return Err("終了を求められたので、中止します".into());
        }
        if lease.lost() {
            return Err("移動の予約を持ち続けられなくなりました".into());
        }
        self.require_mounted(disks)
    }

    fn open_disks(&self, config: &PoolConfig, self_ip: Ipv4Addr) -> Result<Vec<Disk>, String> {
        let mut out = Vec::new();
        for member in config.members.iter().filter(|m| m.joined && m.role == Role::Storage) {
            let local = member.ip == self_ip;
            let shown = if local {
                config.disk_dir.clone()
            } else {
                BranchMount::new(member.ip, &config.branch_dir).mount_point
            };
            let fail = || format!("{}：{shown} がマウントされていません", member.ip);
            let open = File::open(self.platform.fs.real(&shown)).map_err(|_| fail())?;
            // マウントが切り離されても、開いた先（相手のディスク）を指し続ける
            let base = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), open.as_raw_fd()));
            let disk = Disk { ip: member.ip, local, shown: shown.clone(), base, _open: open };
            // マウントが無いときのマウント先は空のディレクトリなので、pool-data がある
            if !self.mounted(&disk) || !fs::metadata(disk.base.join(DATA_SUBDIR)).is_ok_and(|m| m.is_dir()) {
                return Err(fail());
            }
            out.push(disk);
        }
        Ok(out)
    }

    /// `name` の移動の記録。None なら全部
    fn records(&self, disks: &[Disk], name: Option<&str>) -> Result<Vec<MoveRecord>, String> {
        let mut out = Vec::new();
        for disk in disks {
            self.require_mounted(&[disk])?;
            let dir = disk.base.join(MOVE_DIR);
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{} を調べられません（{e}）", disk.place(MOVE_DIR))),
            };
            for entry in entries {
                let path = entry.map_err(|e| e.to_string())?.path().join("record.json");
                let text = match fs::read(&path) {
                    Ok(t) => t,
                    // 移し先の作業用のディレクトリには記録が無い
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("移動の記録を読めません（{}：{e}）", disk.ip)),
                };
                let record: MoveRecord = serde_json::from_slice(&text)
                    .map_err(|e| format!("移動の記録が破損しています（{}：{e}）", disk.ip))?;
                if record.source == disk.ip && name.is_none_or(|n| n == record.project) {
                    ProjectName::parse(&record.project)?;
                    ProjectName::parse(&record.id)?;
                    out.push(record);
                }
            }
        }
        Ok(out)
    }

    fn run(&self, name: &str, target: Ipv4Addr) -> Result<(), String> {
        let project = ProjectName::parse(name)?;
        let view = self.membership.view();
        let (Some(config), Some(self_ip), true) = (view.config, view.self_ip, view.participating) else {
            return Err("この PC は参加していません".into());
        };
        if !config.member(target).is_some_and(|m| m.joined && m.role == Role::Storage) {
            return Err(format!("移し先の {target} は、ストレージを提供する参加済みの PC ではありません"));
        }
        let lease = self
            .membership
            .reserve_move()
            .map_err(|lines| format!("移動の予約を取れないので、移しませんでした\n{}", lines.join("\n")))?;
        let disks = self.open_disks(&lease.config, self_ip)?;
        let records = self.records(&disks, Some(project.as_str()))?;
        if !records.is_empty() {
            for record in &records {
                self.recover(&lease, &disks, record).map_err(Unrecovered::reason)?;
            }
            let mut holders = Vec::new();
            for disk in &disks {
                if disk.exists(project.as_str())? {
                    holders.push(disk.ip);
                }
            }
            if holders == [target] {
                self.out.info("移動は完了しています");
                return Ok(());
            }
        }
        let mut aggregate = ProjectMove::default();
        let id = uuid::Uuid::new_v4().to_string();
        let source = match self.check(&lease, &disks, &project, target, &id) {
            Ok(source) => source,
            Err(e) => {
                aggregate.reject_move()?;
                return Err(format!("移しませんでした\n{e}"));
            }
        };
        let (source, dest) = (find(&disks, source)?, find(&disks, target)?);
        let mut record = MoveRecord {
            id,
            project: project.as_str().to_string(),
            runner: self_ip,
            source: source.ip,
            target,
            stage: ProjectMoveState::Copying,
            revision: lease.config.revision.0,
            copy_inode: None,
        };
        aggregate.start_move()?;
        match self.transfer(&lease, &disks, source, dest, &mut record, &mut aggregate) {
            Ok(()) => {
                self.out.info(&format!("{project} を {target} に移しました"));
                Ok(())
            }
            Err(e) if aggregate.state == ProjectMoveState::Published || record.stage == ProjectMoveState::Published => {
                Err(format!(
                    "{e}\n移し先は作成しました。元のデータと移動の記録は残しています：{}",
                    source.place(&format!("{MOVE_DIR}/{}", record.id))
                ))
            }
            Err(e) => {
                let left = self.abort(&lease, &disks, source, dest, &record);
                aggregate.abort_move()?;
                Err(match left {
                    Ok(()) => format!("移しませんでした。元の状態に復元しました\n{e}"),
                    Err(left) => format!("移しませんでした\n{e}\n{left}"),
                })
            }
        }
    }

    /// 始める前の検査（INV-0110-MOVE-PRECONDITIONS）。戻り値は移し元の PC
    fn check(
        &self,
        lease: &MoveLease,
        disks: &[Disk],
        project: &ProjectName,
        target: Ipv4Addr,
        id: &str,
    ) -> Result<Ipv4Addr, String> {
        let name = project.as_str();
        let mut holders: Vec<&Disk> = Vec::new();
        for disk in disks {
            if disk.exists(name)? {
                holders.push(disk);
            }
        }
        let source = match holders.as_slice() {
            [one] => *one,
            [] => return Err(format!("{name} は共有ストレージの直下のディレクトリではありません")),
            many => {
                let places: Vec<String> =
                    many.iter().map(|d| d.place(&format!("{DATA_SUBDIR}/{name}"))).collect();
                return Err(format!("{name} は 2 台以上のディスクにあります（移し先にある場合を含みます）\n{}", places.join("\n")));
            }
        };
        if !fs::symlink_metadata(source.data(name)).is_ok_and(|m| m.is_dir()) {
            return Err(format!("{name} は共有ストレージの直下のディレクトリではありません"));
        }
        if source.ip == target {
            return Err(format!("{name} の実体は、すでに {target} にあります"));
        }
        let shown = format!("{}/{DATA_SUBDIR}/{name}", source.shown);
        if let Some((point, _)) = mounts(&self.platform.fs)
            .into_iter()
            .find(|(p, _)| p == &shown || p.starts_with(&format!("{shown}/")))
        {
            return Err(format!("{}：{point} にマウントがあります", source.ip));
        }
        let bytes = tree::inspect(&source.data(name), &shown).map_err(|e| format!("{}：{e}", source.ip))?;
        let dest = find(disks, target)?;
        let free = self.platform.host.disk_usage(&dest.base).map(|u| u.1).unwrap_or(0);
        if free < bytes.saturating_add(lease.config.min_free.bytes()) {
            return Err(format!("{target} の空きが足りません（移した後の空きが下限の {} を切ります）", lease.config.min_free));
        }
        self.step("in-use");
        lease.confirm_unused(name, id, false)?;
        Ok(source.ip)
    }

    /// 名前を変えてコピーし、確認してから移し先に置き、元のデータを削除する
    fn transfer(
        &self,
        lease: &MoveLease,
        disks: &[Disk],
        source: &Disk,
        dest: &Disk,
        record: &mut MoveRecord,
        aggregate: &mut ProjectMove,
    ) -> Result<(), String> {
        let name = record.project.clone();
        let both = [source, dest];
        let hidden = source.work(&record.id).join("data");
        let copy = dest.work(&record.id).join("data");

        self.proceed("write-record", lease, &both)?;
        make_private_dir(&source.work(&record.id))?;
        write_record(source, record)?;
        self.out.info(&format!(
            "移し終わるまで {}/{name} は見えなくなります",
            lease.config.pool_dir
        ));
        self.proceed("hide", lease, &both)?;
        require_lease(lease)?;
        rename(&source.data(&name), &hidden)?;
        let hidden_at = self.platform.clock.monotonic();

        self.out.info(&format!("{} から {} へコピーしています", source.ip, dest.ip));
        self.proceed("copy", lease, &both)?;
        make_private_dir(&dest.work(&record.id))?;
        let args = ["-a", "--", &hidden.display().to_string(), &copy.display().to_string()];
        let cancel = || self.interrupted() || lease.lost() || !self.mounted(source) || !self.mounted(dest);
        let copied = self.platform.runner.run_cancellable("cp", &args, COPY_LIMIT, &cancel);
        self.proceed("sync-copy", lease, &both)?;
        match copied {
            Ok(out) if out.success() => {}
            Ok(out) => return Err(format!("コピーに失敗しました：{}", out.stderr.trim())),
            Err(e) => return Err(format!("コピーに失敗しました：{e}")),
        }
        tree::sync(&copy)?;

        self.out.info("他の PC のキャッシュが新しくなるまで、約 70 秒待っています");
        while self.platform.clock.monotonic() < hidden_at + CACHE_EXPIRY {
            if self.interrupted() || lease.lost() {
                break;
            }
            self.platform.clock.sleep(Duration::from_secs(1));
        }
        self.proceed("in-use", lease, &both)?;
        lease.confirm_unused(&name, &record.id, true)?;
        self.out.info("元と移し先を比較しています");
        self.proceed("drop-cache", lease, &both)?;
        tree::drop_cache(&hidden)?;
        tree::drop_cache(&copy)?;
        self.proceed("compare", lease, &both)?;
        let stop = || self.interrupted() || lease.lost();
        tree::compare(&hidden, &copy, &stop)?;
        self.proceed("in-use", lease, &both)?;
        lease.confirm_unused(&name, &record.id, true)?;
        aggregate.verify_copy()?;

        // INV-0114-NEVER-OVERWRITE
        self.proceed("publish", lease, &both)?;
        self.require_unique(disks, &name, None)?;
        record.copy_inode = Some(fs::symlink_metadata(&copy).map_err(|e| e.to_string())?.ino());
        record.stage = ProjectMoveState::Verified;
        write_record(source, record)?;
        require_lease(lease)?;
        rename(&copy, &dest.data(&name))?;
        // ここから後は、元の名前を復元しない
        aggregate.publish_copy()?;
        record.stage = ProjectMoveState::Published;
        self.step("sync-dir");
        sync_dir(&dest.base.join(DATA_SUBDIR))?;
        self.require_unique(disks, &name, Some(dest.ip))?;
        if fs::symlink_metadata(dest.data(&name)).map(|m| m.ino()).ok() != record.copy_inode {
            return Err("移し先に作ったディレクトリがありません".into());
        }
        self.step("write-record");
        write_record(source, record)?;

        // 終了を求められていても、削除は済ませる
        self.out.info("元のデータを削除しています");
        self.step("delete-source");
        lease.confirm_held()?;
        self.require_mounted(&both)?;
        self.delete_data(lease, source, &record.id)?;
        remove(lease, &dest.work(&record.id))?;
        delete_record(lease, source, &record.id)?;
        aggregate.delete_source()?;
        Ok(())
    }

    /// 削除する元のデータの中にマウントがあれば、削除しない理由
    fn mount_inside(&self, source: &Disk, id: &str) -> Option<String> {
        let shown = format!("{}/{MOVE_DIR}/{id}/data", source.shown);
        mounts(&self.platform.fs)
            .iter()
            .any(|(p, _)| p.starts_with(&format!("{shown}/")) || *p == shown)
            .then(|| format!("{}：{shown} にマウントがあるので削除しません", source.ip))
    }

    fn delete_data(&self, lease: &MoveLease, source: &Disk, id: &str) -> Result<(), String> {
        if let Some(reason) = self.mount_inside(source, id) {
            return Err(reason);
        }
        remove(lease, &source.work(id).join("data"))
    }

    /// `except` 以外のディスクの pool-data にある同じ名前。全部のディスクを調べられなければ Err
    fn duplicates(&self, disks: &[Disk], name: &str, except: Option<Ipv4Addr>) -> Result<Vec<String>, String> {
        self.require_mounted(&disks.iter().collect::<Vec<_>>())?;
        let mut places = Vec::new();
        for disk in disks.iter().filter(|d| Some(d.ip) != except) {
            if disk.exists(name)? {
                places.push(disk.place(&format!("{DATA_SUBDIR}/{name}")));
            }
        }
        Ok(places)
    }

    fn require_unique(&self, disks: &[Disk], name: &str, except: Option<Ipv4Addr>) -> Result<(), String> {
        let places = self.duplicates(disks, name, except)?;
        if places.is_empty() {
            Ok(())
        } else {
            Err(same_name(&places))
        }
    }

    /// pool-data に移す前の中止：途中のコピーを削除し、元の名前を復元する。
    /// 残したものがあれば、記録を残して理由を返す
    fn abort(
        &self,
        lease: &MoveLease,
        disks: &[Disk],
        source: &Disk,
        dest: &Disk,
        record: &MoveRecord,
    ) -> Result<(), String> {
        let kept = format!("移動の記録を残しています：{}", source.place(&format!("{MOVE_DIR}/{}", record.id)));
        if lease.lost() {
            return Err(format!("元の名前は復元していません。{kept}"));
        }
        let mut problems = Vec::new();
        if self.mounted(dest) {
            problems.extend(remove(lease, &dest.work(&record.id)).err());
        }
        let hidden = source.work(&record.id).join("data");
        if self.mounted(source) {
            let restored = metadata(&hidden).and_then(|found| {
                if found.is_none() {
                    return Ok(());
                }
                self.require_unique(disks, &record.project, None)?;
                require_lease(lease)?;
                rename(&hidden, &source.data(&record.project))
            });
            problems.extend(restored.err());
        }
        if disks.iter().any(|d| !self.mounted(d)) {
            problems.push("マウントされていないディスクがあります".into());
        }
        if problems.is_empty() && self.mounted(source) {
            problems.extend(delete_record(lease, source, &record.id).err());
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!("{}\n{kept}", problems.join("\n")))
        }
    }

    /// 中断した移動の後始末（INV-0115・POL-0104）。予約を取った PC だけが呼ぶ
    fn recover(&self, lease: &MoveLease, disks: &[Disk], found: &MoveRecord) -> Result<(), Unrecovered> {
        // 移し元か移し先が構成から外れた場合は、繰り返しても後始末できない
        let manual = |reason: String| {
            Unrecovered::Manual(format!("{reason}。移動の記録を残しています（{}：{}）", found.source, found.id))
        };
        let source = find(disks, found.source).map_err(manual)?;
        let dest = find(disks, found.target).map_err(manual)?;
        let mut record = found.clone();
        let name = record.project.clone();
        let kept = format!("移動の記録を残しています：{}", source.place(&format!("{MOVE_DIR}/{}", record.id)));
        lease.confirm_held().map_err(|e| format!("{e}。{kept}"))?;
        self.require_mounted(&[source, dest])?;
        record.runner = lease.self_ip;
        write_record(source, &record)?;
        let published = metadata(&dest.data(&name))?.map(|m| m.ino());
        if record.copy_inode.is_some() && published == record.copy_inode {
            let others = self.duplicates(disks, &name, Some(dest.ip))?;
            if !others.is_empty() {
                return Err(Unrecovered::Manual(format!("{}\n{kept}", same_name(&others))));
            }
            // 削除の前に、公開した名前をディスクに書き込み、記録を published にする
            sync_dir(&dest.base.join(DATA_SUBDIR))?;
            record.stage = ProjectMoveState::Published;
            write_record(source, &record)?;
            lease.confirm_held()?;
            if let Some(reason) = self.mount_inside(source, &record.id) {
                return Err(Unrecovered::Manual(format!("{reason}\n{kept}")));
            }
            self.delete_data(lease, source, &record.id)?;
            remove(lease, &dest.work(&record.id))?;
            delete_record(lease, source, &record.id)?;
            self.out.info(&format!(
                "前の移動の後始末をしました（{name} は {} に移し終わっていたので、元のデータを削除しました）",
                dest.ip
            ));
            return Ok(());
        }
        if record.stage == ProjectMoveState::Published {
            return Err(Unrecovered::Manual(format!("{name} の移し先が見つからないので、復元も削除もしません。{kept}")));
        }
        remove(lease, &dest.work(&record.id))?;
        let hidden = source.work(&record.id).join("data");
        if metadata(&hidden)?.is_some() {
            let others = self.duplicates(disks, &name, None)?;
            if !others.is_empty() {
                return Err(Unrecovered::Manual(format!("{}\n{kept}", same_name(&others))));
            }
            require_lease(lease)?;
            rename(&hidden, &source.data(&name))?;
        }
        delete_record(lease, source, &record.id)?;
        self.out.info(&format!("前の移動の後始末をしました（{name} を元の場所に復元しました）"));
        Ok(())
    }

    /// この PC が「実行する PC」の記録があれば後始末する。調べ終わるまで繰り返す
    pub fn recover_interrupted(&self) {
        let mut wait = RETRY_EVERY;
        loop {
            match self.try_recover() {
                Ok(()) => return,
                Err(e) => self.out.error(&format!("中断した移動の後始末をやり直します：{e}")),
            }
            self.platform.clock.sleep(wait);
            wait = (wait * 2).min(RETRY_LIMIT);
        }
    }

    /// Err はやり直すもの（調べられない・予約が取れない・操作に失敗した）
    fn try_recover(&self) -> Result<(), String> {
        let view = self.membership.view();
        let (Some(config), Some(self_ip), true) = (view.config, view.self_ip, view.participating) else {
            return Ok(());
        };
        let mine = |records: Vec<MoveRecord>| -> Vec<MoveRecord> {
            records.into_iter().filter(|r| r.runner == self_ip).collect()
        };
        if mine(self.records(&self.open_disks(&config, self_ip)?, None)?).is_empty() {
            return Ok(());
        }
        let lease = self.membership.reserve_move().map_err(|l| l.join("\n"))?;
        // 予約を取るまでの間に PC が追加されていても、全部のディスクを調べる
        let disks = self.open_disks(&lease.config, self_ip)?;
        let mut retry = Vec::new();
        for record in mine(self.records(&disks, None)?) {
            match self.recover(&lease, &disks, &record) {
                Ok(()) => {}
                Err(Unrecovered::Manual(reason)) => self.out.error(&reason),
                Err(Unrecovered::Retry(reason)) => retry.push(reason),
            }
        }
        if retry.is_empty() {
            Ok(())
        } else {
            Err(retry.join("\n"))
        }
    }
}
