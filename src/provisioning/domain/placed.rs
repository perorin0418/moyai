//! この PC に置くもの：mount ユニット・NFS の公開・ファイアウォールの規則
use std::net::Ipv4Addr;

/// moyai が置いたファイルの 1 行目。取り除くのはこれが付いたものだけ（INV-0104-MANAGED-ONLY）
pub const MARKER: &str = "# managed-by: moyai";
/// 共有に提供するディレクトリの下の、束ねるディレクトリ
pub const DATA_SUBDIR: &str = "pool-data";
pub const NFS_PORT: u16 = 2049;
pub const WEB_PORT: u16 = 8740;

/// systemd-escape -p --suffix=mount と同じ変換
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountUnitName(pub String);

impl MountUnitName {
    pub fn from_path(path: &str) -> Self {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        let joined = parts.join("/");
        let mut out = String::new();
        if joined.is_empty() {
            out.push('-');
        }
        for (i, b) in joined.bytes().enumerate() {
            match b {
                b'/' => out.push('-'),
                b'.' if i == 0 => out.push_str("\\x2e"),
                b if b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.') => out.push(char::from(b)),
                b => out.push_str(&format!("\\x{b:02x}")),
            }
        }
        MountUnitName(format!("{out}.mount"))
    }
}

impl std::fmt::Display for MountUnitName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 他の PC のディスクのマウント
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchMount {
    pub ip: Ipv4Addr,
    pub mount_point: String,
    pub unit: MountUnitName,
}

impl BranchMount {
    pub fn new(ip: Ipv4Addr, branch_dir: &str) -> Self {
        let mount_point = format!("{branch_dir}/{ip}");
        let unit = MountUnitName::from_path(&mount_point);
        BranchMount { ip, mount_point, unit }
    }

    /// mergerfs に束ねるパス。マウントしていないときは存在しないので、飛ばされる
    pub fn branch_path(&self) -> String {
        format!("{}/{DATA_SUBDIR}", self.mount_point)
    }

    pub fn nfs_options(&self) -> String {
        format!("nfsvers=4.2,soft,timeo=100,retrans=5,addr={}", self.ip)
    }

    pub fn unit_content(&self, disk_dir: &str) -> String {
        format!(
            "{MARKER}\n[Unit]\nDescription=moyai branch from {ip}\nWants=network-online.target\nAfter=network-online.target\n\n[Mount]\nWhat={ip}:{disk_dir}\nWhere={mp}\nType=nfs4\nOptions={options}\nTimeoutSec=8\n\n[Install]\nWantedBy=remote-fs.target\n",
            ip = self.ip,
            mp = self.mount_point,
            options = self.nfs_options(),
        )
    }
}

/// この PC に置いたディスクの一覧
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchSet {
    /// 自分のディスク（使うだけの PC には無い）
    pub local_branch: Option<String>,
    pub remotes: Vec<BranchMount>,
}

impl BranchSet {
    /// mergerfs のブランチの指定。自分のディスクは NFS を通さず（INV-0102）、先頭にする（INV-0108）
    pub fn branches(&self) -> String {
        self.local_branch
            .iter()
            .cloned()
            .chain(self.remotes.iter().map(BranchMount::branch_path))
            .collect::<Vec<_>>()
            .join(":")
    }
}

/// 共有ストレージの mount ユニット
#[derive(Debug, Clone)]
pub struct PoolUnit {
    pub pool_dir: String,
    pub branches: BranchSet,
    pub min_free: String,
}

impl PoolUnit {
    pub fn name(&self) -> MountUnitName {
        MountUnitName::from_path(&self.pool_dir)
    }

    pub fn content(&self) -> String {
        let units: String = self.branches.remotes.iter().map(|b| format!(" {}", b.unit)).collect();
        // INV-0107-POOL-OPTIONS：使うだけの PC は、epff だと新規作成が先頭の PC に集中するので epmfs にする
        let create = if self.branches.local_branch.is_some() { "epff" } else { "epmfs" };
        format!(
            "{MARKER}\n[Unit]\nDescription=moyai pool\nDefaultDependencies=no\nWants=network-online.target{units}\nAfter=network-online.target remote-fs-pre.target{units}\nBefore=remote-fs.target umount.target\nConflicts=umount.target\n\n[Mount]\nWhat={what}\nWhere={pool}\nType=mergerfs\nOptions=allow_other,category.create={create},minfreespace={min},passthrough.io=rw,cache.files=auto-full,cache.attr=10,cache.entry=10,inodecalc=path-hash,fsname=pool\n\n[Install]\nWantedBy=remote-fs.target\n",
            what = self.branches.branches(),
            pool = self.pool_dir,
            min = self.min_free,
        )
    }
}

/// このディスクの公開。参加済みの PC にだけ許可する（INV-0103）
#[derive(Debug, Clone)]
pub struct ExportRule {
    pub path: String,
    pub clients: Vec<Ipv4Addr>,
}

impl ExportRule {
    pub fn content(&self) -> String {
        let mut out = format!("{MARKER}\n");
        if !self.clients.is_empty() {
            let path = if self.path.contains(char::is_whitespace) || self.path.contains('#') {
                format!("\"{}\"", self.path)
            } else {
                self.path.clone()
            };
            out.push_str(&path);
            for ip in &self.clients {
                out.push_str(&format!(" {ip}(rw,sync,no_subtree_check,no_root_squash)"));
            }
            out.push('\n');
        }
        out
    }
}

/// LAN の範囲からの接続を許可する firewalld の規則
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirewallRule(pub String);

impl FirewallRule {
    fn new(lan: &str, what: &str) -> Self {
        FirewallRule(format!("rule family=\"ipv4\" source address=\"{lan}\" {what} accept"))
    }
    pub fn nfs(lan: &str) -> Self {
        Self::new(lan, "service name=\"nfs\"")
    }
    pub fn web(lan: &str) -> Self {
        Self::new(lan, &format!("port port=\"{WEB_PORT}\" protocol=\"tcp\""))
    }
}
