//! moyai status の出力
use super::{format_size, Snapshot};
use crate::membership::domain::MemberState;
use crate::monitoring::domain::Capacity;
use chrono::{DateTime, Local};

pub fn capacity_texts(capacity: Capacity) -> (String, String) {
    match capacity {
        Capacity::Bytes { total, free } => (format_size(total), format_size(free)),
        Capacity::Unknown => ("不明".into(), "不明".into()),
        Capacity::NotProvided => ("なし".into(), "なし".into()),
    }
}

/// 合計の (容量, 空き)
pub fn total_texts(s: &Snapshot) -> (String, String) {
    match s.totals() {
        Some((total, free)) => (format_size(total), format_size(free)),
        None => ("不明".into(), "不明".into()),
    }
}

pub fn lines(s: &Snapshot, at: DateTime<Local>) -> Vec<String> {
    let view = &s.view;
    let me = view.self_ip.map(|i| i.to_string()).unwrap_or_else(|| "IP 未定".into());
    let mut out = vec![format!("この PC：{me}（{}）", view.role_label)];
    out.extend(s.sync.notices.iter().map(|n| format!("お知らせ：{n}")));
    if !view.participating {
        out.push("この PC は共有ストレージに参加していません".into());
        return out;
    }
    let pool = view.config.as_ref().map(|c| c.pool_dir.as_str()).unwrap_or("/mnt/pool");
    let mounted = if s.pool_mounted() == Some(true) { "マウントしている" } else { "マウントしていない" };
    out.push(format!("共有ストレージ {pool}：{mounted}"));
    if let Some(revision) = s.sync.revision {
        out.push(format!("確定した変更の番号：{revision}"));
    }
    out.push(format!("PC の状態（取得した時刻 {}）：", at.format("%Y-%m-%d %H:%M:%S")));
    for node in &s.nodes {
        let (total, free) = capacity_texts(node.capacity);
        let state = match s.sync.state_of(node.ip) {
            MemberState::Pending => String::new(),
            other => format!("  設定：{}", other.label()),
        };
        let own = if node.is_self { "（この PC）" } else { "" };
        out.push(format!(
            "  {}{own}  {}  容量 {total}  空き {free}{state}",
            node.ip,
            node.connection.label()
        ));
    }
    let (total, free) = total_texts(s);
    out.push(format!("合計：容量 {total}  空き {free}"));
    if let Some(result) = &s.sync.last_result {
        out.push("直前の変更の結果：".into());
        out.extend(result.lines().into_iter().map(|l| format!("  {l}")));
    }
    out
}
