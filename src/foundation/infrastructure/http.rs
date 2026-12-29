//! HTTP の送受信。何を送るかは、使う側のコンテキストが決める。
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 受け付けるリクエストとレスポンスの本文の上限
const BODY_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// クエリを含むパス
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub remote: Ipv4Addr,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("/")
    }
    pub fn query(&self) -> Vec<(String, String)> {
        parse_form(self.target.split_once('?').map(|(_, q)| q).unwrap_or(""))
    }
    pub fn form(&self) -> Vec<(String, String)> {
        parse_form(&String::from_utf8_lossy(&self.body))
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn html(status: u16, body: String) -> Self {
        Response { status, content_type: "text/html; charset=utf-8", body: body.into_bytes() }
    }
    pub fn json(status: u16, body: Vec<u8>) -> Self {
        Response { status, content_type: "application/json", body }
    }
    pub fn text(status: u16, body: &str) -> Self {
        Response { status, content_type: "text/plain; charset=utf-8", body: body.as_bytes().to_vec() }
    }
}

/// application/x-www-form-urlencoded を読む
pub fn parse_form(s: &str) -> Vec<(String, String)> {
    fn decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' => {
                    let hex = bytes
                        .get(i + 1..i + 3)
                        .and_then(|h| std::str::from_utf8(h).ok())
                        .and_then(|h| u8::from_str_radix(h, 16).ok());
                    match hex {
                        Some(b) => {
                            out.push(b);
                            i += 2;
                        }
                        None => out.push(b'%'),
                    }
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

pub type Handler = Arc<dyn Fn(Request) -> Response + Send + Sync>;

/// 受け付けを始める。戻り値を落としてもサーバーは動き続ける
pub fn serve(addr: SocketAddr, handler: Handler) -> io::Result<SocketAddr> {
    let server = tiny_http::Server::http(addr).map_err(|e| io::Error::other(e.to_string()))?;
    let local = server.server_addr().to_ip().ok_or_else(|| io::Error::other("IP ではありません"))?;
    std::thread::spawn(move || {
        for mut raw in server.incoming_requests() {
            let handler = handler.clone();
            std::thread::spawn(move || {
                let remote = match raw.remote_addr().map(|a| a.ip()) {
                    Some(std::net::IpAddr::V4(ip)) => ip,
                    _ => return,
                };
                let mut body = Vec::new();
                if raw.as_reader().take(BODY_LIMIT).read_to_end(&mut body).is_err() {
                    return;
                }
                let request = Request {
                    method: raw.method().to_string(),
                    target: raw.url().to_string(),
                    headers: raw
                        .headers()
                        .iter()
                        .map(|h| (h.field.to_string(), h.value.to_string()))
                        .collect(),
                    body,
                    remote,
                };
                let res = handler(request);
                let mut reply = tiny_http::Response::from_data(res.body)
                    .with_status_code(res.status)
                    .with_chunked_threshold(usize::MAX);
                for (k, v) in [
                    ("Content-Type", res.content_type),
                    ("Cache-Control", "no-store"),
                    ("X-Frame-Options", "DENY"),
                    ("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'"),
                ] {
                    if let Ok(h) = tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()) {
                        reply.add_header(h);
                    }
                }
                let _ = raw.respond(reply);
            });
        }
    });
    Ok(local)
}

/// PC の間の通信の送信
pub trait Transport: Send + Sync {
    /// JSON を POST して、状態コードと本文を返す。`from` は送り元にする IP
    fn post(
        &self,
        from: Option<Ipv4Addr>,
        to: Ipv4Addr,
        path: &str,
        body: &[u8],
        timeout: Duration,
    ) -> io::Result<(u16, Vec<u8>)>;
}

pub struct HttpTransport {
    pub port: u16,
}

impl Default for HttpTransport {
    fn default() -> Self {
        HttpTransport { port: 8740 }
    }
}

impl Transport for HttpTransport {
    fn post(
        &self,
        from: Option<Ipv4Addr>,
        to: Ipv4Addr,
        path: &str,
        body: &[u8],
        timeout: Duration,
    ) -> io::Result<(u16, Vec<u8>)> {
        use socket2::{Domain, Socket, Type};
        // 接続と応答を合わせて timeout 以内にする
        let deadline = Instant::now() + timeout;
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        if let Some(ip) = from {
            socket.bind(&SocketAddr::from((ip, 0)).into())?;
        }
        socket.connect_timeout(&SocketAddr::from((to, self.port)).into(), timeout)?;
        let mut stream: std::net::TcpStream = socket.into();
        let remaining = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
        };
        stream.set_write_timeout(Some(remaining()?))?;
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: {to}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(body)?;
        let mut data = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            stream.set_read_timeout(Some(remaining()?))?;
            let n = stream.read(&mut buf)?;
            if n > 0 {
                data.extend_from_slice(&buf[..n]);
            }
            if let Some(done) = parse_response(&data, n == 0) {
                return Ok(done);
            }
            if n == 0 || data.len() as u64 > BODY_LIMIT {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
        }
    }
}

fn parse_response(data: &[u8], closed: bool) -> Option<(u16, Vec<u8>)> {
    let end = data.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&data[..end]).ok()?;
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    let body = &data[end + 4..];
    let length = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
    });
    match length {
        Some(n) if body.len() >= n => Some((status, body[..n].to_vec())),
        None if closed => Some((status, body.to_vec())),
        _ => None,
    }
}

#[derive(Debug, Clone, Default)]
pub struct Fetched {
    pub status: u16,
    /// x-ratelimit-remaining ヘッダー
    pub rate_limit_remaining: Option<String>,
    pub body: Vec<u8>,
}

pub trait WebFetch: Send + Sync {
    fn get(&self, url: &str, timeout: Duration) -> io::Result<Fetched>;
}

pub struct UreqFetch;

impl WebFetch for UreqFetch {
    fn get(&self, url: &str, timeout: Duration) -> io::Result<Fetched> {
        let response = match ureq::get(url).set("User-Agent", "moyai").timeout(timeout).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(e) => return Err(io::Error::other(e.to_string())),
        };
        let status = response.status();
        let rate_limit_remaining = response.header("x-ratelimit-remaining").map(str::to_string);
        let mut body = Vec::new();
        response.into_reader().take(64 * BODY_LIMIT).read_to_end(&mut body)?;
        Ok(Fetched { status, rate_limit_remaining, body })
    }
}
