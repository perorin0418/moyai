//! 必要な RPM を入れる（POL-0101-MERGERFS-INSTALL）
use super::{Budget, Provisioner};
use crate::foundation::infrastructure::http::Fetched;
use crate::provisioning::domain::*;
use std::time::Duration;

/// ダウンロードと dnf install を合わせた上限
const INSTALL_LIMIT: Duration = Duration::from_secs(90);
const OFFICIAL: &str = "trapexit/mergerfs";
const OWN: &str = "perorin0418/moyai";
const PIN_HINT: &str =
    "設定ファイルの mergerfs_version で mergerfs のバージョンを指定すると、一覧を取得せずに入れられます";

#[derive(serde::Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(serde::Deserialize)]
struct ApiAsset {
    name: String,
}

struct Download<'a> {
    provisioner: &'a Provisioner,
    deadline: Duration,
}

impl Download<'_> {
    fn remaining(&self) -> Result<Duration, String> {
        let left = self.deadline.saturating_sub(self.provisioner.platform.clock.now());
        if left.is_zero() {
            Err("mergerfs のダウンロードが時間内に終わりませんでした".into())
        } else {
            Ok(left)
        }
    }

    fn get(&self, url: &str) -> Result<Fetched, String> {
        let timeout = self.remaining()?;
        self.provisioner
            .platform
            .web
            .get(url, timeout)
            .map_err(|e| format!("{url} を取得できません（{e}）"))
    }

    fn releases(&self, repo: &str) -> Result<Vec<Release>, String> {
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page=100");
        let reply = self.get(&url)?;
        if matches!(reply.status, 403 | 429) && reply.rate_limit_remaining.as_deref() == Some("0") {
            return Err(format!("GitHub の API の回数の上限に達しました。{PIN_HINT}"));
        }
        if reply.status != 200 {
            return Err(format!("{url} を取得できません（状態コード {}）", reply.status));
        }
        let list: Vec<ApiRelease> =
            serde_json::from_slice(&reply.body).map_err(|_| format!("{url} の内容を読めません"))?;
        Ok(list
            .into_iter()
            .map(|r| Release {
                tag: r.tag_name,
                stable: !r.draft && !r.prerelease,
                assets: r.assets.into_iter().map(|a| a.name).collect(),
            })
            .collect())
    }

    /// 無ければ（404）None
    fn file(&self, repo: &str, tag: &str, name: &str) -> Result<Option<Vec<u8>>, String> {
        let url = format!("https://github.com/{repo}/releases/download/{tag}/{name}");
        let reply = self.get(&url)?;
        match reply.status {
            200 => Ok(Some(reply.body)),
            404 => Ok(None),
            status => Err(format!("{url} を取得できません（状態コード {status}）")),
        }
    }
}

impl Provisioner {
    pub(crate) fn ensure_packages(
        &self,
        budget: &Budget,
        pinned: Option<&str>,
    ) -> Result<Vec<String>, String> {
        if !budget.succeeds("rpm", &["-q", "nfs-utils", "fuse3"]) {
            let out = budget.run_for(INSTALL_LIMIT, "dnf", &["install", "-y", "nfs-utils", "fuse3"])?;
            if !out.success() {
                return Err(format!("nfs-utils と fuse3 を入れられません：{}", out.stderr.trim()));
            }
        }
        let pinned = match pinned {
            Some(v) => Some(
                MergerfsVersion::parse(v)
                    .filter(|v| *v >= MergerfsVersion::MINIMUM)
                    .ok_or("mergerfs のバージョンは 2.41.0 以上を指定してください")?,
            ),
            None => None,
        };
        let query = budget.run("rpm", &["-q", "--qf", "%{VERSION}", "mergerfs"])?;
        let installed = query.success().then(|| MergerfsVersion::parse(&query.stdout)).flatten();
        let needed = match (installed, pinned) {
            (None, _) => true,
            (Some(have), Some(want)) => have != want,
            (Some(have), None) => have < MergerfsVersion::MINIMUM,
        };
        if !needed {
            return Ok(Vec::new());
        }
        let fedora = budget.check("rpm", &["-E", "%fedora"])?.stdout.trim().to_string();
        let arch = budget.check("uname", &["-m"])?.stdout.trim().to_string();
        let download = Download { provisioner: self, deadline: self.platform.clock.now() + INSTALL_LIMIT };
        let none = || format!("この Fedora 向けの mergerfs の RPM がありません（fc{fedora}・{arch}）");

        let (version, origin, data) = match pinned {
            Some(version) => {
                let name = version.rpm_name(&fedora, &arch);
                match download.file(OFFICIAL, &version.to_string(), &name)? {
                    Some(data) => (version, "公式", data),
                    None => {
                        let tag = format!("v{}", self.version);
                        let data = download
                            .file(OWN, &tag, &name)?
                            .ok_or_else(|| format!("{}。指定したバージョン {version} を確認してください", none()))?;
                        (version, "moyai", data)
                    }
                }
            }
            None => {
                let (repo, origin, (version, tag)) =
                    match MergerfsVersion::newest(&download.releases(OFFICIAL)?, &fedora, &arch) {
                        Some(found) => (OFFICIAL, "公式", found),
                        None => {
                            let found = MergerfsVersion::newest(&download.releases(OWN)?, &fedora, &arch)
                                .ok_or_else(none)?;
                            (OWN, "moyai", found)
                        }
                    };
                let data = download.file(repo, &tag, &version.rpm_name(&fedora, &arch))?.ok_or_else(none)?;
                (version, origin, data)
            }
        };

        let path = format!("/var/cache/moyai/{}", version.rpm_name(&fedora, &arch));
        self.platform.fs.write(&path, &data).map_err(|e| format!("{path} を書けません（{e}）"))?;
        let real = self.platform.fs.real(&path).display().to_string();
        let out = budget.run_for(download.remaining()?, "dnf", &["install", "-y", &real])?;
        let _ = self.platform.fs.remove(&path);
        if !out.success() {
            return Err(format!("mergerfs を入れられません：{}", out.stderr.trim()));
        }
        Ok(vec![format!("{origin}の GitHub Releases から mergerfs {version} を入れました")
            .replace("moyaiの", "moyai の")])
    }
}
