//! A small HTTP/1.1 server for the API and the pages. It replaced the library `tiny_http` in v0.34, which has no limits: a header line without
//! end filled the node's memory, eight requests that came a byte at a time stopped the pages for everybody, and an error while taking a connection ended
//! them for good (AUDIT_PREP F69 to F71). What it does is little on purpose: a request with an optional body of a known length or in chunks, one answer,
//! the next request. TLS is for a proxy in front of it.
//!
//! A connection costs nothing but one thread that waits. A slow or silent one has a time for each step and gives its place to a new one when all are
//! taken. The node is asked only when a request is there completely, by few at a time.
use crate::api::limit_key;
use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const MAX_CONNECTIONS: usize = 256;
/// ... of one address (`limit_key`). Everybody behind a proxy on this computer comes from it, so for that there is none.
const PER_IP: usize = 32;
/// Requests that are being answered at a time.
pub const AT_ONCE: usize = 4;
/// The request line and all headers.
const MAX_HEAD: usize = 16 << 10;
/// Largest body: a contract deploy carries up to 64 KiB of code (128 KiB as hex) plus key and signature.
pub const MAX_BODY: usize = 256 << 10;
/// Between two requests, for all of the headers, for the body, and for the answer (a wallet page takes 100 KB, some lines 10 KB/s).
const IDLE: Duration = Duration::from_secs(60);
const HEAD: Duration = Duration::from_secs(10);
const BODY: Duration = Duration::from_secs(30);
const ANSWER: Duration = Duration::from_secs(120);
/// ... of which so long without any progress.
const PAUSE: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Get,
    Head,
    Post,
    Other,
}

#[derive(Debug, PartialEq)]
pub struct Request {
    pub method: Method,
    /// path and query, as sent
    pub url: String,
    /// names in lower case
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        let h = self.headers.iter().find(|(n, _)| n == name)?;
        Some(&h.1)
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// How the body is sent.
#[derive(Debug, PartialEq)]
enum Body {
    Length(usize),
    Chunks,
}
#[derive(Debug, PartialEq)]
pub struct Head {
    rq: Request,
    old: bool,
    body: Body,
    keep: bool,
    /// the client waits for a word before it sends the body
    expects: bool,
}

/// The head of a request at the start of `b`, and its length. None: it is not complete. Err: the status to end the connection with.
/// Strict: what two programs could read in two ways is refused, or a proxy in front could take one request for two.
pub fn head(b: &[u8]) -> Result<Option<(Head, usize)>, u16> {
    // empty lines before a request are allowed (RFC 9112, 2.2)
    let skip = b.chunks(2).take_while(|c| *c == b"\r\n").count() * 2;
    let end = b[skip..].windows(4).position(|w| w == b"\r\n\r\n");
    let Some(end) = end.map(|e| e + skip).filter(|e| *e < MAX_HEAD) else {
        return if b.len() >= MAX_HEAD {
            Err(431)
        } else {
            Ok(None)
        };
    };
    let text = std::str::from_utf8(&b[skip..end]).map_err(|_| 400u16)?;
    if text
        .bytes()
        .any(|c| (c < 32 && c != b'\t' && c != b'\r' && c != b'\n') || c == 127)
    {
        return Err(400);
    }
    let mut lines = text.split("\r\n");
    let bare = |l: &str| l.contains(['\r', '\n']);
    let first = lines.next().unwrap_or_default();
    let parts: Vec<&str> = first.split(' ').collect();
    let [method, url, version] = parts[..] else {
        return Err(400);
    };
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
    };
    if bare(first) || !token(method) || !url.starts_with('/') {
        return Err(400);
    }
    let old = match version {
        "HTTP/1.1" => false,
        "HTTP/1.0" => true,
        _ => return Err(505),
    };
    let mut headers = vec![];
    for l in lines {
        let (name, value) = l.split_once(':').ok_or(400u16)?;
        if bare(l) || !token(name) {
            return Err(400);
        }
        headers.push((
            name.to_ascii_lowercase(),
            value.trim_matches([' ', '\t']).to_string(),
        ));
    }
    let all = |name: &str| -> Vec<&str> {
        let l = headers.iter().filter(|(n, _)| n == name);
        l.map(|(_, v)| v.as_str()).collect()
    };
    let body = match (&all("transfer-encoding")[..], &all("content-length")[..]) {
        ([], []) => Body::Length(0),
        ([], [n]) if !n.is_empty() && n.len() < 12 && n.bytes().all(|c| c.is_ascii_digit()) => {
            Body::Length(n.parse().map_err(|_| 400u16)?)
        }
        ([c], []) if !old && c.eq_ignore_ascii_case("chunked") => Body::Chunks,
        ([_], []) if !old => return Err(501),
        _ => return Err(400),
    };
    if matches!(body, Body::Length(n) if n > MAX_BODY) {
        return Err(413);
    }
    if all("host").len() > 1 {
        return Err(400);
    }
    let says = |name, what: &str| {
        let l = all(name);
        l.iter()
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case(what))
    };
    let keep = if old {
        says("connection", "keep-alive")
    } else {
        !says("connection", "close")
    };
    let expects = !old && says("expect", "100-continue");
    let rq = Request {
        method: match method {
            "GET" => Method::Get,
            "HEAD" => Method::Head,
            "POST" => Method::Post,
            _ => Method::Other,
        },
        url: url.to_string(),
        headers,
        body: vec![],
    };
    let h = Head {
        rq,
        old,
        body,
        keep,
        expects,
    };
    Ok(Some((h, end + 4)))
}

/// A body in chunks that is being read. It goes on where it was: whoever sends a byte at a time must not have all of it read again each time.
#[derive(Default)]
pub struct Chunks {
    pub body: Vec<u8>,
    /// how much of the input is done with
    pub at: usize,
    last: bool,
    trailers: usize,
}
impl Chunks {
    /// `b` begins where the body does, and is longer than the last time. True: the body is complete, and `at` is where it ends.
    pub fn read(&mut self, b: &[u8]) -> Result<bool, u16> {
        loop {
            let rest = &b[self.at..];
            let near = &rest[..rest.len().min(102)];
            let Some(l) = near.windows(2).position(|w| w == b"\r\n") else {
                return if near.len() < 102 {
                    Ok(false)
                } else {
                    Err(400)
                };
            };
            let line = &rest[..l];
            if self.last {
                // trailers are read over
                self.at += l + 2;
                self.trailers += 1;
                match (l, self.trailers) {
                    (0, _) => return Ok(true),
                    (_, 20..) => return Err(400),
                    _ => continue,
                }
            }
            // an extension after ";" says nothing
            let size = line.split(|c| *c == b';').next().unwrap_or_default();
            let size = std::str::from_utf8(size).map_err(|_| 400u16)?.trim_end();
            if size.is_empty() || size.len() > 6 || !size.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(400);
            }
            let n = usize::from_str_radix(size, 16).map_err(|_| 400u16)?;
            if n == 0 {
                (self.last, self.at) = (true, self.at + l + 2);
                continue;
            }
            if self.body.len() + n > MAX_BODY {
                return Err(413);
            }
            let Some(data) = rest.get(l + 2..l + 2 + n + 2) else {
                return Ok(false);
            };
            if !data.ends_with(b"\r\n") {
                return Err(400);
            }
            self.body.extend_from_slice(&data[..n]);
            self.at += l + 2 + n + 2;
        }
    }
}

struct Conn {
    s: Arc<TcpStream>,
    ip: IpAddr,
    since: Instant,
    /// waits for the next request
    idle: bool,
}
/// All connections, by number.
#[derive(Default)]
struct Conns(Mutex<(u64, HashMap<u64, Conn>)>);
impl Conns {
    /// A place for a new one, if need be that of one that has been idle, or else busy with one thing, for longest.
    fn enter(&self, s: &Arc<TcpStream>, ip: IpAddr, most: usize) -> Option<u64> {
        let mut g = self.0.lock().unwrap();
        let (last, l) = &mut *g;
        if !ip.is_loopback() && l.values().filter(|c| c.ip == ip).count() >= PER_IP {
            return None;
        }
        if l.len() >= most {
            let (n, c) = l.iter().min_by_key(|(n, c)| (!c.idle, c.since, **n))?;
            if !c.idle && c.since.elapsed() < Duration::from_secs(1) {
                return None;
            }
            let n = *n;
            let old = l.remove(&n).unwrap();
            let _ = old.s.shutdown(Shutdown::Both);
        }
        *last += 1;
        let c = Conn {
            s: s.clone(),
            ip,
            since: Instant::now(),
            idle: true,
        };
        l.insert(*last, c);
        Some(*last)
    }
    fn mark(&self, n: u64, idle: bool) {
        if let Some(c) = self.0.lock().unwrap().1.get_mut(&n) {
            (c.idle, c.since) = (idle, Instant::now());
        }
    }
    fn leave(&self, n: u64) {
        self.0.lock().unwrap().1.remove(&n);
    }
}

/// The place of a connection, given back however its thread ends.
struct Place<'a>(&'a Conns, u64);
impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.leave(self.1);
    }
}

/// Requests that are being answered.
struct Turns(Mutex<usize>, Condvar);
impl Turns {
    fn with<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut n = self.0.lock().unwrap();
        while *n == 0 {
            n = self.1.wait(n).unwrap();
        }
        *n -= 1;
        drop(n);
        struct Back<'a>(&'a Turns);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                *self.0.0.lock().unwrap() += 1;
                self.0.1.notify_one();
            }
        }
        let _back = Back(self);
        f()
    }
}

/// Answer requests for as long as the program runs. `f` gets the address a request comes from as it is, not that of somebody behind a proxy.
pub fn serve(
    l: TcpListener,
    most: usize,
    f: impl Fn(&Request, IpAddr) -> Reply + Send + Sync + 'static,
) {
    let (conns, f) = (Arc::new(Conns::default()), Arc::new(f));
    let turns = Arc::new(Turns(Mutex::new(AT_ONCE), Condvar::new()));
    thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else {
                // too many open files, mostly. It gets better when some leave
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let Ok(from) = s.peer_addr() else { continue };
            let (s, ip) = (Arc::new(s), limit_key(from.ip()));
            let Some(n) = conns.enter(&s, ip, most) else {
                continue;
            };
            let (conns2, f, turns) = (conns.clone(), f.clone(), turns.clone());
            let ran = thread::Builder::new().spawn(move || {
                let _place = Place(&conns2, n);
                let mut c = Line { s, had: vec![] };
                let _ = c.run(&|idle| conns2.mark(n, idle), &|rq| turns.with(|| f(rq, ip)));
                let _ = c.s.shutdown(Shutdown::Both);
            });
            if ran.is_err() {
                conns.leave(n);
            }
        }
    });
}

struct Line {
    s: Arc<TcpStream>,
    /// read and not used
    had: Vec<u8>,
}
impl Line {
    fn read(&mut self, until: Instant) -> io::Result<()> {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.s.set_read_timeout(Some(left))?;
        let mut b = [0u8; 8192];
        match (&*self.s).read(&mut b) {
            Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                self.had.extend_from_slice(&b[..n]);
                Ok(())
            }
            // what a timeout is called differs between systems
            Err(e) if e.kind() == ErrorKind::WouldBlock => Err(ErrorKind::TimedOut.into()),
            Err(e) => Err(e),
        }
    }
    fn write(&self, mut b: &[u8]) -> io::Result<()> {
        let until = Instant::now() + ANSWER;
        while !b.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            self.s.set_write_timeout(Some(left.min(PAUSE)))?;
            let n = (&*self.s).write(b)?;
            if n == 0 {
                return Err(ErrorKind::WriteZero.into());
            }
            b = &b[n..];
        }
        Ok(())
    }
    /// The next request, or the status to end with.
    fn next(&mut self, mark: &dyn Fn(bool)) -> io::Result<Result<Head, u16>> {
        mark(true);
        let idle = Instant::now() + IDLE;
        while self.had.is_empty() {
            self.read(idle)?;
        }
        mark(false);
        let until = Instant::now() + HEAD;
        let slow = |e: io::Error| match e.kind() {
            ErrorKind::TimedOut => Ok(Err(408)),
            _ => Err(e),
        };
        let mut h = loop {
            match head(&self.had) {
                Err(e) => return Ok(Err(e)),
                Ok(Some((h, n))) => {
                    self.had.drain(..n);
                    break h;
                }
                Ok(None) => {
                    if let Err(e) = self.read(until) {
                        return slow(e);
                    }
                }
            }
        };
        if h.expects && h.body != Body::Length(0) {
            self.write(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let until = Instant::now() + BODY;
        let mut c = Chunks::default();
        loop {
            match h.body {
                Body::Length(n) if self.had.len() >= n => {
                    h.rq.body = self.had.drain(..n).collect();
                    break;
                }
                Body::Length(_) => {}
                Body::Chunks => match c.read(&self.had) {
                    Err(e) => return Ok(Err(e)),
                    Ok(true) => {
                        self.had.drain(..c.at);
                        h.rq.body = c.body;
                        break;
                    }
                    // a chunk of one byte takes six
                    Ok(false) if self.had.len() > 6 * MAX_BODY => return Ok(Err(413)),
                    Ok(false) => {}
                },
            }
            if let Err(e) = self.read(until) {
                return slow(e);
            }
        }
        Ok(Ok(h))
    }
    fn run(&mut self, mark: &dyn Fn(bool), f: &dyn Fn(&Request) -> Reply) -> io::Result<()> {
        self.s.set_nodelay(true)?;
        loop {
            let h = match self.next(mark)? {
                Ok(h) => h,
                Err(status) => {
                    let r = Reply {
                        status,
                        headers: vec![],
                        body: vec![],
                    };
                    return self.answer(&r, false, false);
                }
            };
            let r = f(&h.rq);
            self.answer(&r, h.keep, h.rq.method == Method::Head)?;
            if !h.keep {
                return Ok(());
            }
        }
    }
    fn answer(&self, r: &Reply, keep: bool, only_head: bool) -> io::Result<()> {
        let mut out = format!("HTTP/1.1 {} {}\r\n", r.status, phrase(r.status));
        for (n, v) in &r.headers {
            debug_assert!(!v.contains(['\r', '\n']));
            out += &format!("{n}: {v}\r\n");
        }
        let connection = if keep { "keep-alive" } else { "close" };
        out += &format!(
            "Content-Length: {}\r\nConnection: {connection}\r\n\r\n",
            r.body.len()
        );
        let mut out = out.into_bytes();
        if !only_head {
            out.extend_from_slice(&r.body);
        }
        self.write(&out)
    }
}

fn phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    fn ok(b: &str) -> (Head, usize) {
        head(b.as_bytes()).unwrap().unwrap()
    }

    #[test]
    fn heads_that_are_understood() {
        let s = "GET /api/x?a=1 HTTP/1.1\r\nHost: node.example\r\nX-Y:  a b\t\r\n\r\nrest";
        let (h, n) = ok(s);
        assert_eq!(&s[n..], "rest");
        assert_eq!(
            (h.rq.method, h.rq.url.as_str(), h.keep, h.body),
            (Method::Get, "/api/x?a=1", true, Body::Length(0))
        );
        assert_eq!(
            (h.rq.header("host"), h.rq.header("x-y"), h.rq.header("no")),
            (Some("node.example"), Some("a b"), None)
        );
        let h = ok("POST / HTTP/1.1\r\ncontent-length: 12\r\nConnection: Close\r\nExpect: 100-Continue\r\n\r\n").0;
        assert_eq!(
            (h.rq.method, h.keep, h.body, h.expects),
            (Method::Post, false, Body::Length(12), true)
        );
        // nginx asks like this
        let h = ok("GET / HTTP/1.0\r\nHost: 127.0.0.1:8080\r\nConnection: close\r\n\r\n").0;
        assert!(!h.keep && h.old);
        assert!(
            ok("GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n")
                .0
                .keep
        );
        assert_eq!(
            ok("POST / HTTP/1.1\r\nTransfer-Encoding: Chunked\r\n\r\n")
                .0
                .body,
            Body::Chunks
        );
        assert_eq!(ok("\r\n\r\nGET / HTTP/1.1\r\n\r\n").1, 22);
        // any beginning of it is not complete, and never an error
        for i in 0..s.len() - 4 {
            assert_eq!(head(&s.as_bytes()[..i]), Ok(None), "{i}");
        }
    }

    #[test]
    fn heads_that_are_refused() {
        for (b, status) in [
            ("GET /\r\n\r\n", 400),
            ("GET  / HTTP/1.1\r\n\r\n", 400),
            ("GET http://x/ HTTP/1.1\r\n\r\n", 400),
            ("GET / HTTP/2.0\r\n\r\n", 505),
            ("G@T / HTTP/1.1\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nno colon\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nA : b\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nA: b\r\n folded\r\n\r\n", 400),
            ("GET / HTTP/1.1\nHost: x\r\n\r\n", 400),
            ("GET /a\nb HTTP/1.1\r\n\r\n", 400),
            ("GET /a\rb HTTP/1.1\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nA: b\nC: d\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nA: b\rC: d\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nA: \0\r\n\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", 400),
            // one request for this server and two for another, or the other way round
            (
                "POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
                400,
            ),
            (
                "POST / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n",
                400,
            ),
            ("POST / HTTP/1.1\r\nContent-Length: +5\r\n\r\n", 400),
            ("POST / HTTP/1.1\r\nContent-Length: 5, 5\r\n\r\n", 400),
            ("POST / HTTP/1.1\r\nContent-Length:\r\n\r\n", 400),
            (
                "POST / HTTP/1.1\r\nContent-Length: 99999999999999999999\r\n\r\n",
                400,
            ),
            (
                "POST / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
                501,
            ),
            ("POST / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n", 400),
            ("POST / HTTP/1.1\r\nContent-Length: 262145\r\n\r\n", 413),
        ] {
            assert_eq!(head(b.as_bytes()).err(), Some(status), "{b:?}");
        }
        assert_eq!(head(b"GET / HTTP/1.1\r\nA: \xff\r\n\r\n").err(), Some(400));
        let long = format!("GET / HTTP/1.1\r\nA: {}", "a".repeat(MAX_HEAD));
        assert_eq!(head(long.as_bytes()).err(), Some(431));
        assert_eq!(head(format!("{long}\r\n\r\n").as_bytes()).err(), Some(431));
    }

    #[test]
    fn bodies_in_chunks() {
        let s = b"5\r\nhello\r\n1;x=y\r\n \r\nA \r\n0123456789\r\n0\r\nT: x\r\n\r\nnext";
        let once = |b: &[u8]| {
            let mut c = Chunks::default();
            c.read(b).map(|done| (done, c.body, c.at))
        };
        let (done, b, n) = once(s).unwrap();
        assert!(done);
        assert_eq!(
            (b.as_slice(), &s[n..]),
            (&b"hello 0123456789"[..], &b"next"[..])
        );
        // a byte at a time it is the same
        let mut c = Chunks::default();
        for i in 0..n {
            assert_eq!(c.read(&s[..i]), Ok(false), "{i}");
            assert!(!once(&s[..i]).unwrap().0, "{i}");
        }
        assert_eq!((c.read(&s[..n]), c.body, c.at), (Ok(true), b, n));
        for bad in [
            "\r\n",
            "x\r\n",
            "-1\r\n",
            "+1\r\na\r\n",
            " 1\r\na\r\n",
            "1\r\nab\r\n",
            "1000000\r\n",
        ] {
            assert_eq!(once(bad.as_bytes()).err(), Some(400), "{bad:?}");
        }
        assert_eq!(once("a".repeat(200).as_bytes()).err(), Some(400));
        assert_eq!(once(b"50000\r\n").err(), Some(413));
        // each is small enough, all together are not
        let some = format!("10000\r\n{}\r\n", "a".repeat(0x10000));
        assert_eq!(once(some.repeat(4).as_bytes()).unwrap().1.len(), MAX_BODY);
        assert_eq!(once(some.repeat(5).as_bytes()).err(), Some(413));
        let endless = format!("0\r\n{}", "a: b\r\n".repeat(30));
        assert_eq!(once(endless.as_bytes()).err(), Some(400));
    }

    fn start(
        most: usize,
        f: impl Fn(&Request, IpAddr) -> Reply + Send + Sync + 'static,
    ) -> std::net::SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        serve(l, most, f);
        a
    }
    fn echo(rq: &Request, _: IpAddr) -> Reply {
        Reply {
            status: 200,
            headers: vec![("X", rq.url.clone())],
            body: rq.body.clone(),
        }
    }
    fn say(c: &mut TcpStream, b: &[u8]) {
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        c.write_all(b).unwrap();
    }
    fn hear(c: &mut TcpStream, n: usize) -> String {
        let mut b = vec![0; n];
        c.read_exact(&mut b).unwrap();
        String::from_utf8(b).unwrap()
    }
    fn all(c: &mut TcpStream) -> String {
        let mut b = String::new();
        c.read_to_string(&mut b).unwrap();
        b
    }

    #[test]
    fn one_request_after_the_other() {
        let a = start(10, echo);
        let mut c = TcpStream::connect(a).unwrap();
        say(&mut c, b"POST /1 HTTP/1.1\r\nContent-Length: 3\r\n\r\nabcPOST /2 HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nde\r\n");
        let first =
            "HTTP/1.1 200 OK\r\nX: /1\r\nContent-Length: 3\r\nConnection: keep-alive\r\n\r\nabc";
        assert_eq!(hear(&mut c, first.len()), first);
        say(
            &mut c,
            b"0\r\n\r\nHEAD /3 HTTP/1.1\r\nContent-Length: 1\r\nConnection: close\r\n\r\nzz",
        );
        let r = all(&mut c);
        assert_eq!(
            r,
            "HTTP/1.1 200 OK\r\nX: /2\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nde\
             HTTP/1.1 200 OK\r\nX: /3\r\nContent-Length: 1\r\nConnection: close\r\n\r\n"
        );
        let mut c = TcpStream::connect(a).unwrap();
        say(
            &mut c,
            b"POST / HTTP/1.1\r\nContent-Length: 1\r\nExpect: 100-continue\r\n\r\n",
        );
        assert_eq!(hear(&mut c, 25), "HTTP/1.1 100 Continue\r\n\r\n");
        let mut c = TcpStream::connect(a).unwrap();
        say(&mut c, b"nonsense\r\n\r\n");
        assert!(all(&mut c).starts_with("HTTP/1.1 400 Bad Request\r\n"));
    }

    /// Requests that are not there yet, and answers nobody reads, keep nobody from being answered.
    #[test]
    fn the_slow_do_not_hold_up_the_others() {
        let big = |rq: &Request, _: IpAddr| Reply {
            status: 200,
            headers: vec![],
            body: vec![b'x'; if rq.url == "/big" { 20 << 20 } else { 1 }],
        };
        let a = start(200, big);
        let mut held = vec![];
        for k in 0..60 {
            let mut c = TcpStream::connect(a).unwrap();
            say(
                &mut c,
                [
                    &b"GET /big HTTP/1.1\r\n\r\n"[..],
                    b"POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\nx",
                    b"GET / HT",
                ][k % 3],
            );
            held.push(c);
        }
        thread::sleep(Duration::from_millis(300));
        let begin = Instant::now();
        let mut c = TcpStream::connect(a).unwrap();
        say(&mut c, b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
        assert!(all(&mut c).ends_with("\r\n\r\nx"));
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "{:?}",
            begin.elapsed()
        );
    }

    /// A browser opens several connections at once and keeps them open. Each must be answered (AUDIT_PREP F56).
    #[test]
    fn burst_of_connections_is_answered() {
        let a = start(100, echo);
        let mut open: Vec<TcpStream> = (0..24).map(|_| TcpStream::connect(a).unwrap()).collect();
        for c in &mut open {
            say(c, b"GET /ui/ui.css HTTP/1.1\r\nHost: x\r\n\r\n");
        }
        for c in &mut open {
            assert_eq!(hear(c, 15), "HTTP/1.1 200 OK");
        }
    }

    #[test]
    fn a_new_one_gets_the_place_of_an_idle_one() {
        let a = start(3, echo);
        let mut l = vec![];
        for _ in 0..3 {
            let mut c = TcpStream::connect(a).unwrap();
            say(&mut c, b"GET / HTTP/1.1\r\n\r\n");
            hear(&mut c, 20);
            l.push(c);
            thread::sleep(Duration::from_millis(50));
        }
        let mut c = TcpStream::connect(a).unwrap();
        say(&mut c, b"GET /new HTTP/1.1\r\nConnection: close\r\n\r\n");
        assert!(all(&mut c).contains("X: /new"));
        all(&mut l[0]); // ends: it was the one that had waited longest
        say(
            &mut l[2],
            b"GET /still HTTP/1.1\r\nConnection: close\r\n\r\n",
        );
        assert!(all(&mut l[2]).contains("X: /still"));
    }

    #[test]
    fn few_are_answered_at_a_time() {
        let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, m) = (now.clone(), most.clone());
        let a = start(100, move |rq, ip| {
            m.fetch_max(n.fetch_add(1, Relaxed) + 1, Relaxed);
            thread::sleep(Duration::from_millis(20));
            n.fetch_sub(1, Relaxed);
            echo(rq, ip)
        });
        let l: Vec<_> = (0..40)
            .map(|_| {
                thread::spawn(move || {
                    let mut c = TcpStream::connect(a).unwrap();
                    say(&mut c, b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
                    assert!(all(&mut c).starts_with("HTTP/1.1 200"));
                })
            })
            .collect();
        l.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(most.load(Relaxed), AT_ONCE);
    }
}
