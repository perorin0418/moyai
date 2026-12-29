//! firewalld の規則。追加した規則だけを記録し、取り除くときは記録したものだけを取り除く
use super::{Budget, Provisioner};
use crate::provisioning::domain::*;

const RECORD: &str = "/etc/moyai/firewall.rules";
/// 規則を変えたのに reload できていない印
const RELOAD: &str = "/etc/moyai/firewall.reload";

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
        // 途中で失敗しても、次の回で reload する
        self.put(RELOAD, &format!("{MARKER}\n"))?;
        let arg = format!("--{action}-rich-rule={}", rule.0);
        budget.check("firewall-cmd", &["--permanent", &arg]).map(|_| ())
    }

    fn reload_pending(&self, budget: &Budget) -> Result<(), String> {
        if !self.platform.fs.exists(RELOAD) {
            return Ok(());
        }
        budget.check("firewall-cmd", &["--reload"])?;
        self.delete(RELOAD)
    }

    /// 規則を `desired` にする。戻り値は利用者に知らせること
    pub(crate) fn set_rules(&self, budget: &Budget, desired: &[FirewallRule]) -> Result<Vec<String>, String> {
        if !self.firewalld_active(budget) {
            return Ok(vec![
                "firewalld が動いていません。ほかのファイアウォールを使っている場合は、LAN から 2049/tcp と 8740/tcp への接続を許可してください".into(),
            ]);
        }
        // 1 つ変えるたびに記録し、途中で失敗しても取り除けるようにする
        let mut recorded = self.recorded();
        for old in recorded.clone() {
            if !desired.contains(&old) {
                if self.rule_exists(budget, &old)? {
                    self.edit_rule(budget, "remove", &old)?;
                }
                recorded.retain(|r| *r != old);
                self.record(&recorded)?;
            }
        }
        for rule in desired {
            // 利用者が自分で追加していた規則は記録しない
            if !self.rule_exists(budget, rule)? {
                self.edit_rule(budget, "add", rule)?;
                if !recorded.contains(rule) {
                    recorded.push(rule.clone());
                    self.record(&recorded)?;
                }
            }
        }
        self.reload_pending(budget)?;
        Ok(Vec::new())
    }

    pub(crate) fn add_web_rule(&self, budget: &Budget, config: &PoolConfig) -> Result<bool, String> {
        let rule = FirewallRule::web(&config.lan_range.to_string());
        if !self.firewalld_active(budget) {
            return Ok(false);
        }
        if self.rule_exists(budget, &rule)? {
            self.reload_pending(budget)?;
            return Ok(false);
        }
        self.edit_rule(budget, "add", &rule)?;
        let mut recorded = self.recorded();
        recorded.push(rule);
        self.record(&recorded)?;
        if let Err(e) = self.reload_pending(budget) {
            // 呼び出し側は追加していないと扱うので、ここで取り除く
            let _ = self.remove_web_rule(budget, config);
            return Err(e);
        }
        Ok(true)
    }

    pub(crate) fn remove_web_rule(&self, budget: &Budget, config: &PoolConfig) -> Result<(), String> {
        let rule = FirewallRule::web(&config.lan_range.to_string());
        let mut recorded = self.recorded();
        // firewalld が止まっている間は取り除けないので、記録を残す
        if !recorded.contains(&rule) || !self.firewalld_active(budget) {
            return Ok(());
        }
        if self.rule_exists(budget, &rule)? {
            self.edit_rule(budget, "remove", &rule)?;
        }
        recorded.retain(|r| *r != rule);
        self.record(&recorded)?;
        self.reload_pending(budget)
    }

    /// 戻り値は利用者に知らせること
    pub(crate) fn remove_rules(&self, budget: &Budget) -> Result<Vec<String>, String> {
        if self.recorded().is_empty() && !self.platform.fs.exists(RELOAD) {
            return Ok(Vec::new());
        }
        if !self.firewalld_active(budget) {
            return Ok(if self.recorded().is_empty() {
                Vec::new()
            } else {
                vec!["firewalld が動いていないので、moyai が追加した規則を取り除けません。firewalld を起動してから、もう一度 sudo moyai uninstall を実行してください".into()]
            });
        }
        self.set_rules(budget, &[])
    }
}
