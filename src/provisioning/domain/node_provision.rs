//! この PC に何を置いているか（集約 NodeProvision）
use super::placed::BranchSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeProvisionState {
    #[default]
    Bare,
    Storage,
    Client,
}

/// 置いたディスクの組が変わった
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchSetChanged {
    pub branches: BranchSet,
}

#[derive(Debug, Clone, Default)]
pub struct NodeProvision {
    pub state: NodeProvisionState,
}

impl NodeProvision {
    fn change(&mut self, state: NodeProvisionState, branches: BranchSet) -> BranchSetChanged {
        self.state = state;
        BranchSetChanged { branches }
    }
    pub fn apply_storage(&mut self, branches: BranchSet) -> BranchSetChanged {
        self.change(NodeProvisionState::Storage, branches)
    }
    pub fn apply_client(&mut self, branches: BranchSet) -> BranchSetChanged {
        self.change(NodeProvisionState::Client, branches)
    }
    pub fn remove_all(&mut self) -> BranchSetChanged {
        self.change(NodeProvisionState::Bare, BranchSet::default())
    }
}
