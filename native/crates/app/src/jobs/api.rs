//! Remote synthesis shares Clips, FLAC chapters and final export with local engines.
use super::*;
use reader_history::credentials::WindowsCredentialManager as Vault;
use reader_tts_api::{
    Audio, Failure, Speech,
    ledger::Ledger,
    store::{Source, Store},
    transport,
};
use std::process::{Command, Stdio};

// Only kept in memory while the user decides. Do not format text or voice IDs in errors.
#[derive(Clone)]
pub(crate) struct PreviewRetry {
    pub label: String,
    job: String,
    attempt: i64,
    engine: String,
    voice: String,
    language: String,
    text: String,
    emotion: String,
}
impl std::fmt::Debug for PreviewRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pending speech preview")
    }
}
impl std::fmt::Display for PreviewRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Audio not received")
    }
}
impl std::error::Error for PreviewRetry {}
impl PreviewRetry {
    pub fn resend(self, ctx: &ContextJob) -> Result<Outcome> {
        let db = Store::open(&ctx.workspace)?;
        let s = db.resolve(&self.engine)?;
        db.eligible(&s, std::slice::from_ref(&self.voice))?;
        ctx.control.checkpoint()?;
        Ledger::open(&ctx.workspace)?.approve(&self.job, self.attempt)?;
        play_sample(
            ctx,
            &s,
            &self.voice,
            &self.language,
            &self.text,
            &self.emotion,
        )
    }
}
pub(crate) struct Remote<'a> {
    ctx: &'a ContextJob,
    tools: reader_export::AudioTools,
    _guards: (Option<File>, Option<File>),
    engine: String,
    voices: Vec<String>,
    job: String,
    planning_store: Option<Store>,
}
impl<'a> Remote<'a> {
    pub(super) fn new(task: &Render, ctx: &'a ContextJob) -> Result<Self> {
        let mut voices = task.roles.values().cloned().collect::<Vec<_>>();
        if !task.voice.is_empty() {
            voices.push(task.voice.clone())
        }
        voices.sort();
        voices.dedup();
        let job = ctx.control.tts_job.get().cloned().unwrap_or_default();
        ensure!(
            task.preview || ctx.control.tts_job.get().is_some(),
            "Use the task queue to start API speech"
        );
        let tools = reader_export::AudioTools::default();
        Ok(Self {
            _guards: tools.verify_both()?,
            tools,
            ctx,
            engine: task.engine.clone(),
            voices,
            job,
            planning_store: None,
        })
    }
    fn planning_source(&mut self) -> Result<Source> {
        // Reuse only the connection after a successful read. Dispatch resolves again on a fresh Store.
        let store = match self.planning_store.take() {
            Some(store) => store,
            None => Store::open(&self.ctx.workspace)?,
        };
        let source = store.resolve(&self.engine)?;
        self.planning_store = Some(store);
        Ok(source)
    }
    fn request(
        &self,
        s: &Source,
        db: &Store,
        part: &str,
        speech: &Speech<'_>,
        path: &Path,
    ) -> Result<(Ledger, i64)> {
        let mut voices = self.voices.clone();
        if !voices.iter().any(|v| v == speech.voice) {
            voices.push(speech.voice.into());
        }
        let mut ledger = Ledger::open(&self.ctx.workspace)?;
        let job = if self.job.is_empty() {
            format!("preview:{part}")
        } else {
            self.job.clone()
        };
        let cancel = &self.ctx.control.cancel;
        let mut reconnects = 0;
        let mut waits = 0;
        let root = &self.ctx.workspace;
        let is_async = s.provider == reader_tts_api::Provider::MiniMax
            && !self.job.is_empty()
            && speech.text.len() > 3000;
        let recovery = if is_async {
            reader_tts_api::async_task::pending(root, &job, part)?
        } else {
            None
        };
        let slots = match recovery {
            Some((id, _)) => vec![id],
            None => db.eligible(s, &voices)?,
        };
        for id in slots {
            let key = db.secret(&Vault, s, id)?;
            loop {
                self.ctx.control.checkpoint()?;
                let access = s.access(&key);
                let permit = reader_tts_api::limits::acquire(&access, cancel)?;
                self.ctx.control.checkpoint()?;
                let attempt = if let Some((slot, id)) = recovery {
                    ledger.recover_remote(&job, part, slot, id)?;
                    id
                } else {
                    ledger.begin(&job, part)?
                };
                let response = if is_async {
                    match reader_tts_api::async_task::synthesize_resumable(
                        &access, speech, cancel, root, &job, part, id, attempt,
                    ) {
                        Ok(audio) => Ok(audio),
                        Err(e) if e.is_resumable() => {
                            permit.observe(e.failure());
                            ledger.failed(attempt, &Failure::Uncertain)?;
                            anyhow::bail!(
                                "MiniMax · {}",
                                self.ctx.local(
                                    "Tiếp tục để tải kết quả đã tạo.",
                                    "Resume to retrieve the existing audio."
                                )
                            );
                        }
                        Err(e) => Err(e.into_failure()),
                    }
                } else {
                    transport::synthesize(&access, speech, cancel)
                };
                if let Err(e) = &response {
                    permit.observe(e);
                }
                drop(permit);
                let failure = match response {
                    Ok(audio) => {
                        if decode(
                            &self.tools,
                            &audio,
                            path,
                            cancel,
                            speech.text.chars().count(),
                        )
                        .is_ok()
                        {
                            return Ok((ledger, attempt));
                        }
                        let dir = self.ctx.workspace.join("clips").join("quarantine");
                        fs::create_dir_all(&dir)?;
                        fs::write(dir.join(format!("{attempt}.bin")), audio.bytes)?;
                        if is_async {
                            reader_tts_api::async_task::finish(root, &job, part, attempt)?;
                        }
                        Failure::InvalidAudio
                    }
                    Err(Failure::Cancelled) => Failure::Uncertain,
                    Err(e) => e,
                };
                // Rejected requests may be retried, a lost or suspicious answer may not.
                ledger.failed(attempt, &failure)?;
                match failure {
                    Failure::Quota => {
                        db.quota(id, true)?;
                        break;
                    }
                    Failure::Unsent if reconnects < 3 => {
                        reconnects += 1;
                        thread::sleep(Duration::from_millis(250 * reconnects))
                    }
                    Failure::RateLimited(delay) if waits < 3 && delay <= 300 => {
                        waits += 1;
                        for _ in 0..delay.max(1 << waits) * 10 {
                            self.ctx.control.checkpoint()?;
                            thread::sleep(Duration::from_millis(100))
                        }
                    }
                    other => return Err(other.into()),
                }
            }
        }
        Err(Failure::Quota.into())
    }
}
impl PartSynth for Remote<'_> {
    fn device_name(&self) -> &str {
        "api-v1"
    }
    fn synthesize_part(
        &mut self,
        language: &str,
        voice: &str,
        _dialogue: bool,
        row_emotion: &str,
        tag_emotion: Option<&str>,
        text: &str,
        clips: &Clips,
        run_id: Option<&str>,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<PathBuf> {
        ensure!(!voice.is_empty(), Failure::MissingVoice);
        let emotion = tag_emotion.unwrap_or(row_emotion);
        let source = self.planning_source()?;
        let bytes = match source.provider {
            reader_tts_api::Provider::OpenAI if source.model.starts_with("gpt-realtime") => 1200,
            reader_tts_api::Provider::OpenAI if source.model.starts_with("tts-1") => 4000,
            reader_tts_api::Provider::OpenAI => 1800,
            reader_tts_api::Provider::ElevenLabs => 4500,
            reader_tts_api::Provider::Gemini => 3200,
            reader_tts_api::Provider::MiniMax => 8000,
            reader_tts_api::Provider::Compatible => 1800,
        };
        let pieces = reader_tts_api::ledger::split(text, bytes)?;
        let mut paths = Vec::new();
        for piece in pieces.iter().filter(|piece| !piece.trim().is_empty()) {
            let spec = ["tts-v1", &self.engine, language, voice, emotion, piece];
            let part = format!("{:x}", Sha256::digest(serde_json::to_vec(&spec)?));
            let mut attempt = None;
            let path = clips.render_inner(run_id, &spec, force, |path| {
                let db = Store::open(&self.ctx.workspace)?;
                let s = db.resolve(&self.engine)?;
                let speech = Speech {
                    voice,
                    text: piece,
                    language,
                    emotion,
                };
                match self.request(&s, &db, &part, &speech, path) {
                    Ok(receipt) => attempt = Some(receipt),
                    Err(e) if self.job.is_empty() => {
                        let job = format!("preview:{part}");
                        if let Some(id) = Ledger::open(&self.ctx.workspace)?.uncertain(&job)? {
                            return Err(PreviewRetry {
                                label: s.label(),
                                job,
                                attempt: id,
                                engine: self.engine.clone(),
                                voice: voice.into(),
                                language: language.into(),
                                text: piece.to_string(),
                                emotion: emotion.into(),
                            }
                            .into());
                        }
                        return Err(e);
                    }
                    Err(e) => return Err(e),
                }
                Ok(())
            })?;
            if let Some((mut ledger, id)) = attempt {
                File::options().write(true).open(&path)?.sync_all()?;
                ledger.complete(id, &digest(&path)?)?;
                if !self.job.is_empty()
                    && source.provider == reader_tts_api::Provider::MiniMax
                    && piece.len() > 3000
                {
                    reader_tts_api::async_task::finish(&self.ctx.workspace, &self.job, &part, id)?;
                }
            }
            paths.push(path);
        }
        if paths.len() == 1 {
            return Ok(paths.remove(0));
        }
        ensure!(!paths.is_empty(), "Empty speech input");
        clips.render_inner(
            run_id,
            &[
                "tts-joined-v1",
                &self.engine,
                language,
                voice,
                emotion,
                text,
            ],
            force,
            |out| {
                let mut pcm = Vec::new();
                for path in &paths {
                    ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
                    let info = reader_speech::validate_wav(path)?;
                    let bytes = fs::read(path)?;
                    let start = bytes
                        .len()
                        .checked_sub(usize::try_from(info.frame_count)? * 2)
                        .context("Missing samples")?;
                    pcm.extend_from_slice(&bytes[start..]);
                }
                decode(
                    &self.tools,
                    &Audio {
                        bytes: pcm,
                        pcm_hz: Some(24000),
                    },
                    out,
                    cancel,
                    text.chars().count(),
                )
            },
        )
    }
}

fn decode(
    tools: &reader_export::AudioTools,
    audio: &Audio,
    path: &Path,
    cancel: &AtomicBool,
    chars: usize,
) -> Result<()> {
    ensure!(
        !audio.bytes.is_empty() && audio.bytes.len() <= 64 * 1024 * 1024,
        "Invalid audio length"
    );
    let input = path.with_extension("input");
    fs::write(&input, &audio.bytes)?;
    let mut command = Command::new(&tools.ffmpeg);
    command.args([
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "wav,mp3,flac,ogg,aac,matroska,webm,mov,s16le",
    ]);
    if let Some(hz) = audio.pcm_hz {
        ensure!(
            (8000..=96000).contains(&hz) && audio.bytes.len().is_multiple_of(2),
            "Invalid PCM"
        );
        command.args(["-f", "s16le", "-ar", &hz.to_string(), "-ac", "1"]);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .arg("-i")
        .arg(input)
        .args([
            "-vn",
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "24000",
            "-c:a",
            "pcm_s16le",
            "-af",
            "alimiter=limit=0.95:level=false:latency=1",
            "-fs",
            "67108864",
            "-f",
            "wav",
            "-n",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(done) = child.try_wait()? {
            break done;
        }
        if cancel.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Audio validation interrupted")
        }
        thread::sleep(Duration::from_millis(20));
    };
    ensure!(
        status.success() && fs::metadata(path)?.len() < 67108864,
        "Invalid speech audio"
    );
    let info = reader_speech::validate_wav(path)?;
    ensure!(
        info.sample_rate == 24000
            && info.channels == 1
            && info.frame_count >= 960
            && info.frame_count < (chars as u64 + 30) * 48000,
        "Unusual speech duration"
    );
    ensure!(
        chars < 100 || info.frame_count >= chars as u64 * 120,
        "Truncated speech audio"
    );
    Ok(())
}

pub(crate) fn preview(
    ctx: &ContextJob,
    s: &Source,
    voice: &str,
    lang: &str,
    text: &str,
) -> Result<Outcome> {
    play_sample(ctx, s, voice, lang, text, "")
}
fn play_sample(
    ctx: &ContextJob,
    s: &Source,
    voice: &str,
    lang: &str,
    text: &str,
    emotion: &str,
) -> Result<Outcome> {
    let tools = reader_export::AudioTools::default();
    let mut synth = Remote {
        _guards: tools.verify_both()?,
        tools,
        ctx,
        engine: s.engine(),
        voices: vec![voice.into()],
        job: String::new(),
        planning_store: None,
    };
    let clip = synth.synthesize_part(
        lang,
        voice,
        false,
        emotion,
        None,
        text,
        &Clips::open(&ctx.workspace)?,
        None,
        false,
        &ctx.control.cancel,
    )?;
    listen(&clip, ctx)?;
    Ok(Outcome::Preview)
}
pub(crate) fn sample(ctx: &ContextJob, url: &str) -> Result<Outcome> {
    let clips = Clips::open(&ctx.workspace)?;
    let clip = clips.render(&["tts-sample-v1", url], |out| {
        let tools = reader_export::AudioTools::default();
        let _guards = tools.verify_both()?;
        let audio = reader_tts_api::sample(url)?;
        decode(&tools, &audio, out, &ctx.control.cancel, 60)
    })?;
    listen(&clip, ctx)?;
    Ok(Outcome::Preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planning_rechecks_the_source_even_on_hits_and_recovers_after_errors() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = ContextJob {
            control: Default::default(),
            tx: None,
            language: "en",
            workspace: tmp.path().to_owned(),
        };
        let mut remote = Remote {
            ctx: &ctx,
            tools: reader_export::AudioTools::default(),
            _guards: (None, None),
            engine: "tts:1:story".into(),
            voices: vec![],
            job: "test".into(),
            planning_store: None,
        };
        let db = tmp.path().join("tts.sqlite3");
        fs::create_dir(&db)?;
        assert!(remote.planning_source().is_err());
        assert!(remote.planning_store.is_none());
        fs::remove_dir(&db)?;

        drop(Store::open(tmp.path())?);
        let writer = Connection::open(db)?;
        writer.execute(
            "INSERT INTO sources(id,provider,name,base,model) VALUES(1,?,'Test','https://example.invalid','story')",
            [reader_tts_api::Provider::Compatible as u8],
        )?;
        let clips = Clips::open(tmp.path())?;
        let path = clips.render(&["tts-v1", &remote.engine, "en", "v", "", "hello"], |out| {
            write_silence_wav(out, 100)?;
            let mut wav = fs::read(out)?;
            // Give the PCM after the fixed WAV header enough amplitude to pass clip validation.
            wav[44..].fill(4);
            fs::write(out, wav)?;
            Ok(())
        })?;
        let hit = |remote: &mut Remote<'_>| {
            remote.synthesize_part(
                "en",
                "v",
                false,
                "",
                None,
                "hello",
                &clips,
                None,
                false,
                &ctx.control.cancel,
            )
        };
        assert_eq!(hit(&mut remote)?, path);
        assert!(remote.planning_store.is_some());
        writer.execute("UPDATE sources SET base='https://changed.invalid'", [])?;
        assert_eq!(remote.planning_source()?.base, "https://changed.invalid");
        writer.execute("UPDATE sources SET active=0", [])?;
        assert!(hit(&mut remote).is_err());
        assert!(remote.planning_store.is_none());
        writer.execute("UPDATE sources SET active=1", [])?;
        assert_eq!(hit(&mut remote)?, path);
        assert!(remote.planning_store.is_some());
        Ok(())
    }
}
