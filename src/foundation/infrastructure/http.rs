//! HTTP の送受信。何を送るかは、使う側のコンテキストが決める。
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// リクエストの行とヘッダーの上限
const HEAD_LIMIT: usize = 16 * 1024;
/// リクエストを受け終えるまでと、レスポンスを送り終えるまでの、それぞれの上限
const IO_LIMIT: Duration = Duration::from_secs(10);
/// 同時に処理する接続の上限
const CONNECTION_LIMIT: usize = 64;

/// 受け付けを始める。戻り値を落としてもサーバーは動き続ける
pub fn serve(addr: SocketAddr, handler: Handler) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    let open = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || loop {
        let Ok((mut stream, peer)) = listener.accept() else {
            // 開けるファイルの数の上限などで、休まず繰り返さないようにする
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let std::net::IpAddr::V4(remote) = peer.ip() else { continue };
        if open.fetch_add(1, Ordering::SeqCst) >= CONNECTION_LIMIT {
            open.fetch_sub(1, Ordering::SeqCst);
            let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
            let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            continue;
        }
        /// 途中で失敗しても、接続の数を戻す
        struct Open(Arc<AtomicUsize>);
        impl Drop for Open {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let slot = Open(open.clone());
        let handler = handler.clone();
        // スレッドを作れなければ接続を閉じる
        let _ = std::thread::Builder::new().spawn(move || {
            let _slot = slot;
            let _ = answer(stream, remote, &handler);
        });
    });
    Ok(local)
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
}

/// 締め切りまでに読めた分を足す。0 は相手が閉じた
fn read_some(stream: &mut TcpStream, data: &mut Vec<u8>, deadline: Instant) -> io::Result<usize> {
    let mut buf = [0u8; 8192];
    stream.set_read_timeout(Some(remaining(deadline)?))?;
    let n = stream.read(&mut buf)?;
    data.extend_from_slice(&buf[..n]);
    Ok(n)
}

fn write_all(stream: &mut TcpStream, mut data: &[u8], deadline: Instant) -> io::Result<()> {
    while !data.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(data)? {
            0 => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            n => data = &data[n..],
        }
    }
    Ok(())
}

enum Incoming {
    Request(Request),
    /// 受け付けない。この状態コードを返す
    Refused(u16),
}

fn read_request(stream: &mut TcpStream, remote: Ipv4Addr, deadline: Instant) -> io::Result<Incoming> {
    let mut data = Vec::new();
    let end = loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break end;
        }
        if data.len() > HEAD_LIMIT {
            return Ok(Incoming::Refused(431));
        }
        if read_some(stream, &mut data, deadline)? == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
    };
    let Ok(head) = std::str::from_utf8(&data[..end]) else { return Ok(Incoming::Refused(400)) };
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next()) else {
        return Ok(Incoming::Refused(400));
    };
    if !version.starts_with("HTTP/1.") {
        return Ok(Incoming::Refused(400));
    }
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
        .collect();
    let mut request = Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body: Vec::new(),
        remote,
    };
    // ブラウザーもほかの moyai も、長さを付けて送る
    if request.header("Transfer-Encoding").is_some() {
        return Ok(Incoming::Refused(411));
    }
    let Ok(length) = request.header("Content-Length").map_or(Ok(0), str::parse::<u64>) else {
        return Ok(Incoming::Refused(400));
    };
    if length > BODY_LIMIT {
        return Ok(Incoming::Refused(413));
    }
    let mut body = data.split_off(end + 4);
    let length = length as usize;
    if body.len() < length && request.header("Expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) {
        write_all(stream, b"HTTP/1.1 100 Continue\r\n\r\n", deadline)?;
    }
    while body.len() < length {
        if read_some(stream, &mut body, deadline)? == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
    }
    body.truncate(length);
    request.body = body;
    Ok(Incoming::Request(request))
}

fn answer(mut stream: TcpStream, remote: Ipv4Addr, handler: &Handler) -> io::Result<()> {
    let (response, head_only, refused) = match read_request(&mut stream, remote, Instant::now() + IO_LIMIT)? {
        Incoming::Request(request) => {
            let head_only = request.method == "HEAD";
            (handler(request), head_only, false)
        }
        Incoming::Refused(status) => (Response::text(status, "refused"), false, true),
    };
    let reason = match response.status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n",
        response.status,
        response.content_type,
        response.body.len()
    );
    let deadline = Instant::now() + IO_LIMIT;
    write_all(&mut stream, head.as_bytes(), deadline)?;
    if !head_only {
        write_all(&mut stream, &response.body, deadline)?;
    }
    if refused {
        // 残りを読み捨ててから閉じないと、返した状態コードが相手に届かないことがある
        stream.shutdown(Shutdown::Write)?;
        let mut rest = Vec::new();
        while read_some(&mut stream, &mut rest, deadline)? > 0 && rest.len() as u64 <= 4 * BODY_LIMIT {}
    }
    Ok(())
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
                if done.1.len() as u64 > BODY_LIMIT {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                return Ok(done);
            }
            if n == 0 || data.len() as u64 > BODY_LIMIT + HEAD_LIMIT as u64 {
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

/// インターネットから取得する本文の上限
const DOWNLOAD_LIMIT: u64 = 64 * BODY_LIMIT;

/// 上限を超えたら、途中で切らずにエラーにする
fn read_limited(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    reader.take(limit + 1).read_to_end(&mut body)?;
    if body.len() as u64 > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "大きすぎます"));
    }
    Ok(body)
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
        let body = read_limited(response.into_reader(), DOWNLOAD_LIMIT)?;
        Ok(Fetched { status, rate_limit_remaining, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_over_limit_is_an_error() {
        assert_eq!(read_limited(&[1u8; 4][..], 4).unwrap().len(), 4);
        assert!(read_limited(&[1u8; 5][..], 4).is_err());
    }
}
