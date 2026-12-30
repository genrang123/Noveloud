use crate::{Prompt, prepare_prompt, schema};
use reqwest::{
    blocking::{Client, RequestBuilder, Response},
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};
use url::{Host, Url};

pub type Result<T> = std::result::Result<T, AiError>;
#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("invalid input: {0}")]
    Input(&'static str),
    #[error("the endpoint, book and target language require consent")]
    Consent,
    #[error("provider returned HTTP {0}")]
    Http(u16),
    #[error("request outcome uncertain: {0}")]
    Uncertain(&'static str),
    #[error("invalid completion: {0}")]
    Invalid(&'static str),
    #[error("attempt {0} requires an explicit one-use resend decision")]
    NeedsConfirmation(i64),
    #[error("attempt {0} requires approval for one script repair request")]
    NeedsRepair(i64),
    #[error("checkpoint inputs changed, select a distinct run or reconcile the existing unit")]
    Changed,
    #[error("checkpoint is in use")]
    Busy,
    #[error("checkpoint database: {0}")]
    Storage(#[from] rusqlite::Error),
    #[error("checkpoint file: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Endpoint(Url);
impl Endpoint {
    pub fn parse(base: &str) -> Result<Self> {
        let raw = base.trim();
        let authority = raw
            .split_once("://")
            .and_then(|(_, rest)| rest.split('/').next())
            .unwrap_or("");
        if authority.is_empty()
            || authority.contains('@')
            || raw
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        {
            return Err(AiError::Input("invalid base URL"));
        }
        let raw = raw.trim_end_matches('/');
        let url = Url::parse(&format!("{raw}/chat/completions"))
            .map_err(|_| AiError::Input("invalid base URL"))?;
        if url.host().is_none()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port() == Some(0)
        {
            return Err(AiError::Input("invalid base URL"));
        }
        let loopback = match url.host() {
            Some(Host::Ipv4(v)) => v.is_loopback(),
            Some(Host::Ipv6(v)) => v.is_loopback(),
            Some(Host::Domain("localhost")) => true,
            _ => false,
        };
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err(AiError::Input("HTTPS required outside loopback"));
        }
        Ok(Self(url))
    }
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Construct after the user confirms this book, destination URL and language edition.
#[derive(Clone)]
pub struct Consent {
    pub(crate) endpoint: Endpoint,
    pub(crate) book: String,
    pub(crate) language: String,
}
impl Consent {
    pub fn confirmed(endpoint: Endpoint, book: &str, language: &str) -> Result<Self> {
        if book.trim().is_empty() || language.trim().is_empty() {
            return Err(AiError::Input("empty book or target language"));
        }
        Ok(Self {
            endpoint,
            book: book.into(),
            language: language.into(),
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ResponseMode {
    Prompt,
    JsonSchema,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
}

pub struct ChatConfig {
    pub endpoint: Endpoint,
    pub model: String,
    pub mode: ResponseMode,
    pub streaming: bool,
    pub reasoning_effort: ReasoningEffort,
    pub timeout: Duration,
    /// Called after a definite pre-send failure, before another connect attempt.
    /// The owner decides whether to wait, pause or cancel. None disables retries.
    pub reconnect: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    /// After saving a lost response to a fresh request, let the owner wait
    /// interruptibly and authorize one potentially billable resend. Off by default.
    pub resend_interrupted: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}
impl ChatConfig {
    pub fn new(endpoint: Endpoint, model: impl Into<String>) -> Self {
        let streaming = endpoint.0.host_str() == Some("9router.sondoan.dev");
        Self {
            endpoint,
            model: model.into(),
            mode: ResponseMode::Prompt,
            streaming,
            reasoning_effort: ReasoningEffort::Medium,
            timeout: Duration::from_secs(300),
            reconnect: None,
            resend_interrupted: None,
        }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
}
impl Usage {
    fn parse(v: &Value) -> Self {
        let count = |v: &Value| v.as_u64().filter(|n| *n < (1 << 53));
        Self {
            input: count(&v["prompt_tokens"]).or_else(|| count(&v["input_tokens"])),
            output: count(&v["completion_tokens"]).or_else(|| count(&v["output_tokens"])),
            cached: count(&v["prompt_tokens_details"]["cached_tokens"])
                .or_else(|| count(&v["input_tokens_details"]["cached_tokens"])),
            reasoning: count(&v["completion_tokens_details"]["reasoning_tokens"])
                .or_else(|| count(&v["output_tokens_details"]["reasoning_tokens"])),
            total: count(&v["total_tokens"]),
        }
    }
}

/// Monotonic milliseconds for one request. Missing stages remain unknown.
/// `headers` is elapsed time from dispatch through response headers, including
/// connection establishment and upload. Reqwest does not expose separate connect
/// timing here, so `connect` remains None instead of duplicating `headers`.
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timings {
    pub connect: Option<f64>,
    pub headers: Option<f64>,
    pub first_token: Option<f64>,
    pub receive: Option<f64>,
    pub decode: Option<f64>,
    pub total: Option<f64>,
    pub connection_attempts: Option<u8>,
}

/// Fixed diagnostic categories; provider messages, payloads and credentials are
/// never used as failure metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCode {
    Connect,
    ConnectTimeout,
    ResponseTimeout,
    Disconnected,
    Http,
    GatewayTimeout,
    Schema,
    Validation,
}

/// Additive metadata API, separate from Completion/Attempt to preserve callers
/// constructing those public structs. None means unknown, including legacy rows
/// and a process interruption between recording intent and recording the reply.
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttemptMetadata {
    pub sent: Option<bool>,
    pub http_status: Option<u16>,
    pub failure_code: Option<FailureCode>,
    pub timings: Timings,
    #[serde(skip)]
    pub(crate) assistant_text: Option<String>,
    // Buffered response bytes can rule out a safe repeat even when the
    // transport reports a disconnect. Only relevant to the live request.
    #[serde(skip)]
    pub(crate) resend_blocked: bool,
}

impl AttemptMetadata {
    /// Only use the transport's own signal, before journal error categorization.
    pub(crate) fn response_interrupted(&self) -> bool {
        !self.resend_blocked
            && matches!(
                self.failure_code,
                Some(
                    FailureCode::ResponseTimeout
                        | FailureCode::Disconnected
                        | FailureCode::GatewayTimeout
                )
            )
    }
}

pub(crate) fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

pub(crate) struct ReceivedResponse {
    pub(crate) value: Value,
    pub(crate) text: String,
}

pub struct ChatClient {
    pub(crate) config: ChatConfig,
    http: Client,
    auth: Option<HeaderValue>,
}
impl ChatClient {
    /// Blocking HTTP client. Run complete/translation operations on a background thread.
    /// Pass the key retrieved for this exact normalized endpoint, or None for a local fake.
    pub fn new(config: ChatConfig, key: Option<&str>) -> Result<Self> {
        if config.model.trim().is_empty()
            || config.model.chars().any(char::is_control)
            || config.timeout.is_zero()
        {
            return Err(AiError::Input("invalid model or timeout"));
        }
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(config.timeout.min(Duration::from_secs(20)))
            .timeout(config.timeout);
        if config.endpoint.0.scheme() == "http" && config.endpoint.0.host_str() == Some("localhost")
        {
            builder = builder.resolve(
                "localhost",
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            );
        }
        let auth = key
            .filter(|k| !k.is_empty())
            .map(|k| {
                let mut value = HeaderValue::from_str(&format!("Bearer {k}"))
                    .map_err(|_| AiError::Input("invalid authorization header"))?;
                value.set_sensitive(true);
                Ok::<_, AiError>(value)
            })
            .transpose()?;
        let http = builder
            .build()
            .map_err(|_| AiError::Input("failed to initialize HTTP client"))?;
        Ok(Self { config, http, auth })
    }
    fn prompt_schema(&self) -> bool {
        self.config.mode == ResponseMode::Prompt
            || self.config.endpoint.0.host_str() == Some("9router.sondoan.dev")
    }
    pub(crate) fn body(&self, prompt: &Prompt) -> Result<String> {
        schema::check(&prompt.schema)?;
        let (mut instruction, payload) = prepare_prompt(prompt)?;
        let compact = |v: &Value| {
            reader_script::prompt::compact_json(v)
                .map_err(|_| AiError::Input("invalid JSON number"))
        };
        if self.prompt_schema() {
            instruction.push_str("\n\nReturn exactly one valid JSON object with no markdown or extra text.\nRequired JSON schema:\n");
            instruction.push_str(&compact(&prompt.schema)?);
        }
        let mut body = json!({"model":self.config.model.trim(),"reasoning_effort":self.config.reasoning_effort,"max_tokens":131072,"messages":[{"role":"system","content":instruction},{"role":"user","content":compact(&payload)?}],"stream":self.config.streaming});
        if self.config.streaming {
            body["stream_options"] = json!({"include_usage":true});
        }
        if self.config.mode == ResponseMode::JsonSchema {
            body["response_format"] = json!({"type":"json_schema","json_schema":{"name":"response","strict":!schema::optional(&prompt.schema),"schema":prompt.schema}});
        }
        compact(&body)
    }
    pub(crate) fn request(&self, body: String) -> RequestBuilder {
        let mut req = self
            .http
            .post(self.config.endpoint.0.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(
                ACCEPT,
                if self.config.streaming {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .body(body);
        if let Some(auth) = &self.auth {
            req = req.header(AUTHORIZATION, auth);
        }
        req
    }
    pub(crate) fn send(
        &self,
        req: &RequestBuilder,
        prompt: &Prompt,
        usage: &mut Usage,
        metadata: &mut AttemptMetadata,
        started: Instant,
    ) -> Result<ReceivedResponse> {
        // Keep the same durable intent. Only DNS/TCP/TLS failures before a
        // request was sent qualify. A timeout reading headers is ambiguous.
        let mut attempt = 1;
        let r = loop {
            metadata.timings.connection_attempts = Some(attempt);
            let request = req
                .try_clone()
                .ok_or(AiError::Input("non-replayable request body"))?;
            match request.send() {
                Ok(response) => break Ok(response),
                Err(e)
                    if attempt < 4
                        && e.is_connect()
                        && self.config.reconnect.as_ref().is_some_and(|wait| wait()) =>
                {
                    attempt += 1;
                }
                Err(e) => break Err(e),
            }
        }
        .map_err(|e| {
            // A response proves a send. A connect error proves no request reached
            // the server; other transport errors cannot establish that fact.
            metadata.sent = e.is_connect().then_some(false);
            metadata.failure_code = if e.is_connect() {
                Some(if e.is_timeout() {
                    FailureCode::ConnectTimeout
                } else {
                    FailureCode::Connect
                })
            } else {
                response_loss(&e)
            };
            AiError::Uncertain("transport interrupted")
        })?;
        metadata.sent = Some(true);
        metadata.http_status = Some(r.status().as_u16());
        metadata.timings.headers = Some(elapsed_ms(started));
        if !r.status().is_success() {
            metadata.failure_code = Some(if r.status().as_u16() == 504 {
                FailureCode::GatewayTimeout
            } else {
                FailureCode::Http
            });
            return if r.status().as_u16() == 504 {
                Err(AiError::Uncertain("HTTP 504"))
            } else {
                Err(AiError::Http(r.status().as_u16()))
            };
        }
        let sse = r
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("text/event-stream")
            });
        let receiving = Instant::now();
        let content = if sse {
            stream(r, usage, metadata, started)
        } else {
            ordinary(r, usage, metadata, started)
        };
        metadata.timings.receive = Some(elapsed_ms(receiving));
        let content = content?;
        metadata.assistant_text = Some(content.clone());
        let decoding = Instant::now();
        let result = self.decode(&content, prompt);
        metadata.timings.decode = Some(elapsed_ms(decoding));
        result.map(|value| ReceivedResponse {
            value,
            text: content,
        })
    }
    pub(crate) fn decode(&self, content: &str, prompt: &Prompt) -> Result<Value> {
        let mut text = content.trim();
        if self.prompt_schema()
            && text.starts_with("```")
            && let Some((_, tail)) = text.split_once('\n')
            && let Some(inner) = tail.strip_suffix("```")
        {
            text = inner.trim();
        }
        let mut value = crate::syntax::decode(
            text,
            matches!(
                prompt.kind.as_str(),
                "script" | "script_translation" | "reconcile"
            ),
        )?;
        if !value.is_object() {
            return Err(AiError::Invalid("expected a JSON object"));
        }
        if prompt.kind == "script_translation" {
            crate::translation::normalize(&mut value);
        }
        // The journal checks the schema and domain together before committing.
        Ok(value)
    }
}
const MAX_CONTENT: usize = 16 * 1024 * 1024;
fn check_finish(reason: &Value) -> Result<()> {
    match reason {
        Value::Null => Ok(()),
        v if v == "stop" => Ok(()),
        v if v == "length" => Err(AiError::Invalid("output token limit")),
        _ => Err(AiError::Invalid("abnormal finish reason")),
    }
}
fn incomplete_json(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_err_and(|error| error.is_eof())
}

fn interrupted_answer(content: &str) -> bool {
    // A complete structured answer may already have been billed even if the
    // final stop event or HTTP framing never arrives.
    let content = content.trim();
    let json = content
        .strip_prefix("```json")
        .or_else(|| content.strip_prefix("```"))
        .unwrap_or(content);
    incomplete_json(json.as_bytes())
}

fn interrupted_http_content(bytes: &mut Vec<u8>) -> bool {
    if !incomplete_json(bytes) {
        return false;
    }
    if matches!(bytes.trim_ascii(), b"" | b"{") {
        return true;
    }
    // EOF alone also matches a truncated error, refusal, tool call or finish
    // reason. Probe only the shape of a cut inside the first assistant content
    // string. The marker must land in that field. Never accept this as output.
    bytes.extend_from_slice(br#"\u0000"}}]}"#);
    let Ok(envelope) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let Some([choice]) = envelope["choices"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let message = &choice["message"];
    envelope["error"].is_null()
        && envelope["usage"].is_null()
        && choice["finish_reason"].is_null()
        && choice["error"].is_null()
        && choice.get("index").is_none_or(|i| i.as_u64() == Some(0))
        && message.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "role" | "content"))
        })
        && (message["role"].is_null() || message["role"] == "assistant")
        && message["content"]
            .as_str()
            .and_then(|text| text.strip_suffix('\0'))
            .is_some_and(interrupted_answer)
}

fn ordinary(
    r: Response,
    usage: &mut Usage,
    metadata: &mut AttemptMetadata,
    started: Instant,
) -> Result<String> {
    let mut bytes = Vec::new();
    r.take(MAX_CONTENT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            metadata.resend_blocked = !interrupted_http_content(&mut bytes);
            receive_error(&e, metadata, "incomplete HTTP body")
        })?;
    if bytes.len() > MAX_CONTENT {
        return Err(AiError::Invalid("response size limit"));
    }
    let mut env: Value = serde_json::from_slice(&bytes)
        .map_err(|_| AiError::Uncertain("malformed HTTP envelope"))?;
    *usage = Usage::parse(&env["usage"]);
    let c = &env["choices"][0];
    check_finish(&c["finish_reason"])?;
    if !env["error"].is_null()
        || !c["message"]["refusal"].is_null() && c["message"]["refusal"] != ""
    {
        return Err(AiError::Invalid("provider error or refusal"));
    }
    let Some(Value::String(content)) = env
        .get_mut("choices")
        .and_then(|choices| choices.get_mut(0))
        .and_then(|choice| choice.get_mut("message"))
        .and_then(|message| message.get_mut("content"))
    else {
        return Err(AiError::Invalid("missing message content"));
    };
    if !content.is_empty() {
        // Nonstreaming only exposes content once the envelope has arrived.
        metadata.timings.first_token = Some(elapsed_ms(started));
    }
    Ok(std::mem::take(content))
}
// Only classify known transport interruptions here. The journal also reports
// other uncertain replies as disconnected, including malformed envelopes.
fn response_loss(error: &(dyn std::error::Error + 'static)) -> Option<FailureCode> {
    use std::io::ErrorKind;
    let mut cause = Some(error);
    while let Some(e) = cause {
        if e.downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_timeout())
        {
            return Some(FailureCode::ResponseTimeout);
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            match io.kind() {
                ErrorKind::TimedOut => return Some(FailureCode::ResponseTimeout),
                ErrorKind::UnexpectedEof
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe => return Some(FailureCode::Disconnected),
                _ => {}
            }
            // io::Error::source can skip the boxed reqwest timeout.
            cause = io
                .get_ref()
                .map(|e| e as &(dyn std::error::Error + 'static));
        } else {
            // A closed HTTP/1 connection can lose the response before the
            // headers arrive. Never authorize a paid retry from error text.
            if e.downcast_ref::<hyper::Error>()
                .is_some_and(hyper::Error::is_incomplete_message)
            {
                return Some(FailureCode::Disconnected);
            }
            cause = e.source();
        }
    }
    None
}
fn receive_error(
    error: &std::io::Error,
    metadata: &mut AttemptMetadata,
    message: &'static str,
) -> AiError {
    metadata.failure_code = response_loss(error);
    AiError::Uncertain(message)
}
fn stream(
    r: impl Read,
    usage: &mut Usage,
    metadata: &mut AttemptMetadata,
    started: Instant,
) -> Result<String> {
    let mut reader = BufReader::new(r);
    let mut line = Vec::new();
    let mut total = 0;
    let mut content = String::new();
    let mut finished = false;
    let mut at_boundary = true;
    let mut recoverable = true;
    loop {
        line.clear();
        let n = match (&mut reader)
            .take(MAX_CONTENT as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(n) => n,
            // Like EOF after stop, but only between complete SSE events. read_until
            // can append a partial line before returning a transport error.
            Err(_) if finished && recoverable && at_boundary && line.is_empty() => break,
            Err(e) => {
                // read_until may have buffered a stop, refusal or error that
                // hasn't reached the event parser. Require a manual decision.
                metadata.resend_blocked |= !line.is_empty() || !interrupted_answer(&content);
                return Err(receive_error(&e, metadata, "incomplete stream"));
            }
        };
        if n == 0 {
            if finished {
                break;
            }
            metadata.resend_blocked |= !interrupted_answer(&content);
            metadata.failure_code = Some(FailureCode::Disconnected);
            return Err(AiError::Uncertain("stream ended before completion"));
        }
        // Keep tolerating extensions, but do not pay to repeat an
        // unrecognized response (including a non-SSE error page).
        if !line.starts_with(b"data:") {
            let field = line.trim_ascii();
            metadata.resend_blocked |= !(field.is_empty()
                || field.starts_with(b":")
                || field.starts_with(b"id:")
                || field == b"event: message");
        }
        total += n;
        if n > MAX_CONTENT || total > 128 * 1024 * 1024 {
            return Err(AiError::Invalid("stream size limit"));
        }
        if matches!(line.as_slice(), b"\n" | b"\r\n") {
            at_boundary = true;
            continue;
        }
        let Some(data) = line.strip_prefix(b"data:").map(<[u8]>::trim_ascii) else {
            // Only recover the single-data-line format we understand. Unknown
            // fields (including event: error) make a disconnect ambiguous.
            recoverable &= line.starts_with(b":");
            continue;
        };
        recoverable &= at_boundary && !data.is_empty();
        at_boundary = false;
        if data.is_empty() {
            continue;
        }
        if data == b"[DONE]" {
            break;
        }
        let chunk: Value =
            serde_json::from_slice(data).map_err(|_| AiError::Uncertain("invalid stream event"))?;
        if !chunk.is_object() || !chunk["error"].is_null() {
            return Err(AiError::Uncertain("provider stream error"));
        }
        // After stop, only a usage trailer can precede a recoverable disconnect.
        if finished {
            recoverable &= chunk["usage"].is_object();
        }
        if !chunk["usage"].is_null() {
            metadata.resend_blocked |= !chunk["usage"].is_object();
            *usage = Usage::parse(&chunk["usage"]);
        }
        let choices = &chunk["choices"];
        if choices.is_null() || choices.as_array().is_some_and(Vec::is_empty) {
            metadata.resend_blocked |= !chunk["usage"].is_object();
            continue;
        }
        for c in choices
            .as_array()
            .ok_or(AiError::Uncertain("invalid choices"))?
        {
            recoverable &= !finished;
            if !c.is_object() {
                return Err(AiError::Uncertain("invalid stream choice"));
            }
            if c.get("index").is_some_and(|i| i.as_u64() != Some(0)) {
                metadata.resend_blocked = true;
                continue;
            }
            let d = &c["delta"];
            // A tool invocation can precede its finish_reason by several events.
            metadata.resend_blocked |= (!d.is_object() && c["finish_reason"].is_null())
                || !c["error"].is_null()
                || !d["error"].is_null()
                || !d["tool_calls"].is_null()
                || !d["function_call"].is_null();
            if !d.is_null() && !d.is_object() {
                return Err(AiError::Uncertain("invalid delta"));
            }
            if !d["refusal"].is_null() && d["refusal"] != "" {
                return Err(AiError::Invalid("provider refused completion"));
            }
            check_finish(&c["finish_reason"])?;
            finished |= c["finish_reason"] == "stop";
            metadata.resend_blocked |= finished;
            if let Some(v) = d.get("content").filter(|v| !v.is_null()) {
                let s = v
                    .as_str()
                    .ok_or(AiError::Uncertain("invalid content delta"))?;
                if content.len() + s.len() > MAX_CONTENT {
                    return Err(AiError::Invalid("content size limit"));
                }
                if !s.is_empty() && metadata.timings.first_token.is_none() {
                    metadata.timings.first_token = Some(elapsed_ms(started));
                }
                content.push_str(s);
            }
        }
    }
    Ok(content)
}
