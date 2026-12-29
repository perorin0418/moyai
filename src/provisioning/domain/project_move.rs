//! プロジェクトの移動（集約 ProjectMove）と、その値
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// 共有ストレージの直下の 1 つのディレクトリの名前
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectName(String);

impl ProjectName {
    pub fn parse(s: &str) -> Result<Self, String> {
        if s.is_empty() || s == "." || s == ".." || s.contains('/') || s.contains('\0') {
            return Err(format!("「{s}」は共有ストレージの直下のディレクトリの名前ではありません"));
        }
        Ok(ProjectName(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ProjectName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMoveState {
    Checking,
    Copying,
    Verified,
    Published,
    Completed,
    Aborted,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectMove {
    pub state: ProjectMoveState,
}

impl Default for ProjectMove {
    fn default() -> Self {
        ProjectMove { state: ProjectMoveState::Checking }
    }
}

impl ProjectMove {
    fn step(&mut self, from: &[ProjectMoveState], to: ProjectMoveState) -> Result<(), String> {
        if !from.contains(&self.state) {
            return Err(format!("移動の段階が {:?} なので、{to:?} に進めません", self.state));
        }
        self.state = to;
        Ok(())
    }

    pub fn start_move(&mut self) -> Result<(), String> {
        self.step(&[ProjectMoveState::Checking], ProjectMoveState::Copying)
    }
    pub fn reject_move(&mut self) -> Result<(), String> {
        self.step(&[ProjectMoveState::Checking], ProjectMoveState::Rejected)
    }
    pub fn verify_copy(&mut self) -> Result<(), String> {
        self.step(&[ProjectMoveState::Copying], ProjectMoveState::Verified)
    }
    pub fn publish_copy(&mut self) -> Result<(), String> {
        self.step(&[ProjectMoveState::Verified], ProjectMoveState::Published)
    }
    pub fn delete_source(&mut self) -> Result<(), String> {
        self.step(&[ProjectMoveState::Published], ProjectMoveState::Completed)
    }
    pub fn abort_move(&mut self) -> Result<(), String> {
        self.step(&[ProjectMoveState::Copying, ProjectMoveState::Verified], ProjectMoveState::Aborted)
    }
}

/// 移動の記録。移し元の PC の共有に提供するディレクトリの下の moyai-move に置く
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveRecord {
    pub id: String,
    pub project: String,
    /// 実行する PC
    pub runner: Ipv4Addr,
    pub source: Ipv4Addr,
    pub target: Ipv4Addr,
    pub stage: ProjectMoveState,
    /// 始めたときの確定した変更の番号
    pub revision: u64,
    /// 移し先のコピーのディレクトリの inode 番号（pool-data に移す前に記録する）
    pub copy_inode: Option<u64>,
}
