//! Web 画面のリクエストの処理。JavaScript を使わず、POST には結果を出した画面を返す
use super::pages::{self, Banner, FormValues};
use crate::console::application::StatusBoard;
use crate::foundation::infrastructure::http::{Request, Response};
use crate::membership::application::ChangeOutcome;
use crate::membership::domain::{Change, ConfigRevision, LanRange, MinFree, Role};
use std::net::Ipv4Addr;

/// POL-0301-REQUEST-ORIGIN
fn origin_allowed(req: &Request) -> bool {
    let Some(host) = req.header("Host") else { return false };
    let name = match host.split_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        Some(_) => return false,
        None => host,
    };
    name.parse::<Ipv4Addr>().is_ok() && req.header("Origin") == Some(format!("http://{host}").as_str())
}

pub fn handle(board: &StatusBoard, req: &Request) -> Response {
    // 壊れた記録を「参加していない」と出さない
    if let Some(e) = board.membership.state_error() {
        return Response::html(500, pages::state_error(&e));
    }
    match (req.method.as_str(), req.path()) {
        ("GET", "/") => page(board, 200, None, &FormValues::default()),
        ("GET", "/remove") => confirm_removal(board, req),
        ("POST", "/add" | "/remove" | "/settings") => {
            if !origin_allowed(req) {
                return Response::html(403, pages::forbidden(board.membership.view().self_ip));
            }
            post(board, req)
        }
        _ => Response::html(404, pages::not_found()),
    }
}

fn page(board: &StatusBoard, status: u16, banner: Option<Banner>, values: &FormValues) -> Response {
    // 取得の時刻は、問い合わせを始めた時刻を出す
    let at = board.membership.clock.local();
    let snapshot = board.snapshot();
    Response::html(status, pages::status(&snapshot, at, banner.as_ref(), values))
}

fn confirm_removal(board: &StatusBoard, req: &Request) -> Response {
    let ip = req.query().iter().find(|(k, _)| k == "ip").and_then(|(_, v)| v.parse::<Ipv4Addr>().ok());
    let snapshot = board.snapshot();
    match ip.and_then(|ip| snapshot.view.members.iter().find(|m| m.ip == ip)) {
        Some(member) => Response::html(200, pages::confirm_removal(&snapshot, member)),
        None => Response::html(404, pages::not_found()),
    }
}

fn post(board: &StatusBoard, req: &Request) -> Response {
    let form = req.form();
    let field = |name: &str| form.iter().find(|(k, _)| k == name).map(|(_, v)| v.trim()).unwrap_or("");
    let mut values = FormValues::default();
    // 画面で見た変更の番号（INV-0009）。無ければ古い画面とみなす
    let seen = Some(ConfigRevision(field("revision").parse().unwrap_or(0)));
    let change = match req.path() {
        "/add" => {
            values.ip = field("ip").to_string();
            values.role = field("role").to_string();
            let role = match field("role") {
                "storage" => Ok(Role::Storage),
                "client" => Ok(Role::Client),
                _ => Err("役割を選んでください".to_string()),
            };
            field("ip")
                .parse()
                .map_err(|_| format!("「{}」は IPv4 アドレスではありません", field("ip")))
                .and_then(|ip| role.map(|role| Change::Add { ip, role }))
        }
        "/remove" => field("ip")
            .parse()
            .map(|ip| Change::Remove { ip })
            .map_err(|_| "削除する PC の IP が正しくありません".to_string()),
        _ => {
            values.lan_range = Some(field("lan_range").to_string());
            values.min_free = Some(field("min_free").to_string());
            LanRange::parse(field("lan_range"))
                .and_then(|lan_range| {
                    MinFree::parse(field("min_free")).map(|min_free| Change::Settings { lan_range, min_free })
                })
                .map_err(|e| e.0)
        }
    };
    let added = match &change {
        Ok(Change::Add { ip, .. }) => Some(*ip),
        _ => None,
    };
    let outcome = match change {
        Ok(change) => board.membership.change(change, seen),
        Err(message) => board.membership.reject_input(message),
    };
    match outcome {
        ChangeOutcome::Confirmed(result) => {
            let mut lines = result.lines();
            let headline = lines.remove(0);
            if let (Some(ip), Some(me)) = (added, board.membership.view().self_ip) {
                lines.push(format!("{ip} を参加待ちにしました。{ip} で sudo moyai join {me} を実行してください"));
            }
            page(board, 200, Some(Banner::success(&headline, lines)), &FormValues::default())
        }
        ChangeOutcome::Rejected(p) => {
            // 古い画面の入力は、番号も古いままにする。もう一度送るだけでほかの人の変更を上書きしないように
            values.seen = seen;
            page(board, 200, Some(Banner::error(&p.headline, p.details, p.hints)), &values)
        }
        ChangeOutcome::RolledBack(p) => {
            page(board, 200, Some(Banner::error(&p.headline, p.details, p.hints)), &values)
        }
    }
}
