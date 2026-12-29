//! HTML を作る。値はすべて escape を通す
use crate::console::application::status_text::{capacity_texts, total_texts};
use crate::console::application::Snapshot;
use crate::membership::application::MemberView;
use crate::membership::domain::{ChangeKind, ConfigRevision, MemberState};
use crate::monitoring::domain::{Capacity, ConnectionState, NodeStatus};
use chrono::{DateTime, Local};
use std::net::Ipv4Addr;

pub struct Banner {
    pub ok: bool,
    pub headline: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
}

impl Banner {
    pub fn success(headline: &str, details: Vec<String>) -> Self {
        Banner { ok: true, headline: headline.into(), details, hints: Vec::new() }
    }
    pub fn error(headline: &str, details: Vec<String>, hints: Vec<String>) -> Self {
        Banner { ok: false, headline: headline.into(), details, hints }
    }
}

/// 拒まれたときに、入力した値を残す
#[derive(Default)]
pub struct FormValues {
    pub ip: String,
    pub role: String,
    pub lan_range: Option<String>,
    pub min_free: Option<String>,
    /// 拒んだ入力を送ってきた画面の、変更の番号
    pub seen: Option<ConfigRevision>,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

const STYLE: &str = r#"
:root{--bg:#f5f6f8;--card:#fff;--text:#1c2330;--sub:#5d6878;--line:#e2e6ec;--accent:#1f5fbf;--accent-text:#fff;--ok:#17733d;--ok-bg:#e5f4ea;--warn:#8a5a00;--warn-bg:#fdf1d6;--bad:#b3261e;--bad-bg:#fce9e7;--mute-bg:#eceff3}
@media (prefers-color-scheme:dark){:root{--bg:#12151b;--card:#1a1f28;--text:#e6e9ef;--sub:#9aa5b5;--line:#2b323e;--accent:#6ea8ff;--accent-text:#0b1220;--ok:#6fd598;--ok-bg:#15301f;--warn:#f0c264;--warn-bg:#352a12;--bad:#ff9c94;--bad-bg:#3b1c1a;--mute-bg:#272d38}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:15px/1.65 system-ui,-apple-system,"Noto Sans JP","Hiragino Sans",sans-serif}
header{background:var(--card);border-bottom:1px solid var(--line)}
.wrap{max-width:960px;margin:0 auto;padding:0 16px}
header .wrap{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;padding-top:14px;padding-bottom:14px}
h1{font-size:20px;margin:0;letter-spacing:.02em}
h1 small{font-size:13px;font-weight:400;color:var(--sub);margin-left:10px}
h2{font-size:16px;margin:0 0 12px;text-wrap:balance;word-break:auto-phrase}
li,.note{text-wrap:pretty}
main.wrap{padding-bottom:32px}
section,.banner{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:18px;margin-top:16px}
.banner{border-left:6px solid var(--ok);background:var(--ok-bg)}
.banner.error{border-left-color:var(--bad);background:var(--bad-bg)}
.banner.warn{border-left-color:var(--warn);background:var(--warn-bg)}
.banner h2{margin:0 0 4px}.banner p{margin:2px 0}.banner .hint{font-weight:600;margin-top:6px}
.tiles{display:grid;grid-template-columns:repeat(3,1fr);gap:12px;margin-top:16px}
.tile{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:14px 16px;min-width:0}
.tile>span{display:block;font-size:12px;color:var(--sub)}
.tile strong{font-size:22px;line-height:1.4;overflow-wrap:anywhere}
table{width:100%;border-collapse:collapse}
th{font-size:12px;font-weight:600;color:var(--sub);text-align:left;padding:0 8px 8px;border-bottom:1px solid var(--line)}
td{padding:12px 8px;border-bottom:1px solid var(--line);vertical-align:middle}
tr:last-child td{border-bottom:0}
td.num{font-variant-numeric:tabular-nums;white-space:nowrap}
.ip{font-weight:600;font-variant-numeric:tabular-nums}
.sub{display:block;font-size:12px;color:var(--sub)}
.head{display:flex;justify-content:space-between;align-items:baseline;flex-wrap:wrap;gap:4px 16px;margin-bottom:12px}
.head h2{margin:0}.head p{margin:0;font-size:12px;color:var(--sub)}
.head strong{margin-left:6px;font-size:13px;color:var(--text);font-variant-numeric:tabular-nums}
.asof{margin:0 0 12px}
.badge{display:inline-block;padding:1px 10px;border-radius:999px;font-size:12px;font-weight:600;background:var(--mute-bg);color:var(--sub);white-space:nowrap}
.badge.ok{background:var(--ok-bg);color:var(--ok)}.badge.warn{background:var(--warn-bg);color:var(--warn)}.badge.bad{background:var(--bad-bg);color:var(--bad)}
meter{display:block;width:140px;height:12px;margin-top:4px}
.forms{display:grid;grid-template-columns:1fr 1fr;gap:16px;align-items:start}
label{display:block;font-size:13px;font-weight:600;margin-bottom:10px}
label small{display:block;font-size:13px;font-weight:400;color:var(--sub)}
input[type=text],select{display:block;width:100%;margin-top:4px;padding:9px 10px;font:inherit;font-weight:400;color:inherit;background:var(--card);border:1px solid var(--sub);border-radius:8px}
.note{font-size:13px;color:var(--sub);margin:8px 0 12px}
input:focus,select:focus,button:focus-visible,a:focus-visible{outline:3px solid var(--accent);outline-offset:1px}
button,.button{display:inline-block;font:inherit;font-weight:600;padding:9px 18px;border-radius:8px;border:1px solid var(--accent);background:var(--accent);color:var(--accent-text);cursor:pointer;text-decoration:none}
.button.secondary{background:transparent;color:var(--accent)}
.button.small{font-size:13px;padding:4px 12px}
.button.danger-link{background:transparent;border-color:var(--bad);color:var(--bad)}
button.danger{background:var(--bad);border-color:var(--bad);color:var(--card)}
.actions{display:flex;gap:10px;flex-wrap:wrap;margin-top:16px}
a{color:var(--accent)}
code{background:var(--mute-bg);border-radius:4px;padding:1px 5px;font-size:13px;white-space:nowrap}
.narrow{max-width:640px;margin-left:auto;margin-right:auto}
.narrow.danger-zone{border-top:4px solid var(--bad)}
.narrow ul{padding-left:20px}.narrow li{margin-bottom:8px}
.result p{margin:2px 0}
footer{font-size:12px;color:var(--sub);margin-top:16px}
@media (max-width:680px){
section,.banner{padding:14px}
.tiles{grid-template-columns:1fr 1fr;gap:8px}.tile{padding:10px 14px}.tile strong{font-size:18px}
.tile:first-child{grid-column:1/-1;display:flex;justify-content:space-between;align-items:center;gap:12px}
.forms{grid-template-columns:1fr;gap:0}
table,tbody,td{display:block}thead{display:none}
tr{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1.2fr) auto;grid-template-areas:"pc pc state" "total free sync" "op op op";gap:8px 10px;border:1px solid var(--line);border-radius:10px;padding:12px;margin-top:10px}
td,tr:last-child td{border:0;padding:0;min-width:0}
td::before{content:attr(data-label);display:block;font-size:12px;color:var(--sub)}
td[data-label=PC]{grid-area:pc}td[data-label=状態]{grid-area:state;text-align:right}
td[data-label=容量]{grid-area:total}td[data-label=空き]{grid-area:free}td[data-label=設定]{grid-area:sync;text-align:right}
td[data-label=操作]{grid-area:op;text-align:right;border-top:1px solid var(--line);padding-top:8px}
td[data-label=操作]:empty{display:none}
td[data-label=PC]::before,td[data-label=状態]::before,td[data-label=操作]::before{content:none}
meter{width:100%}
.button.small{padding:9px 18px}
}
"#;

fn document(title: &str, header_action: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"ja\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<header><div class=\"wrap\"><h1>moyai<small>共有ストレージ</small></h1>{header_action}</div></header>\n<main class=\"wrap\">\n{body}\n</main>\n</body>\n</html>\n"
    )
}

fn banner_html(banner: &Banner) -> String {
    let class = if banner.ok { "banner" } else { "banner error" };
    let role = if banner.ok { "status" } else { "alert" };
    let mut out = format!("<div class=\"{class}\" role=\"{role}\"><h2>{}</h2>", escape(&banner.headline));
    for d in &banner.details {
        out.push_str(&format!("<p>{}</p>", escape(d)));
    }
    for h in &banner.hints {
        out.push_str(&format!("<p class=\"hint\">{}</p>", escape(h)));
    }
    out.push_str("</div>");
    out
}

fn badge(class: &str, text: &str) -> String {
    format!("<span class=\"badge {class}\">{}</span>", escape(text))
}

fn connection_badge(c: ConnectionState) -> String {
    let class = match c {
        ConnectionState::Connected | ConnectionState::Responding => "ok",
        ConnectionState::Unmounted => "warn",
        ConnectionState::Detached | ConnectionState::Silent => "bad",
        ConnectionState::Pending | ConnectionState::Removed => "",
    };
    badge(class, c.label())
}

fn node_row(s: &Snapshot, member: &MemberView, node: Option<&NodeStatus>) -> String {
    let ip = member.ip;
    let is_self = s.view.self_ip == Some(ip);
    let connection = node.map(|n| connection_badge(n.connection)).unwrap_or_default();
    let capacity = node.map(|n| n.capacity).unwrap_or(Capacity::Unknown);
    let (mut total, mut free) = capacity_texts(capacity);
    if capacity == Capacity::NotProvided {
        (total, free) = ("—".into(), "—".into());
    }
    let bar = match capacity {
        Capacity::Bytes { total, free } if total > 0 => {
            let used = 100 - (u128::from(free.min(total)) * 100 / u128::from(total)) as u64;
            format!("<meter min=\"0\" max=\"100\" high=\"90\" optimum=\"10\" value=\"{used}\">使用 {used}%</meter><span class=\"sub\">使用 {used}%</span>")
        }
        _ => String::new(),
    };
    let sync = match s.sync.state_of(ip) {
        MemberState::Matching => badge("ok", MemberState::Matching.label()),
        MemberState::Diverged => badge("warn", MemberState::Diverged.label()),
        other => badge("", other.label()),
    };
    // 自分の PC は削除できない（「この PC」は PC の欄に出る）
    let remove = if is_self {
        String::new()
    } else {
        format!("<a class=\"button small danger-link\" href=\"/remove?ip={ip}\">削除</a>")
    };
    let waiting = if member.joined { "" } else { "・参加待ち" };
    let own = if is_self { "・この PC" } else { "" };
    format!(
        "<tr data-ip=\"{ip}\"><td data-label=\"PC\"><div><span class=\"ip\">{ip}</span><span class=\"sub\">{role}{waiting}{own}</span></div></td><td data-label=\"状態\">{connection}</td><td data-label=\"容量\" class=\"num\">{total}</td><td data-label=\"空き\" class=\"num\"><div>{free}{bar}</div></td><td data-label=\"設定\">{sync}</td><td data-label=\"操作\">{remove}</td></tr>\n",
        role = member.role_label,
    )
}

pub fn status(s: &Snapshot, at: DateTime<Local>, banner: Option<&Banner>, values: &FormValues) -> String {
    let view = &s.view;
    let mut body = String::new();
    if let Some(b) = banner {
        body.push_str(&banner_html(b));
    }
    for notice in &s.sync.notices {
        body.push_str(&format!("<div class=\"banner warn\" role=\"alert\"><p>{}</p></div>", escape(notice)));
    }
    let silent: Vec<String> = s
        .nodes
        .iter()
        .filter(|n| n.connection == ConnectionState::Silent)
        .filter(|n| view.members.iter().any(|m| m.ip == n.ip && m.joined))
        .map(|n| n.ip.to_string())
        .collect();
    if !silent.is_empty() && banner.is_none() {
        body.push_str(&format!(
            "<div class=\"banner warn\" role=\"alert\"><h2>{ips} が応答しません</h2><p>{how}、PC の追加や設定の変更はできません。容量と空きの合計には含めていません。</p></div>",
            ips = silent.join("、"),
            // 削除の変更も残りの参加済みの全 PC の応答が要るので、2 台以上なら起動が必要
            how = if silent.len() == 1 { "起動するか削除するまで" } else { "起動するまで" },
        ));
    }
    let me = view.self_ip.map(|i| i.to_string()).unwrap_or_default();
    let reload = "<a class=\"button secondary small\" href=\"/\">再読み込み</a>";
    let Some(config) = view.config.as_ref().filter(|_| view.participating) else {
        body.push_str("<section><h2>この PC は参加していません</h2><p>参加している PC の Web 画面で、この PC を参加待ちとして追加してから、この PC で <code>sudo moyai join &lt;参加中の PC の IP&gt;</code> を実行してください。</p></section>");
        return document("moyai", reload, &body);
    };
    let revision = s.sync.revision.map(|r| r.0).unwrap_or(0);
    let (total, free) = total_texts(s);
    let mounted = s.pool_mounted() == Some(true);
    body.push_str(&format!(
        "<div class=\"tiles\"><div class=\"tile\"><span>共有ストレージ {pool}</span><strong>{mount}</strong></div><div class=\"tile\"><span>容量の合計</span><strong>{total}</strong></div><div class=\"tile\"><span>空きの合計</span><strong>{free}</strong></div></div>\n",
        pool = escape(&config.pool_dir),
        mount = if mounted { badge("ok", "マウントしている") } else { badge("bad", "マウントしていない") },
    ));
    body.push_str(&format!(
        "<section><div class=\"head\"><h2>参加する PC</h2><p><span>確定した変更の番号</span><strong>{revision}</strong></p></div><p class=\"sub asof\">この PC：{me}（{role}）。状態は {at} に取得しました。自動では更新しません。</p><table><thead><tr><th>PC</th><th>状態</th><th>容量</th><th>空き</th><th>設定</th><th></th></tr></thead><tbody>\n",
        role = view.role_label,
        at = at.format("%Y-%m-%d %H:%M:%S"),
    ));
    for member in &view.members {
        body.push_str(&node_row(s, member, s.nodes.iter().find(|n| n.ip == member.ip)));
    }
    body.push_str("</tbody></table></section>\n");

    if let Some(result) = s.sync.last_result.as_ref().filter(|_| banner.is_none()) {
        let lines: String = result.lines().iter().map(|l| format!("<p>{}</p>", escape(l))).collect();
        let kind = match result.kind {
            ChangeKind::Confirmed => badge("ok", "確定"),
            ChangeKind::AutoSynced => badge("ok", "自動で一致"),
            ChangeKind::RolledBack => badge("warn", "ロールバック"),
            ChangeKind::Rejected => badge("bad", "拒否"),
        };
        body.push_str(&format!("<section class=\"result\"><h2>直前の変更の結果 {kind}</h2>{lines}</section>\n"));
    }

    let selected = |v: &str| if values.role == v { " selected" } else { "" };
    // 古い画面の入力を残すフォームは、番号を古いままにして、最新の値を出す
    let stale = |kept: bool| values.seen.map(|r| r.0).filter(|r| kept && *r != revision);
    let stale_note = |seen: u64, latest: &str| {
        format!("<p class=\"note stale\">この入力は古い画面（変更の番号 {seen}）のものです。{latest}<a href=\"/\">最新の内容を読み込む</a></p>")
    };
    let add_stale = stale(!values.ip.is_empty() || !values.role.is_empty());
    let add_note = add_stale
        .map(|seen| stale_note(seen, &format!("最新の参加する PC は上の一覧です（変更の番号 {revision}）。")))
        .unwrap_or_default();
    let settings_stale = stale(values.lan_range.is_some() || values.min_free.is_some());
    let settings_note = settings_stale
        .map(|seen| {
            let latest = format!(
                "最新の値（変更の番号 {revision}）：LAN の範囲 {}、空きの下限 {}。",
                config.lan_range, config.min_free
            );
            stale_note(seen, &escape(&latest))
        })
        .unwrap_or_default();
    body.push_str(&format!(
        "<div class=\"forms\"><section><h2>PC を追加する</h2>{add_note}<form method=\"post\" action=\"/add\"><input type=\"hidden\" name=\"revision\" value=\"{add_revision}\"><label>IP アドレス<small>追加した後、その PC で sudo moyai join {me} を実行します</small><input type=\"text\" name=\"ip\" value=\"{ip}\" placeholder=\"例：192.168.1.20\" inputmode=\"decimal\" autocomplete=\"off\" required></label><label>役割<select name=\"role\"><option value=\"storage\"{storage}>ストレージを提供する</option><option value=\"client\"{client}>使うだけ</option></select></label><p class=\"note\">参加済みのすべての PC が起動しているときだけ反映します。数分かかることがあるので、終わるまで画面を閉じないでください。</p><button type=\"submit\">参加待ちとして追加</button></form></section>\n",
        ip = escape(&values.ip),
        storage = selected("storage"),
        client = selected("client"),
        add_revision = add_stale.unwrap_or(revision),
    ));
    let lan = values.lan_range.clone().unwrap_or_else(|| config.lan_range.to_string());
    let min = values.min_free.clone().unwrap_or_else(|| config.min_free.to_string());
    body.push_str(&format!(
        "<section><h2>全 PC の設定を変える</h2>{settings_note}<form method=\"post\" action=\"/settings\"><input type=\"hidden\" name=\"revision\" value=\"{settings_revision}\"><label>LAN の範囲<small>この範囲からの接続だけを許可します</small><input type=\"text\" name=\"lan_range\" value=\"{lan}\" autocomplete=\"off\" required></label><label>空きの下限<small>空きがこれ未満のディスクには、新しいファイルを置きません（例：20G）</small><input type=\"text\" name=\"min_free\" value=\"{min}\" autocomplete=\"off\" required></label><p class=\"note\">参加済みのすべての PC が起動しているときだけ反映します。数分かかることがあるので、終わるまで画面を閉じないでください。</p><button type=\"submit\">全 PC に反映</button></form><p class=\"note\">パスは設定ファイル /etc/moyai/moyai.toml を書き換えて <code>sudo moyai apply</code> で変えます。</p></section></div>\n",
        lan = escape(&lan),
        min = escape(&min),
        settings_revision = settings_stale.unwrap_or(revision),
    ));
    document("moyai", reload, &body)
}

/// POL-0304-CONFIRM-REMOVAL
pub fn confirm_removal(s: &Snapshot, member: &MemberView) -> String {
    let ip = member.ip;
    let silent = member.joined
        && s.nodes.iter().any(|n| n.ip == ip && n.connection == ConnectionState::Silent);
    let mut points = Vec::new();
    if member.storage {
        points.push(format!("{ip} のディスクにあるファイルは、共有ストレージから見えなくなります。ファイルは消えず、{ip} に残ります。"));
    }
    if silent {
        points.push(format!("{ip} は応答していません。{ip} の中のマウントと設定は、ここからは取り除けません。"));
    } else {
        points.push(format!("{ip} が応答すれば、moyai が置いたマウントと公開を取り除きます。データと設定ファイルは残ります。"));
    }
    let me = s.view.self_ip.map(|i| i.to_string()).unwrap_or_default();
    points.push(format!("後で参加し直すには、参加待ちとして追加してから、{ip} で sudo moyai join {me} を実行します。"));
    let list: String = points.iter().map(|p| format!("<li>{}</li>", escape(p))).collect();
    let revision = s.sync.revision.map(|r| r.0).unwrap_or(0);
    let body = format!(
        "<section class=\"narrow danger-zone\"><h2>{ip}（{role}）を削除しますか</h2><ul>{list}</ul><form method=\"post\" action=\"/remove\"><input type=\"hidden\" name=\"ip\" value=\"{ip}\"><input type=\"hidden\" name=\"revision\" value=\"{revision}\"><div class=\"actions\"><button type=\"submit\" class=\"danger\">削除する</button><a class=\"button secondary\" href=\"/\">やめる</a></div></form></section>",
        role = member.role_label,
    );
    document("moyai：削除の確認", "", &body)
}

pub fn state_error(message: &str) -> String {
    document(
        "moyai：記録を読めません",
        "",
        &format!("<section class=\"narrow\"><h2>この PC の記録を読めません</h2><p>{}</p><p>ファイルを直してから、再読み込みしてください。何も変えていません。</p></section>", escape(message)),
    )
}

pub fn forbidden(self_ip: Option<Ipv4Addr>) -> String {
    let link = match self_ip {
        Some(ip) => format!("<p><a class=\"button\" href=\"http://{ip}:8740/\">http://{ip}:8740/ で開き直す</a></p>"),
        None => "<p>この PC の IP アドレスの URL で開き直してください。</p>".into(),
    };
    document(
        "moyai：受け付けられません",
        "",
        &format!("<section class=\"narrow\"><h2>この操作は受け付けられません</h2><p>設定は、IP アドレスの URL で開いた画面からだけ変えられます。PC の名前で開いた場合や、ほかのサイトのページからの送信は受け付けません。何も変えていません。</p>{link}</section>"),
    )
}

pub fn not_found() -> String {
    document("moyai：ページがありません", "", "<section class=\"narrow\"><h2>ページがありません</h2><p><a href=\"/\">状態の画面に戻る</a></p></section>")
}
