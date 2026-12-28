//! OpenAI Realtime synchronous WebSocket synthesis (new session per part).

mod protocol;

use crate::{Access, Audio, Failure, Speech};
use protocol::{
    Collector, Step, build_instructions, classify_http_status, response_create_json,
    session_update_json, validate_and_build_url,
};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tungstenite::http::Uri;
use tungstenite::protocol::{WebSocket, WebSocketConfig};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{ClientRequestBuilder, Error as WsError, Message, client::connect_with_config};

const MAX_WS_FRAME_BYTES: usize = 8 * 1024 * 1024;
const READ_POLL: Duration = Duration::from_secs(1);
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const SESSION_TIMEOUT: Duration = Duration::from_secs(90);

pub fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Failure::Cancelled);
    }
    let ws_url = validate_and_build_url(access, speech)?;
    let uri: Uri = ws_url.parse().map_err(|_| Failure::Unsupported)?;
    let req = ClientRequestBuilder::new(uri)
        .with_header("Authorization", format!("Bearer {}", access.key.trim()));
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_FRAME_BYTES))
        .max_frame_size(Some(MAX_WS_FRAME_BYTES));

    let (mut socket, _) = connect_with_config(req, Some(cfg), 0).map_err(map_connect_error)?;
    apply_timeouts(&socket);

    let result = drive_session(&mut socket, speech, cancel);
    let _ = socket.close(None);
    result
}

fn apply_timeouts(socket: &WebSocket<MaybeTlsStream<TcpStream>>) {
    let tcp = match socket.get_ref() {
        MaybeTlsStream::Plain(tcp) => Some(tcp),
        MaybeTlsStream::NativeTls(tls) => Some(tls.get_ref()),
        _ => None,
    };
    if let Some(tcp) = tcp {
        let _ = tcp.set_read_timeout(Some(READ_POLL));
        let _ = tcp.set_write_timeout(Some(WRITE_TIMEOUT));
    }
}

fn map_connect_error(err: WsError) -> Failure {
    match err {
        WsError::Http(resp) => {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok());
            classify_http_status(resp.status().as_u16(), retry_after, resp.body().as_deref())
        }
        WsError::Url(_) | WsError::HttpFormat(_) => Failure::Unsupported,
        _ => Failure::Unsent,
    }
}

fn drive_session<S: Read + Write>(
    socket: &mut WebSocket<S>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    let deadline = Instant::now() + SESSION_TIMEOUT;
    let instructions = build_instructions(speech);
    let mut collector = Collector::new();

    if cancel.load(Ordering::Relaxed) {
        return Err(Failure::Cancelled);
    }
    socket
        .send(Message::text(session_update_json(speech, &instructions)))
        .map_err(|_| Failure::Unsent)?;

    read_until(socket, &mut collector, cancel, deadline, Step::SessionReady)?;

    if cancel.load(Ordering::Relaxed) {
        return Err(Failure::Cancelled);
    }
    collector.dispatched = true;
    socket
        .send(Message::text(response_create_json(speech, &instructions)))
        .map_err(|_| Failure::Uncertain)?;

    read_until(socket, &mut collector, cancel, deadline, Step::Done)?;
    collector.into_audio()
}

fn read_until<S: Read + Write>(
    socket: &mut WebSocket<S>,
    collector: &mut Collector,
    cancel: &AtomicBool,
    deadline: Instant,
    target: Step,
) -> Result<(), Failure> {
    let mut last_rx = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline || now.saturating_duration_since(last_rx) >= IDLE_TIMEOUT {
            return Err(transport_failure(collector.dispatched));
        }
        match socket.read() {
            Ok(Message::Text(text)) => {
                last_rx = Instant::now();
                let step = collector.push_event(text.as_str(), cancel.load(Ordering::Relaxed))?;
                if step == target {
                    return Ok(());
                }
            }
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
            Ok(Message::Binary(_)) => return Err(Failure::InvalidAudio),
            Ok(Message::Close(_)) => return Err(transport_failure(collector.dispatched)),
            Err(WsError::Io(err))
                if matches!(
                    err.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) => {}
            Err(_) => return Err(transport_failure(collector.dispatched)),
        }
    }
}

fn transport_failure(dispatched: bool) -> Failure {
    if dispatched {
        Failure::Uncertain
    } else {
        Failure::Unsent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde_json::{Value, json};
    use std::net::TcpListener;
    use std::thread;
    use tungstenite::accept_hdr;
    use tungstenite::handshake::server::{Request, Response};

    #[test]
    fn preflight_cancel_stops_before_network() {
        let cancel = AtomicBool::new(true);
        let access = Access {
            provider: Provider::OpenAI,
            base: "https://api.openai.com",
            key: "mock-token",
            model: "gpt-realtime",
        };
        let speech = Speech {
            voice: "marin",
            text: "Hello.",
            language: "en",
            emotion: "",
        };
        assert_eq!(
            synthesize(&access, &speech, &cancel).unwrap_err(),
            Failure::Cancelled
        );
    }

    #[test]
    fn loopback_session_streams_pcm_and_closes_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_pcm = vec![0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66];
        let b64_a = STANDARD.encode(&expected_pcm[..4]);
        let b64_b = STANDARD.encode(&expected_pcm[4..]);

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = accept_hdr(stream, |req: &Request, resp: Response| {
                assert_eq!(req.uri().to_string(), "/v1/realtime?model=gpt-realtime");
                assert_eq!(
                    req.headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer mock-token")
                );
                assert!(req.headers().get("openai-beta").is_none());
                Ok(resp)
            })
            .unwrap();

            ws.send(Message::text(r#"{"type":"session.created"}"#))
                .unwrap();
            let upd: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(upd["type"], "session.update");
            assert_eq!(upd["session"]["audio"]["output"]["voice"], "marin");

            ws.send(Message::text(
                r#"{"type":"session.updated","session":{"audio":{"output":{"format":{"type":"audio/pcm","rate":24000}}}}}"#,
            ))
            .unwrap();

            let req: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(req["type"], "response.create");
            assert_eq!(req["response"]["conversation"], "none");
            assert_eq!(
                req["response"]["input"][0]["content"][0]["text"],
                "Test line."
            );

            ws.send(Message::text(
                json!({"type":"response.output_audio.delta","delta":b64_a}).to_string(),
            ))
            .unwrap();
            ws.send(Message::text(
                json!({"type":"response.output_audio.delta","delta":b64_b}).to_string(),
            ))
            .unwrap();
            ws.send(Message::text(r#"{"type":"response.output_audio.done"}"#))
                .unwrap();
            ws.send(Message::text(
                r#"{"type":"response.done","response":{"status":"completed"}}"#,
            ))
            .unwrap();
        });

        let base = format!("http://{addr}");
        let access = Access {
            provider: Provider::OpenAI,
            base: &base,
            key: "mock-token",
            model: "gpt-realtime",
        };
        let speech = Speech {
            voice: "marin",
            text: "Test line.",
            language: "en",
            emotion: "neutral",
        };
        let cancel = AtomicBool::new(false);
        let audio = synthesize(&access, &speech, &cancel).unwrap();
        server.join().unwrap();

        assert_eq!(audio.pcm_hz, Some(24_000));
        assert_eq!(audio.bytes, expected_pcm);
    }

    #[test]
    fn loopback_drop_after_dispatch_returns_uncertain() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let _ = ws.read().unwrap();
            ws.send(Message::text(r#"{"type":"session.updated"}"#))
                .unwrap();
            let _ = ws.read().unwrap();
            ws.send(Message::text(
                json!({"type":"response.output_audio.delta","delta":STANDARD.encode([1u8, 2])})
                    .to_string(),
            ))
            .unwrap();
            drop(ws);
        });

        let base = format!("ws://{addr}");
        let access = Access {
            provider: Provider::OpenAI,
            base: &base,
            key: "mock-token",
            model: "gpt-realtime",
        };
        let speech = Speech {
            voice: "marin",
            text: "Drop mid-stream.",
            language: "en",
            emotion: "",
        };
        let cancel = AtomicBool::new(false);
        let err = synthesize(&access, &speech, &cancel).unwrap_err();
        server.join().unwrap();

        assert_eq!(err, Failure::Uncertain);
    }
}
