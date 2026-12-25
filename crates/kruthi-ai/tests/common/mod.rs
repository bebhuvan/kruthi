#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Captured HTTP request received by [`MockHttpServer`].
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

/// Canned HTTP response returned by a [`MockHttpServer`] handler.
#[derive(Debug, Clone)]
pub enum MockResponse {
    Json {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    },
    Sse {
        chunks: Vec<String>,
        delay_between_chunks: Option<Duration>,
    },
}

impl MockResponse {
    pub fn ok_json(body: impl Into<String>) -> Self {
        Self::Json {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn json_status(status: u16, body: impl Into<String>) -> Self {
        Self::Json {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn json_status_with_headers(
        status: u16,
        headers: Vec<(String, String)>,
        body: impl Into<String>,
    ) -> Self {
        Self::Json {
            status,
            headers,
            body: body.into(),
        }
    }

    pub fn sse(chunks: Vec<String>) -> Self {
        Self::Sse {
            chunks,
            delay_between_chunks: None,
        }
    }
}

type HandlerFn = Arc<dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync>;

/// Zero-dependency local HTTP/1.1 mock server bound to `127.0.0.1:0`.
pub struct MockHttpServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    thread: Option<JoinHandle<()>>,
}

impl MockHttpServer {
    pub fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback mock server");
        let addr = listener.local_addr().expect("local_addr");
        let shutdown = Arc::new(AtomicBool::new(false));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let handler: HandlerFn = Arc::new(handler);

        let shutdown_clone = Arc::clone(&shutdown);
        let recorded_clone = Arc::clone(&recorded);

        let thread = thread::spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_clone.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    continue;
                };
                if shutdown_clone.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

                if let Some(req) = read_http_request(&mut stream) {
                    let resp = handler(&req);
                    recorded_clone.lock().unwrap().push(req);
                    write_http_response(&mut stream, resp);
                }
            }
        });

        Self {
            addr,
            shutdown,
            recorded,
            thread: Some(thread),
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().unwrap().clone()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Wake blocking `listener.incoming()` deterministically without sleeps.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];

    let header_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = find_header_end(&buf) {
                    break pos;
                }
            }
            Err(_) => return None,
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next()?;
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next()?.to_string();
    let path = req_parts.next()?.to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    let body_start = header_end + 4;
    let mut body_bytes = buf[body_start..].to_vec();
    while body_bytes.len() < content_length {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => body_bytes.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    body_bytes.truncate(content_length);

    Some(RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body_bytes).to_string(),
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn write_http_response(stream: &mut TcpStream, response: MockResponse) {
    match response {
        MockResponse::Json {
            status,
            headers,
            body,
        } => {
            let reason = status_reason(status);
            let mut head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (k, v) in headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            head.push_str("\r\n");
            let _ = write_ignore_disconnect(stream, head.as_bytes());
            let _ = write_ignore_disconnect(stream, body.as_bytes());
            let _ = stream.flush();
        }
        MockResponse::Sse {
            chunks,
            delay_between_chunks,
        } => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            if !write_ignore_disconnect(stream, head.as_bytes()) {
                return;
            }
            let _ = stream.flush();

            for chunk in chunks {
                let frame = format!("{:x}\r\n{}\r\n", chunk.len(), chunk);
                if !write_ignore_disconnect(stream, frame.as_bytes()) {
                    return;
                }
                if let Err(e) = stream.flush() {
                    if matches!(
                        e.kind(),
                        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                    ) {
                        return;
                    }
                }
                if let Some(d) = delay_between_chunks {
                    thread::sleep(d);
                }
            }
            let _ = write_ignore_disconnect(stream, b"0\r\n\r\n");
            let _ = stream.flush();
        }
    }
}

fn write_ignore_disconnect(stream: &mut TcpStream, data: &[u8]) -> bool {
    match stream.write_all(data) {
        Ok(()) => true,
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) =>
        {
            false
        }
        Err(_) => false,
    }
}
