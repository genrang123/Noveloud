use super::*;
use crate::jobs::Control;
use crate::queue::CheckpointKind;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

// Minimal valid 1x1 transparent PNG (67 bytes) for real embedded-image EPUB tests.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Build a valid uncompressed (STORE) ZIP/EPUB archive with zero external crate dependencies.
pub(crate) fn write_store_zip(path: &Path, entries: &[(&str, &[u8])]) -> Result<()> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = u32::try_from(data.len()).context("Entry too large")?;
        let offset = u32::try_from(out.len()).context("Archive too large")?;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = u32::try_from(out.len()).context("Archive too large")?;
    let cd_size = u32::try_from(central.len()).context("Central dir too large")?;
    let count = u16::try_from(entries.len()).context("Too many entries")?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    fs::write(path, out)?;
    Ok(())
}

pub(crate) fn write_sample_epub(
    path: &Path,
    title: &str,
    lang: &str,
    chapters: &[(&str, &str)],
    with_image: bool,
    fixed_layout: bool,
) -> Result<()> {
    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

    let mut manifest = String::from(
        r#"    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#,
    );
    manifest.push('\n');
    if with_image {
        manifest
            .push_str(r#"    <item id="img1" href="images/scene.png" media-type="image/png"/>"#);
        manifest.push('\n');
    }
    let mut spine = String::new();
    let mut nav_items = String::new();
    let mut owned_files: Vec<(String, Vec<u8>)> = Vec::new();
    for (idx, (ch_title, body_html)) in chapters.iter().enumerate() {
        let id = format!("ch{}", idx + 1);
        let href = format!("{id}.xhtml");
        manifest.push_str(&format!(
            r#"    <item id="{id}" href="{href}" media-type="application/xhtml+xml"/>"#
        ));
        manifest.push('\n');
        spine.push_str(&format!(r#"    <itemref idref="{id}"/>"#));
        spine.push('\n');
        nav_items.push_str(&format!(
            r#"      <li><a href="{href}">{ch_title}</a></li>"#
        ));
        nav_items.push('\n');
        let xhtml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="{lang}" lang="{lang}">
<head><title>{ch_title}</title></head>
<body>
{body_html}
</body>
</html>"#
        );
        owned_files.push((format!("OEBPS/{href}"), xhtml.into_bytes()));
    }
    let fixed_meta = if fixed_layout {
        r#"    <meta property="rendition:layout">pre-paginated</meta>"#
    } else {
        ""
    };
    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:12345678-1234-4123-8123-123456789abc</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:creator>Test Author</dc:creator>
    <dc:language>{lang}</dc:language>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
{fixed_meta}
  </metadata>
  <manifest>
{manifest}  </manifest>
  <spine>
{spine}  </spine>
</package>"#
    );
    let nav = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}">
<head><title>TOC</title></head>
<body>
  <nav epub:type="toc">
    <ol>
{nav_items}    </ol>
  </nav>
</body>
</html>"#
    );

    let mut entries: Vec<(&str, &[u8])> = vec![
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/nav.xhtml", nav.as_bytes()),
    ];
    if with_image {
        entries.push(("OEBPS/images/scene.png", TINY_PNG));
    }
    for (name, bytes) in &owned_files {
        entries.push((name.as_str(), bytes.as_slice()));
    }
    write_store_zip(path, &entries)
}

pub(crate) fn test_ctx(workspace: &Path) -> ContextJob {
    ContextJob {
        control: Arc::new(Control::default()),
        tx: None,
        language: "en",
        workspace: workspace.to_owned(),
    }
}

pub(crate) fn test_options(
    endpoint: String,
    source: &'static str,
    target: &'static str,
) -> Options {
    Options {
        endpoint,
        model: "local-test-model".into(),
        target,
        source_language: source,
        credential: false,
        streaming: false,
        analysis_only: false,
        parallel: false,
        send_address: false,
        schema: false,
    }
}

#[derive(Clone)]
pub(crate) enum FakeReply {
    Json(Value, Option<(u64, u64)>),
    RawText(String, Option<(u64, u64)>),
    HttpError(u16, String),
    DropConnection,
    InterruptedStream,
}

pub(crate) struct FakeServer {
    pub endpoint: String,
    pub calls: Arc<AtomicUsize>,
    pub requests: Arc<Mutex<Vec<Value>>>,
    pub raw_headers: Arc<Mutex<Vec<String>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeServer {
    pub fn spawn(replies: Vec<FakeReply>) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}/v1", listener.local_addr()?);
        let calls = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let raw_headers = Arc::new(Mutex::new(Vec::new()));

        let calls_bg = calls.clone();
        let requests_bg = requests.clone();
        let headers_bg = raw_headers.clone();

        let handle = thread::spawn(move || {
            for reply in replies {
                let Ok((mut socket, _)) = listener.accept() else {
                    break;
                };
                let _ = socket.set_nonblocking(false);
                let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                let mut reader = BufReader::new(&socket);
                let mut length = 0usize;
                let mut header_block = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    header_block.push_str(&line);
                    if let Some(raw) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = raw.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; length];
                if length > 0 && reader.read_exact(&mut body).is_err() {
                    break;
                }
                calls_bg.fetch_add(1, Ordering::SeqCst);
                headers_bg.lock().unwrap().push(header_block);
                if let Ok(parsed) = serde_json::from_slice::<Value>(&body) {
                    requests_bg.lock().unwrap().push(parsed);
                }
                match reply {
                    FakeReply::InterruptedStream => {
                        let _ = socket.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: 1024\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"{\"}}]}\n\n",
                        );
                    }
                    FakeReply::DropConnection => {
                        drop(socket);
                    }
                    FakeReply::HttpError(code, msg) => {
                        let wire = json!({"error": {"message": msg}}).to_string();
                        let _ = write!(
                            socket,
                            "HTTP/1.1 {code} Error\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            wire.len(),
                            wire
                        );
                    }
                    FakeReply::Json(content, usage) => {
                        let wire = build_completion_wire(&content.to_string(), usage);
                        let _ = write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            wire.len(),
                            wire
                        );
                    }
                    FakeReply::RawText(content, usage) => {
                        let wire = build_completion_wire(&content, usage);
                        let _ = write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            wire.len(),
                            wire
                        );
                    }
                }
            }
        });

        Ok(Self {
            endpoint,
            calls,
            requests,
            raw_headers,
            handle: Some(handle),
        })
    }

    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn join(mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn build_completion_wire(content: &str, usage: Option<(u64, u64)>) -> String {
    let mut env = json!({
        "choices": [{
            "message": { "content": content },
            "finish_reason": "stop"
        }]
    });
    if let Some((prompt, completion)) = usage {
        env["usage"] = json!({
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion
        });
    }
    env.to_string()
}

fn simple_reply(units: &[(&str, &str)], summary: &str) -> Value {
    let items: Vec<Value> = units
        .iter()
        .map(|(id, text)| {
            json!({
                "source_ids": [id],
                "action": "translate",
                "text": text,
                "reason": null
            })
        })
        .collect();
    json!({
        "items": items,
        "glossary_updates": [],
        "address_updates": [],
        "summary_update": summary
    })
}

fn extract_user_payload(req: &Value) -> Value {
    let raw = req["messages"][1]["content"].as_str().unwrap_or("{}");
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

#[test]
fn routing_secret_free_snapshot_direct_only_and_multi_book_isolation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub_a = tmp.path().join("book_a.epub");
    let epub_b = tmp.path().join("book_b.epub");
    write_sample_epub(
        &epub_a,
        "Book Alpha",
        "zh",
        &[(
            "第一章",
            r#"<h1>第一章</h1><p>海风吹过灯塔。</p><img src="images/scene.png" alt="tower"/>"#,
        )],
        true,
        false,
    )?;
    write_sample_epub(
        &epub_b,
        "Book Beta",
        "zh",
        &[("第一章", r#"<h1>第一章</h1><p>月光照在海面上。</p>"#)],
        false,
        false,
    )?;

    let doc_a = Document::open(&epub_a)?;
    let doc_b = Document::open(&epub_b)?;
    let u_b: Vec<String> = doc_b.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    // Book A drops connection (AiUncertain); Book B succeeds independently.
    let server = FakeServer::spawn(vec![
        FakeReply::DropConnection,
        FakeReply::Json(
            simple_reply(
                &[
                    (&u_b[0], "Chương 1"),
                    (&u_b[1], "Ánh trăng chiếu lên mặt biển."),
                ],
                "Mở đầu",
            ),
            Some((80, 40)),
        ),
    ])?;

    let ctx = test_ctx(&workspace);
    let queue = Queue::open(&workspace)?;

    // Also verify a ProviderSnapshot with use_saved_key=true passes queue secret validation.
    let mut secret_flag_opts = test_options(server.endpoint.clone(), "zh", "vi");
    secret_flag_opts.credential = true;
    let snap = ProviderSnapshot::from_options(&secret_flag_opts, Some("API dịch".into()))?;
    let snap_json = serde_json::to_string(&snap)?;
    assert!(!snap_json.contains("credential"));
    assert!(!snap_json.contains("api_key"));
    assert!(!snap_json.contains("Bearer"));

    let prep_a = Arc::new(Prepared::open(&epub_a, &workspace)?);
    let prep_b = Arc::new(Prepared::open(&epub_b, &workspace)?);
    let spec_a = TranslationSpec {
        input: prep_a,
        options: test_options(server.endpoint.clone(), "zh", "vi"),
        connection_name: Some("Translate API".into()),
        style: preset(2, "Giữ giọng văn trang trọng."),
        glossary: vec![GlossaryEntry::locked(
            "灯塔",
            "Ngọn hải đăng",
            TermKind::Term,
        )],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let spec_b = TranslationSpec {
        input: prep_b,
        options: test_options(server.endpoint.clone(), "zh", "vi"),
        connection_name: Some("Translate API".into()),
        style: preset(0, ""),
        glossary: vec![],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: true,
        multi_voice: true,
        retry: None,
    };

    let (plan_a, total_a) = TranslationPlan::prepare(&spec_a, &ctx)?;
    let (plan_b, total_b) = TranslationPlan::prepare(&spec_b, &ctx)?;
    let job_a = plan_a.enqueue(&queue, total_a)?;
    let job_b = plan_b.enqueue(&queue, total_b)?;
    assert_eq!(job_a.kind, JOB_KIND);
    assert_eq!(job_a.lane, JobLane::Ai);
    assert_eq!(job_a.edition_id, "vi");
    assert_eq!(job_a.total_units, 1);
    assert!(!job_a.payload_json.contains("Bearer "));
    // Duplicate enqueue for identical config deduplicates idempotently.
    assert_eq!(plan_a.enqueue(&queue, total_a)?.id, job_a.id);

    // Claim and run Book A -> drops connection -> NeedsAttention(AiUncertain).
    let claimed_a = queue.claim_next()?.expect("claim Book A");
    assert_eq!(claimed_a.id, job_a.id);
    let err_a = plan_a
        .run_queued(&ctx, &queue, claimed_a.id, claimed_a.generation)
        .unwrap_err();
    assert!(err_a.downcast_ref::<RetryNeeded>().is_some(), "{err_a:#}");
    let after_a = queue.get(job_a.id)?.unwrap();
    assert_eq!(after_a.state, JobState::NeedsAttention);
    assert_eq!(after_a.attention_kind, Some(AttentionKind::AiUncertain));

    // Book A failure must NOT block independent Book B!
    let claimed_b = queue.claim_next()?.expect("claim Book B");
    assert_eq!(claimed_b.id, job_b.id);
    let edition_b = plan_b.run_queued(&ctx, &queue, claimed_b.id, claimed_b.generation)?;
    assert!(edition_b.output.as_ref().is_some_and(|p| p.is_file()));
    let res_json = serde_json::to_string(edition_b.output.as_ref().unwrap())?;
    assert!(queue.done(claimed_b.id, claimed_b.generation, Some(&res_json))?);
    assert_eq!(queue.get(job_b.id)?.unwrap().state, JobState::Completed);

    // Verify wire routing: direct translation units only, no prescan/script analysis, no PNG bytes, no Authorization header.
    let reqs = server.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    let payload_a = extract_user_payload(&reqs[0]);
    assert!(payload_a.get("units").is_some());
    assert!(payload_a.get("segments").is_none());
    assert!(payload_a.get("characters").is_none());
    assert_eq!(
        payload_a["units"].as_array().unwrap().len(),
        doc_a.chapters()[0].units.len()
    );
    assert!(!reqs[0].to_string().contains("PNG"));
    for hdr in server.raw_headers.lock().unwrap().iter() {
        assert!(!hdr.to_ascii_lowercase().contains("authorization:"));
    }

    server.join();
    Ok(())
}

#[test]
fn epub_chapter128_merge_omit_locked_glossary_and_image_preservation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("chapter128.epub");
    write_sample_epub(
        &epub,
        "Đấu Phá Test",
        "zh",
        &[
            (
                "第128章 突破",
                concat!(
                    r#"<h1>第128章 突破</h1>"#,
                    r#"<p>第128章 突破</p>"#,
                    r#"<p>[图片加载失败]</p>"#,
                    r#"<img src="images/scene.png" alt="scene"/>"#,
                    r#"<p>萧炎缓缓睁开了双眼。</p>"#,
                    r#"<p>他笑道：“图片加载失败了？”</p>"#,
                ),
            ),
            (
                "第129章 出关",
                r#"<h1>第129章 出关</h1><p>萧炎走出洞府。</p>"#,
            ),
        ],
        true,
        false,
    )?;

    let doc = Document::open(&epub)?;
    let ch0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();
    let ch1: Vec<String> = doc.chapters()[1]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();
    assert_eq!(ch0.len(), 5);
    assert_eq!(ch1.len(), 2);

    let reply_ch0 = json!({
        "items": [
            {
                "source_ids": [ch0[0], ch0[1]],
                "action": "merge",
                "text": "Chương 128. Đột phá",
                "reason": "Gộp hai dòng tiêu đề chương trùng lặp"
            },
            {
                "source_ids": [ch0[2]],
                "action": "omit",
                "text": "",
                "reason": "Thông báo lỗi tải ảnh, không thuộc nội dung truyện"
            },
            {
                "source_ids": [ch0[3]],
                "action": "translate",
                "text": "Tiêu Viêm chậm rãi mở hai mắt.",
                "reason": null
            },
            {
                "source_ids": [ch0[4]],
                "action": "translate",
                "text": "Hắn cười nói: \"Ảnh không tải được à?\"",
                "reason": null
            }
        ],
        "glossary_updates": [
            {"source": "突破", "target": "đột phá", "kind": "term", "note": null}
        ],
        "address_updates": [],
        "summary_update": "Tiêu Viêm đột phá trong chương 128."
    });
    let reply_ch1 = json!({
        "items": [
            {
                "source_ids": [ch1[0]],
                "action": "translate",
                "text": "Chương 129. Xuất quan",
                "reason": null
            },
            {
                "source_ids": [ch1[1]],
                "action": "translate",
                "text": "Tiêu Viêm bước ra khỏi động phủ.",
                "reason": null
            }
        ],
        "glossary_updates": [],
        "address_updates": [],
        "summary_update": "Tiêu Viêm xuất quan."
    });

    let server = FakeServer::spawn(vec![
        FakeReply::Json(reply_ch0, Some((120, 60))),
        FakeReply::Json(reply_ch1, Some((90, 45))),
    ])?;

    let ctx = test_ctx(&workspace);
    let queue = Queue::open(&workspace)?;
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "zh", "vi"),
        connection_name: None,
        style: preset(2, ""),
        glossary: vec![GlossaryEntry::locked(
            "萧炎",
            "Tiêu Viêm",
            TermKind::ProperNoun,
        )],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };

    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let _job = plan.enqueue(&queue, total)?;
    let claimed = queue.claim_next()?.unwrap();
    let edition = plan.run_queued(&ctx, &queue, claimed.id, claimed.generation)?;
    assert_eq!(edition.tokens, Some(315));
    assert!(!edition.rebuild);
    assert!(
        edition
            .locked_glossary()
            .iter()
            .any(|g| g.source == "萧炎" && g.target == "Tiêu Viêm")
    );

    // Verify rolling context from chapter 1 reached chapter 2.
    let reqs = server.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    let p0 = extract_user_payload(&reqs[0]);
    let p1 = extract_user_payload(&reqs[1]);
    assert!(p0.to_string().contains("[图片加载失败]"));
    assert!(
        p1["read_only_context"]["previous_summary"]
            .as_str()
            .is_some_and(|s| s.contains("Tiêu Viêm"))
    );

    // Verify exported EPUB re-opens cleanly, retains the real image and translated text, and omits junk notice.
    let exported = edition.output.as_ref().expect("exported EPUB");
    assert!(exported.is_file());
    let reopened = Document::open(exported)?;
    assert_eq!(reopened.metadata().language.as_deref(), Some("vi"));
    assert_eq!(reopened.chapters()[0].images.len(), 1);
    assert!(reopened.chapters()[0].images[0].valid_in_archive);
    let ch0_text = reopened.chapters()[0].text();
    assert!(ch0_text.contains("Chương 128. Đột phá"));
    assert!(ch0_text.contains("Tiêu Viêm chậm rãi mở hai mắt."));
    assert!(ch0_text.contains("Ảnh không tải được"));
    assert!(!ch0_text.contains("[图片加载失败]"));

    server.join();
    Ok(())
}

#[test]
fn epub_needs_rebuild_autosaves_and_requires_explicit_rebuild_approval() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("fixed.epub");
    write_sample_epub(
        &epub,
        "Fixed Layout Book",
        "en",
        &[("Chapter 1", r#"<h1>Chapter 1</h1><p>Hello world.</p>"#)],
        true,
        true, // triggers PreservationIssueKind::FixedLayout => needs_rebuild() == true
    )?;
    let doc = Document::open(&epub)?;
    assert!(doc.needs_rebuild());
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    let server = FakeServer::spawn(vec![FakeReply::Json(
        simple_reply(
            &[(&u0[0], "Chương 1"), (&u0[1], "Xin chào thế giới.")],
            "Ch 1",
        ),
        Some((40, 20)),
    )])?;

    let ctx = test_ctx(&workspace);
    let queue = Queue::open(&workspace)?;
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let _job = plan.enqueue(&queue, total)?;
    let claimed = queue.claim_next()?.unwrap();
    let mut edition = plan.run_queued(&ctx, &queue, claimed.id, claimed.generation)?;
    assert!(edition.rebuild);
    assert!(edition.output.is_none());
    assert!(!edition.can_narrate_without_rebuild_review());

    // Complete edition was auto-saved in editions.sqlite3 even though export deferred for review.
    let loaded = Edition::load(&workspace, &plan.source_hash, "vi")?.expect("saved edition");
    assert!(loaded.rebuild);
    assert!(loaded.output.is_none());

    // Silent preserve export must be rejected.
    assert!(edition.export(&out_dir, false).is_err());

    // Explicit rebuild succeeds and marks rebuild_approved so later manual edits still allow narration.
    let rebuilt_path = edition.export(&out_dir, true)?;
    assert!(rebuilt_path.is_file());
    assert!(edition.rebuild_approved);
    assert!(edition.can_narrate_without_rebuild_review());

    edition.set_text(0, 1, "Xin chào thế giới mới.".into())?;
    assert!(edition.output.is_none());
    assert!(edition.can_narrate_without_rebuild_review());

    server.join();
    Ok(())
}

#[test]
fn autosave_before_export_survives_export_failure_and_resumes_without_resending_ai() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("export_fail.epub");
    write_sample_epub(
        &epub,
        "Export Recovery",
        "en",
        &[
            ("Ch 1", r#"<h1>Ch 1</h1><p>First sentence.</p>"#),
            ("Ch 2", r#"<h1>Ch 2</h1><p>Second sentence.</p>"#),
        ],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();
    let u1: Vec<String> = doc.chapters()[1]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    // Only 2 replies provided: if resume ever attempted a 3rd HTTP request, it would fail!
    let server = FakeServer::spawn(vec![
        FakeReply::Json(
            simple_reply(&[(&u0[0], "Ch 1"), (&u0[1], "Câu đầu tiên.")], "S1"),
            Some((30, 15)),
        ),
        FakeReply::Json(
            simple_reply(&[(&u1[0], "Ch 2"), (&u1[1], "Câu thứ hai.")], "S2"),
            Some((35, 18)),
        ),
    ])?;

    // Place a regular file at `<out_dir>/Export Recovery` so `output_folder` fails at export time
    // AFTER both chapters finish and `edition.save(root)` has already succeeded.
    let blocker = out_dir.join("Export Recovery");
    fs::write(&blocker, b"blocking-file")?;

    let ctx = test_ctx(&workspace);
    let queue = Queue::open(&workspace)?;
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let job = plan.enqueue(&queue, total)?;
    let claimed = queue.claim_next()?.unwrap();

    let err = plan
        .run_queued(&ctx, &queue, claimed.id, claimed.generation)
        .unwrap_err();
    handle_job_error(&queue, claimed.id, claimed.generation, &ctx, &err);
    assert_eq!(server.call_count(), 2);

    // Edition MUST already be durably saved in editions.sqlite3 before export failed!
    let saved_before_fix = Edition::load(&workspace, &plan.source_hash, "vi")?
        .expect("edition auto-saved before export failure");
    assert_eq!(saved_before_fix.chapters.len(), 2);
    assert!(saved_before_fix.output.is_none());
    assert_eq!(queue.get(job.id)?.unwrap().state, JobState::NeedsAttention);

    // Clear the blocker, resume the job, and verify 0 extra AI requests occur!
    fs::remove_file(&blocker)?;
    assert!(queue.resume(job.id)?);
    let claimed2 = queue.claim_next()?.unwrap();
    let edition = plan.run_queued(&ctx, &queue, claimed2.id, claimed2.generation)?;
    assert_eq!(server.call_count(), 2);
    assert!(edition.output.as_ref().is_some_and(|p| p.is_file()));
    let res_json = serde_json::to_string(edition.output.as_ref().unwrap())?;
    assert!(queue.done(claimed2.id, claimed2.generation, Some(&res_json))?);

    server.join();
    Ok(())
}

#[test]
fn non_overwriting_outputs_and_manual_edits_and_locks_preserved() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("edits.epub");
    write_sample_epub(
        &epub,
        "CON",
        "en",
        &[(
            "Ch 1",
            r#"<h1>Ch 1</h1><p>Keep the lantern lit.</p><p>[broken img]</p>"#,
        )],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    let reply_initial = json!({
        "items": [
            {"source_ids": [u0[0]], "action": "translate", "text": "Chương 1", "reason": null},
            {"source_ids": [u0[1]], "action": "translate", "text": "Giữ đèn lồng sáng.", "reason": null},
            {"source_ids": [u0[2]], "action": "omit", "text": "", "reason": "Thông báo ảnh lỗi"}
        ],
        "glossary_updates": [],
        "address_updates": [],
        "summary_update": "Mở đầu"
    });
    let reply_rerun = json!({
        "items": [
            {"source_ids": [u0[0]], "action": "translate", "text": "Chương Một", "reason": null},
            {"source_ids": [u0[1]], "action": "translate", "text": "Hãy giữ cho đèn lồng luôn sáng.", "reason": null},
            {"source_ids": [u0[2]], "action": "omit", "text": "", "reason": "Thông báo ảnh lỗi"}
        ],
        "glossary_updates": [],
        "address_updates": [],
        "summary_update": "Mở đầu 2"
    });

    let server = FakeServer::spawn(vec![
        FakeReply::Json(reply_initial, Some((50, 30))),
        FakeReply::Json(reply_rerun, Some((50, 30))),
    ])?;

    let ctx = test_ctx(&workspace);
    let queue = Queue::open(&workspace)?;
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec1 = TranslationSpec {
        input: prep.clone(),
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![GlossaryEntry::locked("lantern", "đèn lồng", TermKind::Term)],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan1, total) = TranslationPlan::prepare(&spec1, &ctx)?;
    let _job1 = plan1.enqueue(&queue, total)?;
    let claimed1 = queue.claim_next()?.unwrap();
    let mut ed1 = plan1.run_queued(&ctx, &queue, claimed1.id, claimed1.generation)?;
    assert!(queue.done(claimed1.id, claimed1.generation, None)?);

    // Output 1 exists with Windows-safe sanitized folder name (_CON).
    let first_epub = ed1.output.clone().expect("first export");
    let first_bytes = fs::read(&first_epub)?;

    // Manual edit marks edited=true, clears output, rejects control chars, and revives omitted lines safely.
    assert!(ed1.set_text(0, 1, "bad\x07control".into()).is_err());
    assert!(ed1.set_text(0, 1, "   ".into()).is_err());
    ed1.set_text(0, 1, "Bản sửa tay của người dùng.".into())?;
    assert!(ed1.chapters[0].lines[1].edited);
    assert!(ed1.output.is_none());
    ed1.set_text(0, 2, "Khôi phục đoạn bỏ.".into())?;
    assert_eq!(ed1.chapters[0].lines[2].item.action, UnitAction::Translate);
    assert!(ed1.chapters[0].lines[2].edited);
    ed1.save(&workspace)?;

    // Second public export creates a versioned file without overwriting the first export.
    let second_epub = ed1.export(&out_dir, false)?;
    assert_ne!(first_epub, second_epub);
    assert_eq!(fs::read(&first_epub)?, first_bytes);
    assert!(
        Document::open(&second_epub)?.chapters()[0]
            .text()
            .contains("Bản sửa tay của người dùng.")
    );

    // Private staging export does not clobber public `ed1.output`.
    let saved_public = ed1.output.clone();
    let staging_dir = workspace.join("editions").join(&ed1.hash);
    let private_epub = ed1.export_to(&staging_dir, false)?;
    assert_eq!(ed1.output, saved_public);
    assert!(
        Document::open(&private_epub)?.chapters()[0]
            .text()
            .contains("Bản sửa tay của người dùng.")
    );

    // A fresh translation run with different style (new run_id) must STILL preserve saved manual edits and locked glossary!
    let spec2 = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(1, "Modern rerun"),
        glossary: vec![GlossaryEntry::locked("lantern", "đèn lồng", TermKind::Term)],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan2, total2) = TranslationPlan::prepare(&spec2, &ctx)?;
    assert_ne!(plan1.run_id, plan2.run_id);
    let _job2 = plan2.enqueue(&queue, total2)?;
    let claimed2 = queue.claim_next()?.unwrap();
    let ed2 = plan2.run_queued(&ctx, &queue, claimed2.id, claimed2.generation)?;
    assert_eq!(ed2.chapters[0].lines[0].item.text, "Chương Một");
    assert_eq!(
        ed2.chapters[0].lines[1].item.text,
        "Bản sửa tay của người dùng."
    );
    assert!(ed2.chapters[0].lines[1].edited);
    assert!(
        ed2.locked_glossary()
            .iter()
            .any(|g| g.source == "lantern" && g.locked)
    );

    server.join();
    Ok(())
}

#[test]
fn retry_recovery_uses_highest_pending_translation_id_and_observes_completion() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path();
    let queue = Queue::open(workspace)?;
    // Legacy payload without optional fields, including selected_chapters.
    let payload = json!({
        "version": PLAN_VERSION, "run_id": "run", "source_hash": "book", "project": "sample",
        "title": "Book", "source_language": "en", "target_language": "vi", "style": preset(0, ""),
        "provider": {
            "endpoint": "http://127.0.0.1/v1", "model": "local", "streaming": false,
            "schema": false, "use_saved_key": false
        }
    });
    let mut task = NewJob::new(JOB_KIND, JobLane::Ai, "Book", payload.to_string());
    task.edition_id = "vi".into();
    let id = queue.enqueue(task)?.id;
    assert!(queue.pause(id)?);
    let job = queue.get(id)?.unwrap();
    let db = Connection::open(queue.db_path())?;
    db.execute(
        "INSERT INTO queue_checkpoints(
            job_id, job_generation, kind, phase, unit_id, input_hash, state,
            detail_json, created_at_ms, updated_at_ms
         ) VALUES
            (?1, 1, 'ai', 'translate', 'a', 'hash', 'uncertain', ?2, 1, 9),
            (?1, 1, 'ai', 'translate', 'b', 'hash', 'needs_attention', ?3, 1, 2),
            (?1, 1, 'ai', 'translate', 'c', 'hash', 'in_flight', ?4, 1, 1),
            (?1, 1, 'ai', 'translate', 'd', 'hash', 'done', ?2, 1, 1),
            (?1, 1, 'ai', 'other', 'e', 'hash', 'done', ?2, 1, 1)",
        params![
            id,
            r#"{"chapter_index":0,"part":1,"attempt":91}"#,
            r#"{"chapter_index":1,"part":2,"attempt":82}"#,
            r#"{"chapter_index":2,"part":3,"attempt":73}"#,
        ],
    )?;
    let recover = || -> Result<Option<RecoveredRetry>> {
        let retry = recover_retry_for_job(workspace, &queue, &queue.get(id)?.unwrap())?;
        assert_eq!(retry, pending_retry_for_book(workspace, "book", "vi")?);
        Ok(retry)
    };
    let retry = |chapter, part, attempt| RetryNeeded(chapter, RetryPart { part, attempt });
    let latest = recover()?.unwrap();
    assert_eq!(latest.job_generation, job.generation);
    assert_eq!(latest.retry, retry(2, 3, 73));
    assert!(latest.uncertain);
    db.execute(
        "UPDATE queue_checkpoints SET state = 'done' WHERE unit_id = 'c'",
        [],
    )?;
    let previous = recover()?.unwrap();
    assert_eq!(previous.retry, retry(1, 2, 82));
    assert!(!previous.uncertain);
    // Without a journal, malformed detail must not revive an older retry.
    db.execute(
        "UPDATE queue_checkpoints SET detail_json = '{' WHERE unit_id = 'b'",
        [],
    )?;
    assert!(recover()?.is_none());
    db.execute(
        "UPDATE queue_checkpoints SET state = 'superseded' WHERE unit_id = 'b'",
        [],
    )?;
    assert_eq!(recover()?.unwrap().retry.1.attempt, 91);
    assert!(queue.cancel(id)?);
    assert!(recover()?.is_none());
    assert!(approve_retry_job(&queue, id, latest.retry, Some("run")).is_err());
    Ok(())
}

#[test]
fn queue_retry_approval_requires_the_live_linked_translation_request() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let queue = Queue::open(tmp.path())?;
    let job = queue.enqueue(NewJob::new(JOB_KIND, JobLane::Ai, "Book", "{}"))?;
    let other = queue.enqueue(NewJob::new(JOB_KIND, JobLane::Ai, "Other", "{}"))?;
    let db = Connection::open(queue.db_path())?;
    db.execute(
        "INSERT INTO queue_checkpoints(
            job_id, job_generation, kind, phase, unit_id, input_hash, state,
            detail_json, created_at_ms, updated_at_ms
         ) VALUES (?1, 1, 'ai', 'translate', 'a', 'hash', 'retry_approved', ?2, 1, 1)",
        params![job.id, r#"{"chapter_index":0,"part":2,"attempt":7}"#],
    )?;
    let prev = queue.latest_checkpoint(job.id)?.unwrap();
    db.execute(
        "INSERT INTO queue_checkpoints(
            job_id, job_generation, kind, phase, unit_id, input_hash, state,
            approved_from, created_at_ms, updated_at_ms
         ) VALUES (?1, 2, 'ai', 'translate', 'a', 'hash', 'in_flight', ?2, 2, 2)",
        params![job.id, prev.id],
    )?;
    let id = db.last_insert_rowid();
    let retry = |part, attempt| RetryNeeded(0, RetryPart { part, attempt });
    let pending = retry(2, 7);
    let approved = |job_id, checkpoint_id, retry| {
        queue_approved_retry(&queue, job_id, checkpoint_id, Some(&prev), retry)
    };
    assert!(approved(job.id, id, pending)?);
    assert!(!approved(other.id, id, pending)?);
    assert!(!approved(job.id, id + 1, pending)?);
    assert!(!approved(job.id, id, retry(3, 7))?);
    assert!(!approved(job.id, id, retry(2, 8))?);
    db.execute(
        "UPDATE queue_checkpoints SET phase = 'other' WHERE id = ?1",
        [id],
    )?;
    assert!(!approved(job.id, id, pending)?);
    db.execute(
        "UPDATE queue_checkpoints SET phase = 'translate', approved_from = NULL WHERE id = ?1",
        [id],
    )?;
    assert!(!approved(job.id, id, pending)?);
    db.execute(
        "UPDATE queue_checkpoints SET state = 'done', approved_from = ?1 WHERE id = ?2",
        params![prev.id, id],
    )?;
    assert!(!approved(job.id, id, pending)?);
    Ok(())
}

#[test]
fn per_chapter_checkpoint_resumes_after_restart_without_replaying_completed_chapter() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("two_chapters.epub");
    write_sample_epub(
        &epub,
        "Checkpoint Book",
        "en",
        &[
            ("Ch 1", r#"<h1>Ch 1</h1><p>Morning sea.</p>"#),
            ("Ch 2", r#"<h1>Ch 2</h1><p>Evening fog.</p>"#),
        ],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();
    let u1: Vec<String> = doc.chapters()[1]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    // Only 2 HTTP replies total: chapter 1 must NEVER be re-sent after restart!
    let server = FakeServer::spawn(vec![
        FakeReply::Json(
            simple_reply(&[(&u0[0], "Ch 1"), (&u0[1], "Biển buổi sáng.")], "S1"),
            Some((20, 10)),
        ),
        FakeReply::Json(
            simple_reply(&[(&u1[0], "Ch 2"), (&u1[1], "Sương buổi chiều.")], "S2"),
            Some((25, 12)),
        ),
    ])?;

    let queue = Queue::open(&workspace)?;
    let ctx1 = test_ctx(&workspace);
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx1)?;
    let job = plan.enqueue(&queue, total)?;
    let claimed1 = queue.claim_next()?.unwrap();

    // Pause cleanly between chapter 1 and chapter 2 by cancelling as soon as chapter 1 finishes.
    let cancel_after_ch1 = ctx1.control.clone();
    let q_watch = queue.clone();
    let job_id = claimed1.id;
    let watcher = thread::spawn(move || {
        for _ in 0..400 {
            if let Ok(ckpts) = q_watch.checkpoints(job_id)
                && ckpts
                    .iter()
                    .any(|c| c.chapter_id == 1 && c.state == CheckpointState::Done)
            {
                cancel_after_ch1.cancel.store(true, Ordering::Release);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    });

    let first_run = plan.run_queued(&ctx1, &queue, claimed1.id, claimed1.generation);
    let _ = watcher.join();
    // Depending on timing, either chapter 2 paused cleanly (Err) or already finished.
    if first_run.is_err() {
        assert_eq!(server.call_count(), 1);
        // Simulate process restart while job is still Running (without cancelling it in queue).
        drop(queue);
        let restarted = Queue::open(&workspace)?;
        // Nothing auto-runs on restart!
        assert!(restarted.claim_next()?.is_none());
        let after_restart = restarted.get(job.id)?.unwrap();
        assert_eq!(after_restart.state, JobState::Paused);
        assert!(after_restart.needs_user_resume);

        let resumed_ids = restarted.resume_interrupted()?;
        assert_eq!(resumed_ids, vec![job.id]);
        let claimed2 = restarted.claim_next()?.unwrap();
        let ctx2 = test_ctx(&workspace);
        let edition = plan.run_queued(&ctx2, &restarted, claimed2.id, claimed2.generation)?;
        assert_eq!(edition.chapters.len(), 2);
        assert_eq!(edition.tokens, Some(67));
        assert!(edition.output.as_ref().is_some_and(|p| p.is_file()));
        assert_eq!(server.call_count(), 2);
    } else {
        assert_eq!(server.call_count(), 2);
    }

    server.join();
    Ok(())
}

#[test]
fn active_translation_lookup_preserves_legacy_plans_order_and_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let queue = Queue::open(dir.path())?;
    // Older plans lack selected_chapters and other optional fields, and may have no dedupe key.
    let legacy = |hash: &str, run: &str| {
        let payload = json!({
            "version": 1, "project": dir.path(), "source_hash": hash, "run_id": run,
            "title": "Book", "source_language": "en", "target_language": "vi",
            "style": {}, "provider": {
                "endpoint": "http://localhost", "model": "test", "streaming": false,
                "schema": false, "use_saved_key": false
            }
        });
        let mut job = NewJob::new(JOB_KIND, JobLane::Ai, "Book", payload.to_string());
        job.edition_id = "vi".into();
        job
    };
    let mut incomplete = legacy("book", "a");
    incomplete.payload_json = json!({"source_hash": "book", "run_id": "a"}).to_string();
    let jobs = queue.enqueue_batch(&[
        legacy("book", "a"),
        legacy("book", "a"),
        legacy("book", "b"),
        legacy("other", "a"),
        incomplete,
        legacy("book", "a"),
    ])?;
    Connection::open(queue.db_path())?.execute(
        "UPDATE queue_jobs SET payload_json = '{' WHERE id = ?1",
        [jobs[5].id],
    )?;
    let find = |run| find_active_job_for_book(&queue, "book", "vi", run);
    assert_eq!(find(None)?, Some(jobs[2].clone()));
    assert_eq!(find(Some("a"))?, Some(jobs[1].clone()));
    assert_eq!(find(Some("missing"))?, None);
    assert!(queue.move_down(jobs[0].id)?);
    assert_eq!(find(Some("a"))?, queue.get(jobs[0].id)?);
    assert!(queue.cancel(jobs[0].id)?);
    assert_eq!(find(Some("a"))?, queue.get(jobs[1].id)?);
    assert!(queue.cancel(jobs[1].id)?);
    assert_eq!(find(Some("a"))?, None);
    Ok(())
}

#[test]
fn uncertain_request_never_auto_resends_and_recovers_via_retry_needed() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("uncertain.epub");
    write_sample_epub(
        &epub,
        "Uncertain Book",
        "en",
        &[
            ("Ch 1", r#"<h1>Ch 1</h1><p>Calm water.</p>"#),
            ("Ch 2", r#"<h1>Ch 2</h1><p>Storm ahead.</p>"#),
        ],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();
    let u1: Vec<String> = doc.chapters()[1]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    let server = FakeServer::spawn(vec![
        FakeReply::Json(
            simple_reply(&[(&u0[0], "Ch 1"), (&u0[1], "Mặt nước êm.")], "S1"),
            Some((20, 10)),
        ),
        FakeReply::DropConnection,
        FakeReply::Json(
            simple_reply(&[(&u1[0], "Ch 2"), (&u1[1], "Bão phía trước.")], "S2"),
            Some((25, 15)),
        ),
    ])?;

    let queue = Queue::open(&workspace)?;
    let ctx = test_ctx(&workspace);
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![GlossaryEntry::locked("Storm", "Bão", TermKind::Term)],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let job = plan.enqueue(&queue, total)?;
    let claimed = queue.claim_next()?.unwrap();

    // Run 1: Chapter 1 OK, Chapter 2 drops -> RetryNeeded + NeedsAttention(AiUncertain).
    let err = plan
        .run_queued(&ctx, &queue, claimed.id, claimed.generation)
        .unwrap_err();
    let retry = *err
        .downcast_ref::<RetryNeeded>()
        .expect("must return RetryNeeded on uncertain failure");
    assert_eq!(retry.0, 1);
    assert_eq!(retry.1.part, 1);
    assert_eq!(server.call_count(), 2);

    // Recover exact RetryNeeded from SQLite across simulated restart.
    drop(queue);
    let restarted = Queue::open(&workspace)?;
    assert!(restarted.claim_next()?.is_none());
    assert!(restarted.resume(job.id).is_err());
    assert!(restarted.resume_interrupted()?.is_empty());

    let recovered = pending_retry_for_book(&workspace, &plan.source_hash, "vi")?
        .expect("must recover RetryNeeded after restart");
    assert_eq!(recovered.job_id, job.id);
    assert_eq!(recovered.retry, retry);
    assert!(recovered.uncertain);
    assert_eq!(recovered.glossary.len(), 1);

    let mut ctx = ctx;
    ctx.control = Arc::new(Control::for_job(true));
    // Even if a fresh unapproved job tries to run the same plan without RetryNeeded approval,
    // it MUST make ZERO HTTP calls and return the exact same RetryNeeded!
    let calls_before = server.call_count();
    let mut rogue = plan.clone();
    rogue.retry = None;
    let mut rogue_job = rogue.to_job(total)?;
    rogue_job.dedupe_key = Some("rogue-unapproved-check".into());
    let rogue_rec = restarted.enqueue(rogue_job)?;
    let rogue_claimed = restarted.claim_next()?.unwrap();
    assert_eq!(rogue_claimed.id, rogue_rec.id);
    let rogue_err = rogue
        .run_queued(&ctx, &restarted, rogue_claimed.id, rogue_claimed.generation)
        .unwrap_err();
    assert_eq!(rogue_err.downcast_ref::<RetryNeeded>(), Some(&retry));
    assert_eq!(server.call_count(), calls_before);
    restarted.cancel(rogue_rec.id)?;

    // Explicit approval via approve_retry_job (direct-retry path) must reject mismatched run_id.
    assert!(approve_retry_job(&restarted, job.id, retry, Some("direct-different")).is_err());

    // Explicit approval with matching run_id re-queues and completes with 1 single retry request!
    let approved = approve_retry_job(&restarted, job.id, retry, Some(&plan.run_id))?;
    assert_eq!(approved.state, JobState::Queued);
    let claimed2 = restarted.claim_next()?.unwrap();
    assert_eq!(claimed2.id, job.id);
    let updated_plan: TranslationPlan = serde_json::from_str(&claimed2.payload_json)?;
    // Another worker has since attempted the same part and lost its reply.
    // The earlier confirmation may not pay for an additional request.
    let db = Connection::open(workspace.join("ai-trial/checkpoint.sqlite3"))?;
    db.execute(
        "INSERT INTO ai_attempts(unit,fingerprint,book,language,run,chapter,name,state)
         SELECT unit,fingerprint,book,language,run,chapter,name,'uncertain' FROM ai_attempts WHERE id=?",
        [retry.1.attempt],
    )?;
    let newer = RetryNeeded(
        retry.0,
        RetryPart {
            attempt: db.last_insert_rowid(),
            ..retry.1
        },
    );
    drop(db);
    let stale = updated_plan
        .run_queued(&ctx, &restarted, claimed2.id, claimed2.generation)
        .unwrap_err();
    assert_eq!(stale.downcast_ref::<RetryNeeded>(), Some(&newer));
    assert_eq!(server.call_count(), calls_before);
    approve_retry_job(&restarted, job.id, newer, Some(&plan.run_id))?;
    let claimed2 = restarted.claim_next()?.unwrap();
    let updated_plan: TranslationPlan = serde_json::from_str(&claimed2.payload_json)?;
    let edition = updated_plan.run_queued(&ctx, &restarted, claimed2.id, claimed2.generation)?;
    assert!(restarted.done(claimed2.id, claimed2.generation, None)?);
    assert_eq!(server.call_count(), 3);
    assert_eq!(edition.chapters.len(), 2);
    assert!(edition.output.as_ref().is_some_and(|p| p.is_file()));

    server.join();
    Ok(())
}

#[test]
fn tasks_confirm_retry_and_hard_crash_journal_recovery_work_without_plan_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&workspace)?;

    let epub = tmp.path().join("crash_recovery.epub");
    write_sample_epub(
        &epub,
        "Crash Recovery",
        "en",
        &[("Ch 1", r#"<h1>Ch 1</h1><p>Signal fire.</p>"#)],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    let server = FakeServer::spawn(vec![
        FakeReply::DropConnection,
        FakeReply::Json(
            simple_reply(&[(&u0[0], "Ch 1"), (&u0[1], "Ngọn lửa báo hiệu.")], "S1"),
            Some((20, 10)),
        ),
    ])?;

    let queue = Queue::open(&workspace)?;
    let ctx = test_ctx(&workspace);
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let job = plan.enqueue(&queue, total)?;
    let claimed = queue.claim_next()?.unwrap();

    let err = plan
        .run_queued(&ctx, &queue, claimed.id, claimed.generation)
        .unwrap_err();
    let retry = *err.downcast_ref::<RetryNeeded>().unwrap();

    // Simulate a hard crash where detail_json lacked `part`/`attempt` so recovery must consult Journal.
    {
        let db = Connection::open(workspace.join(QUEUE_DB_FILE))?;
        db.execute(
            "UPDATE queue_checkpoints SET detail_json = '{}' WHERE job_id = ?1 AND kind = 'ai'",
            [job.id],
        )?;
    }

    let current = queue.get(job.id)?.unwrap();
    let recovered = recover_retry_for_job(&workspace, &queue, &current)?
        .expect("must recover RetryNeeded from Journal even when detail_json is empty");
    assert_eq!(recovered.retry, retry);
    assert!(recovered.uncertain);

    // Tasks D7 flow: ConfirmRetry directly on Queue WITHOUT mutating `plan.retry`!
    assert!(queue.resolve_ai_uncertain(
        current.id,
        current.generation,
        AiUncertainDecision::ConfirmRetry,
    )?);
    let claimed2 = queue.claim_next()?.unwrap();
    assert_eq!(claimed2.id, job.id);
    // Notice `plan.retry` is still None — queue's `RetryApproved` / `approved_from` authorizes one resend!
    assert!(plan.retry.is_none());
    let edition = plan.run_queued(&ctx, &queue, claimed2.id, claimed2.generation)?;
    assert_eq!(edition.chapters[0].lines[1].item.text, "Ngọn lửa báo hiệu.");
    assert_eq!(server.call_count(), 2);

    let ckpts = queue.checkpoints(job.id)?;
    assert!(ckpts.iter().any(|c| c.kind == CheckpointKind::Ai
        && c.state == CheckpointState::Done
        && c.approved_from.is_some()));

    server.join();
    Ok(())
}

#[test]
fn http_errors_invalid_json_and_local_json_repair() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&workspace)?;

    let epub = tmp.path().join("errors.epub");
    write_sample_epub(
        &epub,
        "Error Handling",
        "en",
        &[("Ch 1", r#"<h1>Ch 1</h1><p>Stay steady.</p>"#)],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    // 1. HTTP 429 -> AiRateLimited -> safe resume succeeds with 2nd reply (locally repaired JSON with trailing comma!).
    let fenced_trailing_comma = format!(
        "```json\n{{\"items\":[{{\"source_ids\":[\"{}\"],\"action\":\"translate\",\"text\":\"Ch 1\",\"reason\":null,}},{{\"source_ids\":[\"{}\"],\"action\":\"translate\",\"text\":\"Giữ vững.\",\"reason\":null,}},],\"glossary_updates\":[],\"address_updates\":[],\"summary_update\":\"Ok\",}}\n```",
        u0[0], u0[1]
    );
    // 2. Unrepairable invalid JSON -> AiInvalidFormat -> plain resume does NOT resend; explicit approve_retry_job succeeds.
    let server = FakeServer::spawn(vec![
        FakeReply::HttpError(429, "rate limited".into()),
        FakeReply::RawText(fenced_trailing_comma, Some((20, 10))),
        FakeReply::RawText("{not valid json at all".into(), Some((20, 5))),
        FakeReply::Json(
            simple_reply(&[(&u0[0], "Ch 1"), (&u0[1], "Đã sửa.")], "Fixed"),
            Some((20, 10)),
        ),
        FakeReply::HttpError(401, "invalid api key".into()),
    ])?;

    let ctx = test_ctx(&workspace);
    let queue = Queue::open(&workspace)?;
    let prep = Arc::new(Prepared::open(&epub, &workspace)?);

    // Case A: HTTP 429 + local JSON repair.
    let spec_a = TranslationSpec {
        input: prep.clone(),
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan_a, total) = TranslationPlan::prepare(&spec_a, &ctx)?;
    let job_a = plan_a.enqueue(&queue, total)?;
    let claimed_a1 = queue.claim_next()?.unwrap();
    let err_429 = plan_a
        .run_queued(&ctx, &queue, claimed_a1.id, claimed_a1.generation)
        .unwrap_err();
    assert!(err_429.downcast_ref::<RetryNeeded>().is_some());
    assert_eq!(
        queue.get(job_a.id)?.unwrap().attention_kind,
        Some(AttentionKind::AiRateLimited)
    );
    // Safe non-uncertain resume after 429 retries and repairs fenced trailing-comma JSON locally!
    assert!(queue.resume(job_a.id)?);
    let claimed_a2 = queue.claim_next()?.unwrap();
    let ed_a = plan_a.run_queued(&ctx, &queue, claimed_a2.id, claimed_a2.generation)?;
    assert_eq!(ed_a.chapters[0].lines[1].item.text, "Giữ vững.");
    assert!(queue.done(claimed_a2.id, claimed_a2.generation, None)?);
    assert_eq!(server.call_count(), 2);

    // Case B: Unrepairable invalid JSON -> AiInvalidFormat -> plain resume does NOT auto-resend!
    let spec_b = TranslationSpec {
        input: prep.clone(),
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(1, "invalid test"),
        glossary: vec![],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan_b, _) = TranslationPlan::prepare(&spec_b, &ctx)?;
    let job_b = plan_b.enqueue(&queue, total)?;
    let claimed_b1 = queue.claim_next()?.unwrap();
    let err_inv = plan_b
        .run_queued(&ctx, &queue, claimed_b1.id, claimed_b1.generation)
        .unwrap_err();
    let retry_inv = *err_inv.downcast_ref::<RetryNeeded>().unwrap();
    assert_eq!(
        queue.get(job_b.id)?.unwrap().attention_kind,
        Some(AttentionKind::AiInvalidFormat)
    );
    assert_eq!(server.call_count(), 3);

    // Plain resume without explicit RetryNeeded approval makes ZERO HTTP calls!
    assert!(queue.resume(job_b.id)?);
    let claimed_b2 = queue.claim_next()?.unwrap();
    let err_blocked = plan_b
        .run_queued(&ctx, &queue, claimed_b2.id, claimed_b2.generation)
        .unwrap_err();
    assert_eq!(err_blocked.downcast_ref::<RetryNeeded>(), Some(&retry_inv));
    assert_eq!(server.call_count(), 3);

    // Explicit approve_retry_job resends once and completes.
    approve_retry_job(&queue, job_b.id, retry_inv, Some(&plan_b.run_id))?;
    let claimed_b3 = queue.claim_next()?.unwrap();
    let plan_b_updated: TranslationPlan = serde_json::from_str(&claimed_b3.payload_json)?;
    let ed_b = plan_b_updated.run_queued(&ctx, &queue, claimed_b3.id, claimed_b3.generation)?;
    assert_eq!(ed_b.chapters[0].lines[1].item.text, "Đã sửa.");
    assert!(queue.done(claimed_b3.id, claimed_b3.generation, None)?);
    assert_eq!(server.call_count(), 4);

    // Case C: HTTP 401 -> AiAuthFailed.
    let spec_c = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(3, "auth test"),
        glossary: vec![],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan_c, _) = TranslationPlan::prepare(&spec_c, &ctx)?;
    let job_c = plan_c.enqueue(&queue, total)?;
    let claimed_c = queue.claim_next()?.unwrap();
    let err_401 = plan_c
        .run_queued(&ctx, &queue, claimed_c.id, claimed_c.generation)
        .unwrap_err();
    assert!(err_401.downcast_ref::<RetryNeeded>().is_some());
    assert_eq!(
        queue.get(job_c.id)?.unwrap().attention_kind,
        Some(AttentionKind::AiAuthFailed)
    );
    assert_eq!(server.call_count(), 5);

    server.join();
    Ok(())
}

#[test]
fn glossary_overrides_replace_all_matching_sources_and_preserve_order() -> Result<()> {
    let first = GlossaryEntry::unlocked("A  B", "two spaces", TermKind::Term).with_note("keep");
    let last = GlossaryEntry::locked("山", "mountain", TermKind::Place);
    let mut inherited = vec![
        GlossaryEntry::locked(" İ ", "old", TermKind::Title),
        first.clone(),
        GlossaryEntry::unlocked("i\u{307}", "also old", TermKind::Other),
        last.clone(),
        GlossaryEntry::locked("A B", "old", TermKind::Term),
    ];
    let plan = [
        GlossaryEntry::locked("i\u{307}", "new", TermKind::ProperNoun),
        GlossaryEntry::unlocked(" a b ", "one space", TermKind::Term),
        GlossaryEntry::locked(" i\u{307} ", "NEW", TermKind::Title).with_note("duplicate"),
    ];

    apply_glossary_overrides(&mut inherited, &plan)?;
    let mut expected = vec![first, last];
    expected.extend(plan);
    assert_eq!(inherited, expected);
    Ok(())
}

#[test]
fn glossary_overrides_validate_the_combined_entries_even_with_an_empty_side() {
    let conflict = [
        GlossaryEntry::locked("Élan", "first", TermKind::Term),
        GlossaryEntry::locked(" élan ", "second", TermKind::Term),
    ];
    let error = apply_glossary_overrides(&mut vec![], &conflict).unwrap_err();
    assert_eq!(error.to_string(), "Conflicting locked glossary term: élan");

    let mut inherited = vec![GlossaryEntry::unlocked("bad", "", TermKind::Term)];
    let error = apply_glossary_overrides(&mut inherited, &[]).unwrap_err();
    assert_eq!(error.to_string(), "Empty term");

    let mut inherited = vec![conflict[0].clone(); MAX_GLOSSARY_ENTRIES];
    let plan = [GlossaryEntry::locked("other", "extra", TermKind::Term)];
    let error = apply_glossary_overrides(&mut inherited, &plan).unwrap_err();
    assert_eq!(error.to_string(), "Too many glossary entries");
}

#[test]
fn locked_glossary_restores_first_matches_and_reuses_appended_entries() {
    let duplicate = GlossaryEntry::unlocked("élan", "second", TermKind::Other);
    let mut context = TranslationContext {
        glossary: vec![
            GlossaryEntry::unlocked(" ÉLAN ", "old", TermKind::Term).with_note("keep"),
            duplicate.clone(),
            GlossaryEntry::locked("山", "old", TermKind::Term).with_note("replace"),
        ],
        ..Default::default()
    };
    let mut entries: Vec<_> = (0..32)
        .map(|i| GlossaryEntry::locked(format!("掌门第{i}号"), "master", TermKind::Title))
        .collect();
    let mut expected = vec![
        GlossaryEntry::locked("Élan", "first", TermKind::Title).with_note("keep"),
        duplicate,
        GlossaryEntry::locked("山", "mountain", TermKind::Place).with_note("new"),
    ];
    expected.extend(entries.iter().cloned());
    expected.extend([
        GlossaryEntry::locked("river", "final", TermKind::Place).with_note("river note"),
        GlossaryEntry::locked("FOREST", "forest", TermKind::Place),
    ]);
    entries.extend([
        GlossaryEntry::locked("Élan", "first", TermKind::Title),
        GlossaryEntry::locked(" River ", "initial", TermKind::Term).with_note("river note"),
        GlossaryEntry::unlocked("Élan", "ignored", TermKind::Term),
        GlossaryEntry::locked("山", "mountain", TermKind::Place).with_note("new"),
        GlossaryEntry::locked("FOREST", "forest", TermKind::Place),
        GlossaryEntry::locked("river", "final", TermKind::Place),
    ]);

    for _ in 0..2 {
        storage::ensure_locked_glossary(&mut context, &entries);
        assert_eq!(context.glossary, expected);
    }
}

#[test]
fn locked_glossary_ignores_unlocked_entries_in_small_batches() {
    let mut context = TranslationContext::default();
    let entries = [
        GlossaryEntry::unlocked("skip", "unused", TermKind::Term),
        GlossaryEntry::locked(" A ", "old", TermKind::Term).with_note("keep"),
        GlossaryEntry::locked("a", "new", TermKind::Title),
    ];
    storage::ensure_locked_glossary(&mut context, &entries);
    storage::ensure_locked_glossary(&mut context, &[]);
    assert_eq!(context.glossary, [entries[2].clone().with_note("keep")]);
}

#[test]
fn input_validation_and_glossary_parsing_rules() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(workspace.join("Books"))?;

    // Output dir inside library must be rejected.
    assert!(validate_output_dir(&workspace, &workspace.join("Books/sub")).is_err());
    assert!(validate_output_dir(&workspace, Path::new("relative/out")).is_err());
    assert!(validate_output_dir(&workspace, &tmp.path().join("safe-out")).is_ok());

    // Glossary file parsing (BOM, comments, header, CSV quotes with ',' and '=', TSV, equals, dedupe).
    let parsed = parse_glossary_file_content(
        "\u{feff}source,target\n# comment\n\"萧炎\",\"Tiêu Viêm\"\n\"Lantern, Old\",\"Đèn lồng = cũ\"\n林安\tLâm An\n灯塔 = Ngọn hải đăng\n灯塔 = Ngọn hải đăng\n",
    )?;
    assert_eq!(parsed.len(), 4);
    assert!(parsed.iter().all(|g| g.locked));
    let formatted = format_glossary_entries(&parsed);
    assert_eq!(
        formatted,
        "萧炎 = Tiêu Viêm\nLantern, Old = Đèn lồng = cũ\n林安 = Lâm An\n灯塔 = Ngọn hải đăng"
    );
    assert_eq!(parse_glossary_lines(&formatted)?, parsed);

    // Reject conflicting locked glossary terms, blank sides, control chars, unterminated quotes.
    assert!(parse_glossary_lines("萧炎 = Tiêu Viêm\n萧炎 = Tiểu Viêm").is_err());
    assert!(parse_glossary_lines("萧炎 = ").is_err());
    assert!(parse_glossary_lines("missing separator").is_err());
    assert!(parse_glossary_file_content("\"unterminated,val").is_err());
    assert!(parse_glossary_file_content("a\x07b = c").is_err());
    assert!(parse_glossary_file_content("# only comments\n\n").is_err());

    // Non-EPUB rejected.
    let txt = tmp.path().join("notes.txt");
    fs::write(&txt, "plain text")?;
    assert!(validate_source_epub(&txt).is_err());

    // Invalid style prompt control chars & invalid provider endpoint rejected.
    let mut bad_style = preset(7, "ok");
    bad_style.custom_prompt = Some("bad\x0bprompt".into());
    assert!(validate_style(&bad_style).is_err());
    let bad_opts = test_options("http://example.com/v1".into(), "en", "vi");
    assert!(ProviderSnapshot::from_options(&bad_opts, None).is_err());

    Ok(())
}
