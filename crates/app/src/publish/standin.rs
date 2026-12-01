//! Stand-in servers on 127.0.0.1 for tests: a site or a storage that records every request in
//! full (the request line, every header as sent, the body) and answers as a handler says. Each
//! stops when dropped: its thread ends and its socket closes, so nothing outlives the test.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One request as the stand-in saw it: the request line without the HTTP version (such as
/// `PUT /b/k?x=1`), every header as sent (names in lower case, in order) and the body.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) line: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Seen {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    /// The path without the query.
    pub(crate) fn path(&self) -> &str {
        let target = self.line.split_once(' ').map_or("", |(_, t)| t);
        target.split('?').next().unwrap_or(target)
    }
}

/// What the stand-in answers to one request.
#[derive(Debug, Clone)]
pub(crate) enum Answer {
    /// A status, headers and a body.
    Status(u16, Vec<(&'static str, String)>, String),
    /// Says nothing until the stand-in is stopped.
    Hang,
    /// Closes the connection without a word.
    Drop,
}

/// A status with a JSON body (or none when `body` is empty).
pub(crate) fn json_answer(code: u16, body: &str) -> Answer {
    let headers = if body.is_empty() { vec![] } else { vec![("Content-Type", "application/json".to_string())] };
    Answer::Status(code, headers, body.to_string())
}

/// A status with a JSON body and a `retry-after`.
pub(crate) fn retry_answer(code: u16, body: &str, seconds: u32) -> Answer {
    Answer::Status(code, vec![("Content-Type", "application/json".to_string()), ("Retry-After", seconds.to_string())], body.to_string())
}

pub(crate) struct Standin {
    pub(crate) port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Standin {
    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    pub(crate) fn lines(&self) -> Vec<String> {
        self.seen().into_iter().map(|s| s.line).collect()
    }
    pub(crate) fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Standin {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept; the thread sees the stop and ends, closing the listener.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A stand-in that answers each request with `handler`, given the request and how many earlier
/// requests had the same line. Each connection is served on a thread of its own, so a request
/// that hangs holds up no other.
pub(crate) fn standin(handler: impl Fn(&Seen, usize) -> Answer + Send + Sync + 'static) -> Standin {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let (seen2, stop2) = (seen.clone(), stop.clone());
    let handler = Arc::new(handler);
    let thread = std::thread::spawn(move || {
        let mut serving: Vec<JoinHandle<()>> = Vec::new();
        for conn in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut conn) = conn else { continue };
            let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
            let Some(req) = read_full(&conn) else { continue };
            let same = {
                let mut seen = seen2.lock().unwrap();
                let same = seen.iter().filter(|r: &&Seen| r.line == req.line).count();
                seen.push(req.clone());
                same
            };
            let (handler, stop3) = (handler.clone(), stop2.clone());
            serving.push(std::thread::spawn(move || match handler(&req, same) {
                Answer::Status(code, headers, body) => {
                    let mut out = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                    for (k, v) in headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    out.push_str(&body);
                    let _ = conn.write_all(out.as_bytes());
                    let _ = conn.flush();
                }
                Answer::Hang => {
                    let until = Instant::now() + Duration::from_secs(10);
                    while !stop3.load(Ordering::SeqCst) && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Answer::Drop => drop(conn),
            }));
        }
        for t in serving {
            let _ = t.join();
        }
    });
    Standin { port, seen, stop, thread: Some(thread) }
}

fn read_full(conn: &TcpStream) -> Option<Seen> {
    let mut r = BufReader::new(conn.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let line = line.trim_end().trim_end_matches(" HTTP/1.1").to_string();
    if line.is_empty() {
        return None;
    }
    let mut headers = Vec::new();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':')?;
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
        if k == "content-length" {
            len = v.parse().ok()?;
        }
        headers.push((k, v));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(Seen { line, headers, body })
}

/// A port on 127.0.0.1 where nobody listens, held for as long as this lives: it is the local end
/// of a live connection, so no listener can take it meanwhile, and a connection to it is refused.
pub(crate) struct ClosedPort {
    pub(crate) port: u16,
    _hold: (TcpListener, TcpStream, TcpStream),
}

pub(crate) fn closed_port() -> ClosedPort {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    ClosedPort { port: client.local_addr().unwrap().port(), _hold: (listener, client, server) }
}
