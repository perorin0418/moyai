//! mergerfs の RPM の選び方（POL-0101-MERGERFS-INSTALL）

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MergerfsVersion(pub u32, pub u32, pub u32);

impl MergerfsVersion {
    pub const MINIMUM: MergerfsVersion = MergerfsVersion(2, 41, 0);

    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.trim().split('.').map(|p| p.parse::<u32>().ok());
        let version = MergerfsVersion(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    pub fn rpm_name(&self, fedora: &str, arch: &str) -> String {
        format!("mergerfs-{self}-1.fc{fedora}.{arch}.rpm")
    }
}

impl std::fmt::Display for MergerfsVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// GitHub のリリース 1 件
#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    pub stable: bool,
    pub assets: Vec<String>,
}

impl MergerfsVersion {
    /// この Fedora とアーキテクチャーに合う正式リリースのうち、最低のバージョン以上でいちばん新しいもの
    pub fn newest(releases: &[Release], fedora: &str, arch: &str) -> Option<(MergerfsVersion, String)> {
        let suffix = format!("-1.fc{fedora}.{arch}.rpm");
        releases
            .iter()
            .filter(|r| r.stable)
            .flat_map(|r| r.assets.iter().map(move |a| (a, &r.tag)))
            .filter_map(|(asset, tag)| {
                let version = asset.strip_prefix("mergerfs-")?.strip_suffix(&suffix)?;
                Some((MergerfsVersion::parse(version)?, tag.clone()))
            })
            .filter(|(v, _)| *v >= MergerfsVersion::MINIMUM)
            .max()
    }
}
