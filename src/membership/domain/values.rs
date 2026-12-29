//! membership の値オブジェクト
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// 規約に合わない値や、できない操作の理由（利用者に見せる文）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainError(pub String);

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 設定ファイルと PC の間の通信の形を表す番号。形を変えたときだけ上げる
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatNumber(pub u32);

pub const FORMAT_NUMBER: FormatNumber = FormatNumber(1);

/// 変更の番号。確定のたびに上がる
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConfigRevision(pub u64);

impl ConfigRevision {
    pub const FIRST: ConfigRevision = ConfigRevision(1);
    pub fn next(self) -> Self {
        ConfigRevision(self.0.saturating_add(1))
    }
}

impl std::fmt::Display for ConfigRevision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 共有ストレージの識別子（UUID バージョン 4）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolId(pub String);

/// この PC の役割
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Storage,
    Client,
    NotMember,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::Storage => "ストレージを提供する",
            Role::Client => "使うだけ",
            Role::NotMember => "参加していない",
        }
    }
}

/// ファイアウォールで接続を許可する IPv4 の範囲（CIDR）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LanRange {
    address: Ipv4Addr,
    prefix: u8,
}

impl LanRange {
    pub fn parse(s: &str) -> Result<Self, DomainError> {
        let error = || DomainError(format!("LAN の範囲「{s}」は 192.168.1.0/24 の形で指定してください"));
        let (address, prefix) = s.trim().split_once('/').ok_or_else(error)?;
        let address: Ipv4Addr = address.parse().map_err(|_| error())?;
        let prefix: u8 = prefix.parse().map_err(|_| error())?;
        if prefix > 32 {
            return Err(error());
        }
        Ok(LanRange { address, prefix })
    }

    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let mask = u32::MAX.checked_shl(32 - u32::from(self.prefix)).unwrap_or(0);
        u32::from(ip) & mask == u32::from(self.address) & mask
    }
}

impl std::fmt::Display for LanRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

impl TryFrom<String> for LanRange {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        LanRange::parse(&s).map_err(|e| e.0)
    }
}

impl From<LanRange> for String {
    fn from(v: LanRange) -> String {
        v.to_string()
    }
}

/// 空きの下限。「20G」のように書き、1024 進で数える
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MinFree(String);

impl MinFree {
    pub fn parse(s: &str) -> Result<Self, DomainError> {
        let s = s.trim();
        let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
        let unit = &s[digits.len()..];
        let shift = match unit {
            "K" => 10u32,
            "M" => 20,
            "G" => 30,
            "T" => 40,
            _ => 0,
        };
        let bytes = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(1u64 << shift));
        if shift == 0 || bytes.is_none() {
            return Err(DomainError(format!(
                "空きの下限「{s}」は、20G のように数と単位（K・M・G・T）で指定してください"
            )));
        }
        Ok(MinFree(s.to_string()))
    }

    /// バイト数。parse で確認した形なので、読めなければ 0 にはならない
    pub fn bytes(&self) -> u64 {
        let digits: String = self.0.chars().take_while(char::is_ascii_digit).collect();
        let shift = match &self.0[digits.len()..] {
            "K" => 10u32,
            "M" => 20,
            "G" => 30,
            _ => 40,
        };
        digits.parse::<u64>().unwrap_or(0) << shift
    }
}

impl std::fmt::Display for MinFree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for MinFree {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        MinFree::parse(&s).map_err(|e| e.0)
    }
}

impl From<MinFree> for String {
    fn from(v: MinFree) -> String {
        v.0
    }
}

/// 使える mergerfs の最低のバージョン
pub const MERGERFS_MINIMUM: (u32, u32, u32) = (2, 41, 0);
