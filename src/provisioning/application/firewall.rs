//! firewalld の規則。追加した規則だけを記録し、取り除くときは記録したものだけを取り除く
use super::{Budget, Provisioner};
use crate::provisioning::domain::*;

const RECORD: &str = "/etc/moyai/firewall.rules";

impl Provisioner {
    fn recorded(&self) -> Vec<FirewallRule> {
        self.managed(RECORD)
            .map(|c| c.lines().skip(1).map(|l| FirewallRule(l.to_string())).collect())
            .unwrap_or_default()
    }

    fn record(&self, rules: &[FirewallRule]) -> Result<(), String> {
        if rules.is_empty() {
            return self.delete(RECORD);
        }
        let body: String = rules.iter().map(|r| format!("{}\n", r.0)).collect();
        self.put(RECORD, &format!("{MARKER}\n{body}")).map(|_| ())
    }

    fn firewalld_active(&self, budget: &Budget) -> bool {
        budget.succeeds("systemctl", &["is-active", "-q", "firewalld"])
    }

    fn rule_exists(&self, budget: &Budget, rule: &FirewallRule) -> Result<bool, String> {
        let arg = format!("--query-rich-rule={}", rule.0);
        Ok(budget.run("firewall-cmd", &["--permanent", &arg])?.success())
    }

    fn edit_rule(&self, budget: &Budget, action: &str, rule: &FirewallRule) -> Result<(), String> {
        let arg = format!("--{action}-rich-rule={}", rule.0);
        budget.check("firewall-cmd", &["--permanent", &arg]).map(|_| ())
    }

    fn reload(&self, budget: &Budget) -> Result<(), String> {
        budget.check("firewall-cmd", &["--reload"]).map(|_| ())
    }

    /// 規則を `desired` にする。戻り値は利用者に知らせること
    pub(crate) fn set_rules(&self, budget: &Budget, desired: &[FirewallRule]) -> Result<Vec<String>, String> {
        if !self.firewalld_active(budget) {
            return Ok(vec![
                "firewalld が動いていません。ほかのファイアウォールを使っている場合は、LAN から 2049/tcp と 8740/tcp への接続を許可してください".into(),
            ]);
        }
        let recorded = self.recorded();
        let mut keep: Vec<FirewallRule> = Vec::new();
        let mut changed = false;
        for old in &recorded {
            if desired.contains(old) {
                keep.push(old.clone());
            } else if self.rule_exists(budget, old)? {
                self.edit_rule(budget, "remove", old)?;
                changed = true;
            }
        }
        for rule in desired {
            // 利用者が自分で追加していた規則は記録しない
            if !self.rule_exists(budget, rule)? {
                self.edit_rule(budget, "add", rule)?;
                changed = true;
                if !keep.contains(rule) {
                    keep.push(rule.clone());
                }
            }
        }
        self.record(&keep)?;
        if changed {
            self.reload(budget)?;
        }
        Ok(Vec::new())
    }

    pub(crate) fn add_web_rule(&self, budget: &Budget, config: &PoolConfig) -> Result<bool, String> {
        let rule = FirewallRule::web(&config.lan_range.to_string());
        if !self.firewalld_active(budget) || self.rule_exists(budget, &rule)? {
            return Ok(false);
        }
        self.edit_rule(budget, "add", &rule)?;
        let mut recorded = self.recorded();
        recorded.push(rule);
        self.record(&recorded)?;
        self.reload(budget)?;
        Ok(true)
    }

    pub(crate) fn remove_web_rule(&self, budget: &Budget, config: &PoolConfig) -> Result<(), String> {
        let rule = FirewallRule::web(&config.lan_range.to_string());
        let mut recorded = self.recorded();
        if !recorded.contains(&rule) {
            return Ok(());
        }
        if self.firewalld_active(budget) && self.rule_exists(budget, &rule)? {
            self.edit_rule(budget, "remove", &rule)?;
            self.reload(budget)?;
        }
        recorded.retain(|r| *r != rule);
        self.record(&recorded)
    }

    pub(crate) fn remove_rules(&self, budget: &Budget) -> Result<(), String> {
        if self.recorded().is_empty() {
            return Ok(());
        }
        self.set_rules(budget, &[]).map(|_| ())?;
        self.delete(RECORD)
    }
}
