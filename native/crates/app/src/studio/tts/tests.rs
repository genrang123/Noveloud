use super::*;
use crate::analysis::direct::tests::write_sample_epub;
use crate::production::{Batch, Recipe};
use reader_tts_api::ledger::Ledger;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::atomic::AtomicUsize,
    time::Instant,
};

struct Server {
    url: String,
    stop: Arc<AtomicBool>,
    count: Arc<AtomicUsize>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let result = t.join();
            if !thread::panicking() {
                result.unwrap();
            }
        }
    }
}
impl Server {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/v1", listener.local_addr()?);
        let count = Arc::new(AtomicUsize::new(0));
        let sent = count.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Ok((mut client, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // Accepted sockets can inherit the listener's non-blocking mode on Windows.
                client.set_nonblocking(false).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut input = BufReader::new(&client);
                let mut request = String::new();
                input.read_line(&mut request).unwrap();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let value = line.to_lowercase();
                    assert!(!value.starts_with("authorization:"));
                    if let Some(n) = value.strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap()
                    }
                }
                let mut bytes = vec![0; len];
                input.read_exact(&mut bytes).unwrap();
                let (mime, body) = if request.starts_with("GET /v1/models ") {
                    ("application/json", br#"{"data":[{"id":"story"}]}"#.to_vec())
                } else if request.starts_with("GET /v1/audio/voices ") {
                    (
                        "application/json",
                        br#"{"voices":[{"id":"demo","name":"Harbor","language":"vi"}]}"#.to_vec(),
                    )
                } else {
                    assert!(request.starts_with("POST /v1/audio/speech "), "{request}");
                    let value: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(value["model"], "story");
                    assert_eq!(value["voice"], "demo");
                    assert_eq!(value.as_object().unwrap().len(), 4);
                    let n = sent.fetch_add(1, Ordering::SeqCst);
                    if n == 1 || value["input"] == "Preview sample" {
                        continue;
                    }
                    let pcm = (0..14400)
                        .flat_map(|i| (((i as f32 * 0.12).sin() * 8500.) as i16).to_le_bytes())
                        .collect::<Vec<_>>();
                    let mut wav = Vec::from(&b"RIFF"[..]);
                    wav.extend((pcm.len() as u32 + 36).to_le_bytes());
                    wav.extend(b"WAVEfmt ");
                    wav.extend(16u32.to_le_bytes());
                    wav.extend([1, 0, 1, 0]);
                    wav.extend(24000u32.to_le_bytes());
                    wav.extend(48000u32.to_le_bytes());
                    wav.extend([2, 0, 16, 0]);
                    wav.extend(b"data");
                    wav.extend((pcm.len() as u32).to_le_bytes());
                    wav.extend(pcm);
                    ("audio/wav", wav)
                };
                write!(client,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",body.len()).unwrap();
                client.write_all(&body).unwrap();
            }
        });
        Ok(Self {
            url,
            stop,
            count,
            thread: Some(thread),
        })
    }
}
fn idle(ui: &Studio, reader: &mut Reader, rx: &mpsc::Receiver<Event>) {
    let start = Instant::now();
    loop {
        while let Ok(evt) = rx.try_recv() {
            reader.handle(ui, evt);
        }
        if !ui.get_busy() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{}",
            ui.get_progress_text()
        );
        thread::sleep(Duration::from_millis(15));
    }
}
#[test]
fn api_epub_queue_requires_consent_after_lost_audio_and_reuses_chapters() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let server = Server::start()?;
    let ui = Studio::new()?;
    let (queue, rx) = mpsc::channel();
    let tx = Dispatcher {
        queue,
        window: ui.as_weak(),
    };
    let (audio, _status) = player::spawn();
    let mut reader = Reader {
        shelf: Default::default(),
        studio: StudioState::init(&ui, &tx, root.into()),
        demo: false,
        tx,
        writer: None,
        sentences: vec![],
        return_to: None,
        cancelled: Arc::default(),
        audio,
        sequence: 0,
        books: vec![],
        folder: None,
        selected: 0,
        chapter: 0,
        filtered: vec![],
        chapter_search: Default::default(),
        edition: 0,
        timeline: None,
        spans: vec![],
        position: Duration::ZERO,
    };
    ui.set_engines(Default::default());
    ui.invoke_navigate(7);
    reader.operation(&ui, "tts:open-connections:")?;
    ui.set_tts_page(1);
    ui.set_tts_provider(4);
    ui.set_tts_name("Device".into());
    ui.set_tts_base(server.url.as_str().into());
    reader.operation(&ui, "tts:connect:")?;
    idle(&ui, &mut reader, &rx);
    assert_eq!(
        ui.get_tts_page(),
        5,
        "{} {}",
        ui.get_tts_status(),
        ui.get_progress_text()
    );
    assert_eq!(ui.get_tts_items().row_count(), 1);
    assert_eq!(server.count.load(Ordering::SeqCst), 0);
    reader.operation(&ui, "tts:toggle-select:1/demo")?;
    reader.operation(&ui, "tts:save-selected:")?;
    ui.invoke_navigate(0);
    ui.set_source_index(0);
    ui.set_quick_audio(true);
    ui.set_quick_engine_index(0);
    ui.set_quick_format(1);
    ui.set_quick_destination(Default::default());
    reader.operation(&ui, "quick-voices")?;
    idle(&ui, &mut reader, &rx);
    assert_eq!(ui.get_quick_voice(), "demo");
    let recipe = Recipe::capture(&ui)?;
    assert_eq!(recipe.engine, "tts:1:story");
    assert!(!recipe.cuda);
    let source = root.join("book.epub");
    write_sample_epub(
        &source,
        "Synthetic",
        "vi",
        &[("A", "<p>Trời đã tối.</p>"), ("B", "<p>Đèn vừa sáng.</p>")],
        false,
        false,
    )?;
    let ctx = ContextJob {
        control: Arc::default(),
        tx: None,
        language: "vi",
        workspace: root.into(),
    };
    let q = reader.studio.work.queue()?.clone();
    Batch {
        selections: Default::default(),
        recipe,
        sources: vec![source],
        project: None,
        ocr: false,
    }
    .enqueue(&ctx, &q)?;
    reader.start_next(&ui)?;
    idle(&ui, &mut reader, &rx);
    let j = q.snapshot()?.jobs.remove(0);
    assert_eq!(
        j.state,
        queue::JobState::NeedsAttention,
        "{}",
        j.attention_message
    );
    assert_eq!(
        server.count.load(Ordering::SeqCst),
        2,
        "{}",
        j.attention_message
    );
    let attempt = Ledger::open(root)?
        .uncertain(&super::super::tasks::tts_key(&j))?
        .context("No unresolved request")?;
    assert!(
        reader
            .queue_command(&ui, &format!("resume:{}", j.id))
            .is_err()
    );
    assert_eq!(server.count.load(Ordering::SeqCst), 2);
    let approval = format!("tts-resend:{}:{attempt}", j.id);
    reader.queue_command(&ui, &approval)?;
    idle(&ui, &mut reader, &rx);
    let done = q.get(j.id)?.unwrap();
    assert_eq!(
        done.state,
        queue::JobState::Completed,
        "{} {}",
        done.attention_message,
        ui.get_progress_text()
    );
    assert!(reader.queue_command(&ui, &approval).is_err());
    let output: PathBuf = serde_json::from_str(done.result_json.as_ref().unwrap())?;
    assert!(output.is_file());
    assert!(output.starts_with(root.join("Audiobooks").canonicalize()?));
    assert_eq!(output.extension().unwrap(), "m4b");
    let sent = server.count.load(Ordering::SeqCst);
    let mut plan: production::Plan = serde_json::from_str(&done.payload_json)?;
    plan.recipe.format = 0;
    plan.recipe.split = true;
    plan.recipe.speed = 1.1;
    plan.destination = plan.destination.with_file_name("MP3");
    q.enqueue(plan.job("MP3")?)?;
    reader.start_next(&ui)?;
    idle(&ui, &mut reader, &rx);
    assert_eq!(fs::read_dir(&plan.destination)?.count(), 2);
    let log = ui.get_audio_log();
    assert_eq!(log.row_data(0).unwrap().tone, 1);
    assert!(log.iter().any(|entry| entry.tone == 2));
    assert!(
        log.iter()
            .any(|entry| entry.book == "MP3" && entry.detail.contains("2/2"))
    );
    assert!(log.iter().any(|entry| entry.detail.contains("API")));
    assert!(log.iter().all(|entry| !entry.detail.contains("Trời đã tối")
        && !entry.detail.as_str().contains(server.url.as_str())
        && !entry.detail.contains("tts:")));
    assert_eq!(server.count.load(Ordering::SeqCst), sent);
    ui.invoke_navigate(7);
    reader.operation(&ui, "tts:open-connections:")?;
    reader.operation(&ui, "tts:open-connection:1")?;
    reader.operation(&ui, "tts:preview-voice:1/demo")?;
    assert_eq!(ui.get_tts_page(), 9);
    ui.set_tts_text("Preview sample".into());
    reader.operation(&ui, "tts:generate-preview:demo")?;
    idle(&ui, &mut reader, &rx);
    assert!(
        !ui.get_preview_approval().is_empty(),
        "{}",
        ui.get_progress_text()
    );
    assert_eq!(server.count.load(Ordering::SeqCst), sent + 1);
    reader.operation(&ui, "preview-later")?;
    reader.operation(&ui, "tts:generate-preview:demo")?;
    idle(&ui, &mut reader, &rx);
    assert!(!ui.get_preview_approval().is_empty());
    assert_eq!(server.count.load(Ordering::SeqCst), sent + 1);
    ui.set_tts_text("Changed text must not be sent".into());
    reader.operation(&ui, "preview-resend")?;
    reader.operation(&ui, "preview-resend")?;
    idle(&ui, &mut reader, &rx);
    assert!(!ui.get_preview_approval().is_empty());
    assert_eq!(server.count.load(Ordering::SeqCst), sent + 2);
    reader.operation(&ui, "preview-later")?;
    // A different book without a matching voice must pause, never send with the previous language's ID.
    plan.recipe.voice.clear();
    plan.destination = plan.destination.with_file_name("replacement");
    let missing = q.enqueue(plan.job("Missing")?)?;
    reader.start_next(&ui)?;
    idle(&ui, &mut reader, &rx);
    let waiting = q.get(missing.id)?.unwrap();
    assert_eq!(
        waiting.attention_kind,
        Some(queue::AttentionKind::MissingVoices)
    );
    assert_eq!(server.count.load(Ordering::SeqCst), sent + 2);
    reader.queue_command(&ui, &format!("choose-voice:{}", missing.id))?;
    assert_eq!(ui.get_replace_voices().row_count(), 1);
    ui.set_replace_index(0);
    reader.queue_command(&ui, &format!("replace-voice:{}", missing.id))?;
    idle(&ui, &mut reader, &rx);
    assert_eq!(
        q.get(missing.id)?.unwrap().state,
        queue::JobState::Completed
    );
    assert_eq!(server.count.load(Ordering::SeqCst), sent + 2);
    assert!(!root.join("TTS").exists());
    assert!(!root.join("ai-trial").exists());
    Ok(())
}
