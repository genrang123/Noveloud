use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .unwrap()
}

pub struct Fake {
    pub url: String,
    pub received: Arc<Mutex<Vec<Value>>>,
    stopped: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    addr: std::net::SocketAddr,
}
impl Fake {
    /// Handler returns a complete HTTP response. Empty bytes simulate a dropped request.
    pub fn start(handler: impl Fn(&Value) -> Vec<u8> + Send + 'static) -> Self {
        Self::start_with_writer(move |value, socket| {
            let _ = socket.write_all(&handler(value));
        })
    }
    /// Write headers and chunks independently to test response-stage timing.
    pub fn start_with_writer(handler: impl Fn(&Value, &mut TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::clone(&received);
        let stopped = Arc::new(AtomicBool::new(false));
        let quit = Arc::clone(&stopped);
        let thread = thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                if quit.load(Ordering::Acquire) {
                    break;
                }
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(4)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim(), "POST /v1/chat/completions HTTP/1.1");
                let mut length = None;
                loop {
                    line.clear();
                    let n = reader.read_line(&mut line).unwrap();
                    assert!(n > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                let mut bytes = vec![0; length.unwrap()];
                reader.read_exact(&mut bytes).unwrap();
                let v: Value = serde_json::from_slice(&bytes).unwrap();
                requests.lock().unwrap().push(v.clone());
                handler(&v, &mut socket);
            }
        });
        Self {
            url: format!("http://{addr}/v1"),
            received,
            stopped,
            thread: Some(thread),
            addr,
        }
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let outcome = thread.join();
            if !std::thread::panicking() {
                outcome.unwrap();
            }
        }
    }
}
pub fn http(content_type: &str, body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).into_bytes()
}
pub fn completion(value: Value) -> Vec<u8> {
    http("application/json",&json!({"choices":[{"message":{"content":value.to_string()},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":25,"prompt_tokens_details":{"cached_tokens":80},"completion_tokens_details":{"reasoning_tokens":10},"total_tokens":125}}).to_string())
}
