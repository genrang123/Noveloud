//! Keep device startup, MP3 decoding and blocking seeks off Slint's event loop.
use anyhow::Result;
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};
use std::{fs::File, io::Seek, sync::mpsc, thread, time::Duration};

pub enum Command {
    Load(u64, Option<File>),
    Toggle,
    Passage(Duration, Duration),
    Seek(Duration, bool),
}

pub struct Status {
    pub generation: u64,
    pub position: Duration,
    pub playing: bool,
    pub failed: bool,
}

struct Output {
    sink: Sink,
    origin: Duration,
    _stream: OutputStream,
}

impl Output {
    fn start(file: &mut File, from: Duration, end: Option<Duration>) -> Result<Self> {
        file.rewind()?;
        let mut decoder = Decoder::try_from(file.try_clone()?)?;
        let mut stream = OutputStreamBuilder::open_default_stream()?;
        stream.log_on_drop(false);
        let sink = Sink::connect_new(stream.mixer());
        #[cfg(test)]
        sink.set_volume(0.0);
        sink.pause();
        // Limit the decoded source, independent of the UI refresh interval.
        let origin = if let Some(until) = end {
            decoder.try_seek(from).map_err(|e| anyhow::anyhow!("{e}"))?;
            sink.append(decoder.take_duration(until.saturating_sub(from)));
            from
        } else {
            sink.append(decoder);
            if !from.is_zero() {
                sink.try_seek(from).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            Duration::ZERO
        };
        sink.play();
        Ok(Self {
            sink,
            origin,
            _stream: stream,
        })
    }
}

pub fn spawn() -> (mpsc::Sender<Command>, mpsc::Receiver<Status>) {
    let (send, commands) = mpsc::channel();
    let (events, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut output: Option<Output> = None;
        let mut track = None;
        let mut generation = 0;
        let mut position = Duration::ZERO;
        let mut playing = false;
        let mut end = None;
        loop {
            let cmd = if playing {
                commands.recv_timeout(Duration::from_millis(50))
            } else {
                commands
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            };
            let mut failed = false;
            match cmd {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(Command::Load(id, file)) => {
                    output = None;
                    track = file;
                    generation = id;
                    end = None;
                    position = Duration::ZERO;
                    playing = false;
                }
                Ok(Command::Toggle) => playing = !playing,
                Ok(Command::Passage(start, until)) => {
                    output = None;
                    position = start;
                    end = Some(until);
                    playing = true;
                }
                Ok(Command::Seek(pos, play)) => {
                    if end.take().is_some() {
                        output = None;
                    }
                    position = pos;
                    playing |= play;
                    if let Some(out) = &output {
                        failed = out.sink.try_seek(pos).is_err();
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(out) = &output {
                        if out.sink.empty() {
                            playing = false;
                            position = end.take().unwrap_or_default();
                            output = None;
                        } else {
                            position = out.origin + out.sink.get_pos();
                        }
                    }
                }
            }
            if let Some(out) = &output {
                if playing && out.sink.is_paused() {
                    out.sink.play();
                }
                if !playing && !out.sink.is_paused() {
                    out.sink.pause();
                }
            } else if playing {
                output = track
                    .as_mut()
                    .and_then(|file| Output::start(file, position, end).ok());
                failed = output.is_none();
            }
            if failed {
                end = None;
                playing = false;
                output = None;
            }
            if events
                .send(Status {
                    generation,
                    position,
                    playing,
                    failed,
                })
                .is_err()
            {
                break;
            }
        }
    });
    (send, receive)
}
