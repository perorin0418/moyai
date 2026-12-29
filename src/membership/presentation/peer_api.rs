//! PC の間の通信（/peer/…）を受け付ける。送り元の確認は application 層が行う
use crate::foundation::infrastructure::http::{Request, Response};
use crate::membership::application::Membership;
use serde::{de::DeserializeOwned, Serialize};
use std::net::Ipv4Addr;

fn reply<Q: DeserializeOwned, A: Serialize>(req: &Request, f: impl FnOnce(Ipv4Addr, &Q) -> A) -> Response {
    let Ok(body) = serde_json::from_slice::<Q>(&req.body) else {
        return Response::text(400, "bad request");
    };
    match serde_json::to_vec(&f(req.remote, &body)) {
        Ok(out) => Response::json(200, out),
        Err(_) => Response::text(500, "error"),
    }
}

pub fn handle(membership: &Membership, req: &Request) -> Response {
    // ブラウザーで開いたページからの送信を拒む：ほかの moyai は Origin を付けず、Host は IP にする
    let host = req.header("Host").unwrap_or("");
    let host_is_ip = host.split(':').next().is_some_and(|h| h.parse::<Ipv4Addr>().is_ok());
    let origin_ok = req.header("Origin").is_none_or(|o| o == format!("http://{host}"));
    let json = req.header("Content-Type").is_some_and(|c| c.starts_with("application/json"));
    if !host_is_ip || !origin_ok || !json {
        return Response::text(403, "forbidden");
    }
    if req.method != "POST" {
        return Response::text(405, "method not allowed");
    }
    let m = membership;
    match req.path() {
        "/peer/reserve" => reply(req, |from, q| m.handle_reserve(from, q)),
        "/peer/extend" => reply(req, |from, q| m.handle_extend(from, q)),
        "/peer/release" => reply(req, |from, q| m.handle_release(from, q)),
        "/peer/distribute" => reply(req, |from, q| m.handle_distribute(from, q)),
        "/peer/confirm" => reply(req, |from, q| m.handle_confirm(from, q)),
        "/peer/result" => reply(req, |from, q| m.handle_result(from, q)),
        "/peer/status" => reply(req, |from, q| m.handle_status(from, q)),
        "/peer/config" => reply(req, |from, q| m.handle_config(from, q)),
        "/peer/join" => reply(req, |from, q| m.handle_join(from, q)),
        "/peer/removed" => reply(req, |from, q| m.handle_removed(from, q)),
        "/peer/in-use" => reply(req, |from, q| m.handle_in_use(from, q)),
        _ => Response::text(404, "not found"),
    }
}
