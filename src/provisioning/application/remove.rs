//! moyai が置いたものを、適用の逆の順に取り除く。データのディレクトリは削除しない
use super::{Provisioner, UNIT_DIR};
use crate::provisioning::domain::NodeProvision;

impl Provisioner {
    pub(crate) fn remove_all(&self) -> Result<Vec<String>, String> {
        let budget = self.budget();
        let mut lines = Vec::new();
        let pools = self.units("mergerfs");
        for unit in &pools {
            let point = unit.value("Where").unwrap_or_default();
            if !budget.succeeds("systemctl", &["disable", "--now", &unit.name]) {
                // 使用中でも取り除きを続ける。開いているファイルは閉じるまで使える
                let _ = budget.run("umount", &["-l", point]);
                let _ = budget.run("systemctl", &["disable", &unit.name]);
                lines.push(format!("{point} を使っているプログラムがあります"));
            }
            self.delete(&format!("{UNIT_DIR}/{}", unit.name))?;
        }
        let branches = self.units("nfs4");
        // 途中で失敗しても残りを取り除き、最初の失敗を返す
        let mut results = vec![self.remove_branches(&budget, &branches)];
        if !pools.is_empty() && branches.is_empty() {
            results.push(budget.check("systemctl", &["daemon-reload"]).map(drop));
        }
        results.push(self.unexport(&budget));
        results.push(self.remove_rules(&budget).map(|l| lines.extend(l)));
        results.into_iter().collect::<Result<(), _>>()?;
        let _event = NodeProvision::default().remove_all();
        Ok(lines)
    }
}
