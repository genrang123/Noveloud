//! Keep device startup, MP3 decoding and blocking seeks off Slint's event loop.
use anyhow::Result;
use rodio::{
    ChannelCount, Decoder, OutputStream, OutputStreamBuilder, Sample, SampleRate, Sink, Source,
    source::SeekError,
};
use std::{
    fs::File,
    io::Seek,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 3.0;
pub const SPEED_PRESETS: [f32; 8] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0];

pub enum Command {
    Load(u64, Option<File>),
    Play(u64),
    Pause,
    Passage(Duration, Duration),
    Seek(Duration, bool),
    SetVolume(f32),
    SetSpeed(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackEnd {
    None,
    Chapter,
    Passage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub generation: u64,
    pub position: Duration,
    pub playing: bool,
    pub failed: bool,
    pub finished: TrackEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SleepMode {
    #[default]
    Off,
    Minutes(u16),
    EndOfChapter,
}

impl SleepMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Minutes(15),
            2 => Self::Minutes(30),
            3 => Self::Minutes(60),
            4 => Self::EndOfChapter,
            _ => Self::Off,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Minutes(15) => 1,
            Self::Minutes(30) => 2,
            Self::Minutes(60) => 3,
            Self::EndOfChapter => 4,
            Self::Minutes(_) => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackAction {
    None,
    SleepEndOfChapter,
    AutoNext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepTick {
    None,
    Expired { was_active: bool },
}

pub fn clamp_volume(value: f32) -> f32 {
    if !value.is_finite() {
        1.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Clamp playback speed to 0.5x..=3.0x and snap to 0.05 steps so rodio's
/// integer rational resampler stays far away from u32 overflow on standard rates.
pub fn clamp_speed(value: f32) -> f32 {
    if !value.is_finite() {
        return 1.0;
    }
    let clamped = value.clamp(MIN_SPEED, MAX_SPEED);
    ((clamped * 20.0).round() / 20.0).clamp(MIN_SPEED, MAX_SPEED)
}

pub fn format_speed(speed: f32) -> String {
    let s = clamp_speed(speed);
    let hundredths = (s * 100.0).round() as u32;
    if hundredths.is_multiple_of(100) {
        format!("{}×", hundredths / 100)
    } else if hundredths.is_multiple_of(10) {
        format!("{}.{}×", hundredths / 100, (hundredths % 100) / 10)
    } else {
        format!("{}.{:02}×", hundredths / 100, hundredths % 100)
    }
}

pub fn speed_preset_index(speed: f32) -> i32 {
    let s = clamp_speed(speed);
    SPEED_PRESETS
        .iter()
        .position(|&preset| (preset - s).abs() < 0.001)
        .map_or(-1, |i| i as i32)
}

/// Convert a target media timestamp into the argument expected by `rodio::Sink::try_seek`.
/// `Sink` applies `Speed::try_seek`, which multiplies the seek argument by `speed`.
pub fn sink_seek_position(media_pos: Duration, speed: f32) -> Duration {
    media_pos.div_f32(clamp_speed(speed))
}

/// Resolve the next chapter target `(chapter_idx, ui_chapter_index)` for auto-next.
pub fn next_chapter_target(
    filtered: &[usize],
    total_chapters: usize,
    current_chapter: usize,
) -> Option<(usize, i32)> {
    if total_chapters == 0 {
        return None;
    }
    if let Some(pos) = filtered.iter().position(|&c| c == current_chapter) {
        let next_pos = pos + 1;
        let chapter = *filtered.get(next_pos)?;
        return (chapter < total_chapters).then_some((chapter, next_pos as i32));
    }
    let next = current_chapter.checked_add(1)?;
    if next >= total_chapters {
        return None;
    }
    let ui_index = filtered
        .iter()
        .position(|&c| c == next)
        .map_or(-1, |i| i as i32);
    Some((next, ui_index))
}

#[derive(Debug)]
pub struct PlaybackState {
    volume: f32,
    muted: bool,
    speed: f32,
    auto_next: bool,
    sleep_mode: SleepMode,
    sleep_deadline: Option<Instant>,
    pending_auto_play: Option<u64>,
    stopped_generation: Option<u64>,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
            speed: 1.0,
            auto_next: false,
            sleep_mode: SleepMode::Off,
            sleep_deadline: None,
            pending_auto_play: None,
            stopped_generation: None,
        }
    }
}

impl PlaybackState {
    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn output_gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    pub fn set_volume(&mut self, value: f32) -> f32 {
        let clamped = clamp_volume(value);
        self.volume = clamped;
        if clamped > 0.0 {
            self.muted = false;
        }
        self.output_gain()
    }

    pub fn toggle_mute(&mut self) -> f32 {
        if self.muted || self.volume <= 0.001 {
            self.muted = false;
            if self.volume <= 0.001 {
                self.volume = 1.0;
            }
        } else {
            self.muted = true;
        }
        self.output_gain()
    }

    #[allow(dead_code)]
    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn set_speed(&mut self, value: f32) -> f32 {
        self.speed = clamp_speed(value);
        self.speed
    }

    #[allow(dead_code)]
    pub fn auto_next(&self) -> bool {
        self.auto_next
    }

    pub fn set_auto_next(&mut self, enabled: bool) {
        self.auto_next = enabled;
        if !enabled {
            self.pending_auto_play = None;
        }
    }

    #[allow(dead_code)]
    pub fn sleep_mode(&self) -> SleepMode {
        self.sleep_mode
    }

    pub fn set_sleep(&mut self, mode: SleepMode, now: Instant) {
        self.sleep_mode = mode;
        self.sleep_deadline = match mode {
            SleepMode::Minutes(mins) if mins > 0 => {
                Some(now + Duration::from_secs(u64::from(mins) * 60))
            }
            _ => None,
        };
    }

    pub fn clear_sleep(&mut self) {
        self.sleep_mode = SleepMode::Off;
        self.sleep_deadline = None;
    }

    pub fn sleep_remaining(&self, now: Instant) -> Option<Duration> {
        self.sleep_deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    pub fn tick_sleep(&mut self, now: Instant, is_playing: bool, generation: u64) -> SleepTick {
        let Some(deadline) = self.sleep_deadline else {
            return SleepTick::None;
        };
        if now < deadline {
            return SleepTick::None;
        }
        let was_active = is_playing || self.pending_auto_play.is_some();
        self.clear_sleep();
        self.pending_auto_play = None;
        self.stopped_generation = Some(generation);
        SleepTick::Expired { was_active }
    }

    pub fn on_reset(&mut self) {
        self.pending_auto_play = None;
        self.stopped_generation = None;
    }

    pub fn arm_auto_play(&mut self, generation: u64) {
        if self.auto_next {
            self.pending_auto_play = Some(generation);
        }
    }

    pub fn cancel_auto_play(&mut self) {
        self.pending_auto_play = None;
    }

    pub fn consume_pending_auto_play(&mut self, generation: u64) -> bool {
        self.pending_auto_play.take() == Some(generation)
    }

    pub fn can_auto_start(&self, generation: u64, allowed: bool, now: Instant) -> bool {
        self.auto_next
            && allowed
            && self.stopped_generation != Some(generation)
            && self.sleep_deadline.is_none_or(|deadline| now < deadline)
    }

    pub fn mark_user_pause(&mut self, generation: u64) {
        self.pending_auto_play = None;
        self.stopped_generation = Some(generation);
    }

    pub fn mark_user_play(&mut self) {
        self.pending_auto_play = None;
        self.stopped_generation = None;
    }

    pub fn on_track_end(
        &mut self,
        status: Status,
        current_generation: u64,
        can_advance: bool,
        now: Instant,
    ) -> TrackAction {
        if status.generation != current_generation || status.failed || status.playing {
            return TrackAction::None;
        }
        if status.finished != TrackEnd::Chapter {
            return TrackAction::None;
        }
        if self.stopped_generation == Some(current_generation) {
            return TrackAction::None;
        }
        if self.sleep_deadline.is_some_and(|deadline| now >= deadline) {
            return TrackAction::None;
        }
        if self.sleep_mode == SleepMode::EndOfChapter {
            self.clear_sleep();
            self.pending_auto_play = None;
            return TrackAction::SleepEndOfChapter;
        }
        if self.auto_next && can_advance {
            return TrackAction::AutoNext;
        }
        TrackAction::None
    }
}

fn effective_volume(volume: f32) -> f32 {
    if cfg!(test) {
        0.0
    } else {
        clamp_volume(volume)
    }
}

fn duration_to_ns(duration: Duration) -> u64 {
    duration.as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Tracks true decoded media time BEFORE `rodio::Sink`'s `Speed` filter so
/// elapsed time, waveform progress, and cue highlighting stay exact at 0.5x..3x
/// and across live speed changes.
struct MediaClock<S> {
    inner: S,
    position_ns: Arc<AtomicU64>,
    base_ns: u64,
    frames_in_span: u64,
    channel_idx: ChannelCount,
    rate: SampleRate,
    channels: ChannelCount,
}

impl<S: Source> MediaClock<S> {
    fn new(inner: S, start: Duration, position_ns: Arc<AtomicU64>) -> Self {
        let rate = inner.sample_rate().max(1);
        let channels = inner.channels().max(1);
        let base_ns = duration_to_ns(start);
        position_ns.store(base_ns, Ordering::Relaxed);
        Self {
            inner,
            position_ns,
            base_ns,
            frames_in_span: 0,
            channel_idx: 0,
            rate,
            channels,
        }
    }

    fn current_ns(&self) -> u64 {
        let elapsed = (u128::from(self.frames_in_span) * 1_000_000_000) / u128::from(self.rate);
        self.base_ns
            .saturating_add(elapsed.min(u128::from(u64::MAX)) as u64)
    }
}

impl<S: Source> Iterator for MediaClock<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Self::Item> {
        let Some(sample) = self.inner.next() else {
            self.position_ns.store(self.current_ns(), Ordering::Relaxed);
            return None;
        };
        let rate = self.inner.sample_rate().max(1);
        let channels = self.inner.channels().max(1);
        if rate != self.rate || channels != self.channels {
            self.base_ns = self.current_ns();
            self.frames_in_span = 0;
            self.channel_idx = 0;
            self.rate = rate;
            self.channels = channels;
        }
        self.channel_idx += 1;
        if self.channel_idx >= self.channels {
            self.channel_idx = 0;
            self.frames_in_span += 1;
            self.position_ns.store(self.current_ns(), Ordering::Relaxed);
        }
        Some(sample)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for MediaClock<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> std::result::Result<(), SeekError> {
        let result = self.inner.try_seek(pos);
        if result.is_ok() {
            self.base_ns = duration_to_ns(pos);
            self.frames_in_span = 0;
            self.channel_idx = 0;
            self.rate = self.inner.sample_rate().max(1);
            self.channels = self.inner.channels().max(1);
            self.position_ns.store(self.base_ns, Ordering::Relaxed);
        }
        result
    }
}

struct Output {
    sink: Sink,
    position_ns: Arc<AtomicU64>,
    _stream: OutputStream,
}

impl Output {
    fn start(
        file: &mut File,
        from: Duration,
        end: Option<Duration>,
        volume: f32,
        speed: f32,
    ) -> Result<Self> {
        file.rewind()?;
        let mut decoder = Decoder::try_from(file.try_clone()?)?;
        let mut stream = OutputStreamBuilder::open_default_stream()?;
        stream.log_on_drop(false);
        let sink = Sink::connect_new(stream.mixer());
        sink.set_volume(effective_volume(volume));
        sink.set_speed(clamp_speed(speed));
        sink.pause();
        let position_ns = Arc::new(AtomicU64::new(duration_to_ns(from)));
        // Limit the decoded source in media time, independent of playback speed or UI ticks.
        if let Some(until) = end {
            decoder.try_seek(from).map_err(|e| anyhow::anyhow!("{e}"))?;
            let source = MediaClock::new(
                decoder.take_duration(until.saturating_sub(from)),
                from,
                position_ns.clone(),
            );
            sink.append(source);
        } else {
            if !from.is_zero() {
                decoder.try_seek(from).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            let source = MediaClock::new(decoder, from, position_ns.clone());
            sink.append(source);
        }
        sink.play();
        Ok(Self {
            sink,
            position_ns,
            _stream: stream,
        })
    }

    fn position(&self) -> Duration {
        Duration::from_nanos(self.position_ns.load(Ordering::Relaxed))
    }

    fn seek(&self, media_pos: Duration, speed: f32) -> bool {
        self.sink
            .try_seek(sink_seek_position(media_pos, speed))
            .is_ok()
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
        let mut volume = 1.0f32;
        let mut speed = 1.0f32;
        loop {
            let cmd = if playing {
                commands.recv_timeout(Duration::from_millis(50))
            } else {
                commands
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            };
            let mut failed = false;
            let mut finished = TrackEnd::None;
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
                Ok(Command::Play(id)) => {
                    if id == generation && track.is_some() {
                        if output.as_ref().is_some_and(|out| out.sink.empty()) {
                            output = None;
                            position = Duration::ZERO;
                            end = None;
                        }
                        playing = true;
                    }
                }
                Ok(Command::Pause) => {
                    if let Some(out) = &output
                        && !out.sink.empty()
                    {
                        position = out.position();
                    }
                    playing = false;
                }
                Ok(Command::Passage(start, until)) => {
                    output = None;
                    position = start;
                    end = Some(until);
                    playing = track.is_some();
                }
                Ok(Command::Seek(pos, play)) => {
                    if end.take().is_some() || output.as_ref().is_some_and(|out| out.sink.empty()) {
                        output = None;
                    }
                    position = pos;
                    if track.is_some() {
                        playing |= play;
                    } else {
                        playing = false;
                    }
                    if let Some(out) = &output {
                        failed = !out.seek(pos, speed);
                    }
                }
                Ok(Command::SetVolume(value)) => {
                    volume = clamp_volume(value);
                    if let Some(out) = &output {
                        out.sink.set_volume(effective_volume(volume));
                        if !out.sink.empty() {
                            position = out.position();
                        }
                    }
                }
                Ok(Command::SetSpeed(value)) => {
                    speed = clamp_speed(value);
                    if let Some(out) = &output {
                        out.sink.set_speed(speed);
                        if !out.sink.empty() {
                            position = out.position();
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(out) = &output {
                        if out.sink.empty() {
                            playing = false;
                            if let Some(until) = end.take() {
                                position = until;
                                finished = TrackEnd::Passage;
                            } else {
                                position = Duration::ZERO;
                                finished = TrackEnd::Chapter;
                            }
                            output = None;
                        } else {
                            position = out.position();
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
                    .and_then(|file| Output::start(file, position, end, volume, speed).ok());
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
                    finished,
                })
                .is_err()
            {
                break;
            }
        }
    });
    (send, receive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reader_core::{Cue, Timeline};
    use rodio::buffer::SamplesBuffer;

    #[test]
    fn volume_and_mute_preserve_gain_and_test_sink_stays_silent() {
        let mut state = PlaybackState::default();
        assert_eq!(state.volume(), 1.0);
        assert!(!state.muted());
        assert_eq!(state.output_gain(), 1.0);
        assert_eq!(effective_volume(1.0), 0.0);

        assert_eq!(state.set_volume(0.65), 0.65);
        assert_eq!(state.toggle_mute(), 0.0);
        assert!(state.muted());
        assert_eq!(state.volume(), 0.65);

        assert_eq!(state.toggle_mute(), 0.65);
        assert!(!state.muted());

        assert_eq!(state.set_volume(-5.0), 0.0);
        assert_eq!(state.volume(), 0.0);
        // Unmuting from 0 restores full audible level.
        assert_eq!(state.toggle_mute(), 1.0);
        assert_eq!(state.volume(), 1.0);
        assert!(!state.muted());

        assert_eq!(state.toggle_mute(), 0.0);
        assert_eq!(state.set_volume(0.35), 0.35);
        assert!(!state.muted());

        assert_eq!(clamp_volume(f32::NAN), 1.0);
        assert_eq!(clamp_volume(4.0), 1.0);
    }

    #[test]
    fn speed_clamps_snaps_and_formats_across_range() {
        assert_eq!(clamp_speed(0.1), 0.5);
        assert_eq!(clamp_speed(5.0), 3.0);
        assert_eq!(clamp_speed(f32::NAN), 1.0);
        assert_eq!(clamp_speed(f32::INFINITY), 1.0);
        assert_eq!(clamp_speed(1.26), 1.25);

        assert_eq!(format_speed(0.5), "0.5×");
        assert_eq!(format_speed(0.75), "0.75×");
        assert_eq!(format_speed(1.0), "1×");
        assert_eq!(format_speed(1.25), "1.25×");
        assert_eq!(format_speed(1.5), "1.5×");
        assert_eq!(format_speed(2.0), "2×");
        assert_eq!(format_speed(2.5), "2.5×");
        assert_eq!(format_speed(3.0), "3×");

        for (index, &preset) in SPEED_PRESETS.iter().enumerate() {
            assert_eq!(speed_preset_index(preset), index as i32);
        }
        assert_eq!(speed_preset_index(1.75), -1);

        let mut state = PlaybackState::default();
        assert_eq!(state.set_speed(2.5), 2.5);
        assert_eq!(state.speed(), 2.5);
        assert_eq!(state.set_speed(0.2), 0.5);
        assert_eq!(state.speed(), 0.5);
    }

    #[test]
    fn media_clock_and_seek_stay_aligned_with_timeline_across_speeds() {
        let rate = 1_000;
        let channels = 2;
        let total_frames = 4_000u64;
        let timeline = Timeline::new(
            rate,
            total_frames,
            vec![
                Cue {
                    span: 10,
                    start: 0,
                    end: 1_500,
                },
                Cue {
                    span: 20,
                    start: 2_000,
                    end: 3_500,
                },
            ],
        )
        .unwrap();

        for speed in [0.5f32, 0.75, 1.0, 1.5, 2.0, 3.0] {
            let samples = vec![0.25f32; total_frames as usize * channels as usize];
            let buffer = SamplesBuffer::new(channels, rate, samples);
            let shared = Arc::new(AtomicU64::new(0));
            let mut source = MediaClock::new(buffer, Duration::ZERO, shared.clone()).speed(speed);

            // Advance 1,000 stereo media frames (= 1.0 s of media regardless of playback speed).
            for _ in 0..(1_000 * channels as usize) {
                assert!(source.next().is_some());
            }
            let pos = Duration::from_nanos(shared.load(Ordering::Relaxed));
            assert_eq!(pos, Duration::from_secs(1));
            assert_eq!(timeline.active(pos), Some(10));
            let fraction = pos.as_secs_f32() / timeline.duration().as_secs_f32();
            assert!((fraction - 0.25).abs() < 0.001, "speed={speed}");

            // Change speed live mid-stream; media clock must continue monotonically without jumping.
            source.set_factor(if speed < 1.5 { 2.5 } else { 0.5 });
            for _ in 0..(1_500 * channels as usize) {
                assert!(source.next().is_some());
            }
            let mid = Duration::from_nanos(shared.load(Ordering::Relaxed));
            assert_eq!(mid, Duration::from_millis(2_500));
            assert_eq!(timeline.active(mid), Some(20));

            // Seeking through Speed with sink_seek_position lands on the exact media cue.
            let active_speed = if speed < 1.5 { 2.5 } else { 0.5 };
            let target = Duration::from_millis(3_000);
            source
                .try_seek(sink_seek_position(target, active_speed))
                .unwrap();
            let after_seek = Duration::from_nanos(shared.load(Ordering::Relaxed));
            assert!(
                after_seek.abs_diff(target) <= Duration::from_millis(2),
                "speed={active_speed} got={after_seek:?}"
            );
            assert_eq!(timeline.active(after_seek), Some(20));
        }
    }

    #[test]
    fn passage_take_duration_ends_at_media_bound_regardless_of_speed() {
        let rate = 1_000;
        let samples = vec![0.1f32; 5_000];
        for speed in [0.5f32, 2.0, 3.0] {
            let mut buffer = SamplesBuffer::new(1, rate, samples.clone());
            let from = Duration::from_secs(1);
            let until = Duration::from_millis(2_500);
            buffer.try_seek(from).unwrap();
            let shared = Arc::new(AtomicU64::new(0));
            let mut source = MediaClock::new(
                buffer.take_duration(until.saturating_sub(from)),
                from,
                shared.clone(),
            )
            .speed(speed);
            let count = source.by_ref().count();
            assert!(
                (1_495..=1_505).contains(&count),
                "speed={speed} count={count}"
            );
            let ended = Duration::from_nanos(shared.load(Ordering::Relaxed));
            assert!(ended.abs_diff(until) <= Duration::from_millis(5));
        }
    }

    #[test]
    fn sleep_timer_minutes_and_end_of_chapter_respect_generation_and_passage() {
        let now = Instant::now();
        let mut state = PlaybackState::default();
        state.set_auto_next(true);

        // 15 / 30 / 60 minute deadlines
        for (idx, mins) in [(1, 15u64), (2, 30), (3, 60)] {
            let mode = SleepMode::from_index(idx);
            assert_eq!(mode.index(), idx);
            state.set_sleep(mode, now);
            assert_eq!(
                state.sleep_remaining(now),
                Some(Duration::from_secs(mins * 60))
            );
            assert_eq!(
                state.tick_sleep(now + Duration::from_secs(mins * 60 - 1), true, 4),
                SleepTick::None
            );
            state.arm_auto_play(4);
            assert_eq!(
                state.tick_sleep(now + Duration::from_secs(mins * 60), true, 4),
                SleepTick::Expired { was_active: true }
            );
            assert_eq!(state.sleep_mode(), SleepMode::Off);
            assert!(!state.consume_pending_auto_play(4));
            // Expiry blocks any simultaneous chapter end on the same generation.
            let ended = Status {
                generation: 4,
                position: Duration::ZERO,
                playing: false,
                failed: false,
                finished: TrackEnd::Chapter,
            };
            assert_eq!(state.on_track_end(ended, 4, true, now), TrackAction::None);
            state.on_reset();
        }

        // End of chapter: ignores single-passage end and stale generations, overrides auto-next.
        state.set_sleep(SleepMode::EndOfChapter, now);
        assert_eq!(SleepMode::from_index(4), SleepMode::EndOfChapter);
        let passage_end = Status {
            generation: 7,
            position: Duration::from_secs(5),
            playing: false,
            failed: false,
            finished: TrackEnd::Passage,
        };
        assert_eq!(
            state.on_track_end(passage_end, 7, true, now),
            TrackAction::None
        );
        assert_eq!(state.sleep_mode(), SleepMode::EndOfChapter);

        let stale_chapter = Status {
            generation: 6,
            position: Duration::ZERO,
            playing: false,
            failed: false,
            finished: TrackEnd::Chapter,
        };
        assert_eq!(
            state.on_track_end(stale_chapter, 7, true, now),
            TrackAction::None
        );
        assert_eq!(state.sleep_mode(), SleepMode::EndOfChapter);

        let current_chapter = Status {
            generation: 7,
            position: Duration::ZERO,
            playing: false,
            failed: false,
            finished: TrackEnd::Chapter,
        };
        assert_eq!(
            state.on_track_end(current_chapter, 7, true, now),
            TrackAction::SleepEndOfChapter
        );
        assert_eq!(state.sleep_mode(), SleepMode::Off);
    }

    #[test]
    fn auto_next_respects_toggle_generation_pause_passage_and_missing_audio() {
        let now = Instant::now();
        let mut state = PlaybackState::default();
        let chapter_done = |generation| Status {
            generation,
            position: Duration::ZERO,
            playing: false,
            failed: false,
            finished: TrackEnd::Chapter,
        };

        // Disabled by default.
        assert_eq!(
            state.on_track_end(chapter_done(1), 1, true, now),
            TrackAction::None
        );

        state.set_auto_next(true);
        // Never fires for single-passage preview.
        let passage_done = Status {
            generation: 1,
            position: Duration::from_secs(3),
            playing: false,
            failed: false,
            finished: TrackEnd::Passage,
        };
        assert_eq!(
            state.on_track_end(passage_done, 1, true, now),
            TrackAction::None
        );

        // Never fires on stale generation or failure or blocked state.
        assert_eq!(
            state.on_track_end(chapter_done(1), 2, true, now),
            TrackAction::None
        );
        assert_eq!(
            state.on_track_end(
                Status {
                    failed: true,
                    ..chapter_done(2)
                },
                2,
                true,
                now
            ),
            TrackAction::None
        );
        assert_eq!(
            state.on_track_end(chapter_done(2), 2, false, now),
            TrackAction::None
        );

        // Fires when enabled on active generation.
        assert_eq!(
            state.on_track_end(chapter_done(2), 2, true, now),
            TrackAction::AutoNext
        );

        // User pause on generation blocks queued chapter-end advance.
        state.mark_user_pause(2);
        assert_eq!(
            state.on_track_end(chapter_done(2), 2, true, now),
            TrackAction::None
        );

        // Pending auto-play honors reset, generation match, and toggle-off.
        state.on_reset();
        state.arm_auto_play(3);
        assert!(!state.consume_pending_auto_play(2));
        state.arm_auto_play(3);
        state.set_auto_next(false);
        assert!(!state.consume_pending_auto_play(3));

        state.set_auto_next(true);
        state.arm_auto_play(4);
        assert!(state.consume_pending_auto_play(4));
        assert!(state.can_auto_start(4, true, now));
        // Consumed once; missing audio or second check will never re-trigger.
        assert!(!state.consume_pending_auto_play(4));
    }

    #[test]
    fn next_chapter_target_handles_filtered_and_last_chapters() {
        assert_eq!(next_chapter_target(&[0, 1, 2], 3, 0), Some((1, 1)));
        assert_eq!(next_chapter_target(&[0, 1, 2], 3, 2), None);
        assert_eq!(next_chapter_target(&[1, 4], 5, 1), Some((4, 1)));
        assert_eq!(next_chapter_target(&[1, 4], 5, 4), None);
        // Current chapter filtered out of search falls back to book order.
        assert_eq!(next_chapter_target(&[4], 5, 2), Some((3, -1)));
        assert_eq!(next_chapter_target(&[4], 5, 3), Some((4, 0)));
        assert_eq!(next_chapter_target(&[], 0, 0), None);
    }

    #[test]
    fn worker_thread_handles_missing_audio_and_stale_play_generation() {
        let (tx, rx) = spawn();
        tx.send(Command::Load(5, None)).unwrap();
        let loaded = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(loaded.generation, 5);
        assert!(!loaded.playing && !loaded.failed && loaded.finished == TrackEnd::None);

        // A stale play and a play with no audio are both ignored.
        tx.send(Command::Play(4)).unwrap();
        let after_stale = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(after_stale.generation, 5);
        assert!(!after_stale.playing && !after_stale.failed);

        tx.send(Command::Play(5)).unwrap();
        let after_toggle = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!after_toggle.playing && !after_toggle.failed);

        tx.send(Command::SetVolume(0.5)).unwrap();
        let _ = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        tx.send(Command::SetSpeed(2.0)).unwrap();
        let _ = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        tx.send(Command::Pause).unwrap();
        let paused = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!paused.playing && paused.finished == TrackEnd::None);
    }
}
