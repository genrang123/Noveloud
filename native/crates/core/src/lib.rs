//! Units shared by the SQLite reader and the native player.
use std::time::Duration;

/// Python string offsets count Unicode code points, not UTF-8 bytes.
pub struct Source<'a> {
    text: &'a str,
    offsets: Vec<usize>,
}

impl<'a> Source<'a> {
    pub fn new(text: &'a str) -> Self {
        let mut offsets: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
        offsets.push(text.len());
        Self { text, offsets }
    }

    pub fn range(&self, start: usize, end: usize) -> Option<&'a str> {
        self.text
            .get(*self.offsets.get(start)?..*self.offsets.get(end)?)
    }

    pub fn characters(&self) -> usize {
        self.offsets.len() - 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cue {
    pub span: i64,
    pub start: u64,
    pub end: u64,
}

#[derive(Debug)]
pub struct Timeline {
    rate: u32,
    frames: u64,
    pub cues: Vec<Cue>,
}

impl Timeline {
    pub fn new(rate: u32, frames: u64, cues: Vec<Cue>) -> Option<Self> {
        if rate == 0
            || frames == 0
            || frames > i64::MAX as u64
            || cues.iter().any(|c| c.start >= c.end || c.end > frames)
            || cues.windows(2).any(|w| w[0].end > w[1].start)
        {
            return None;
        }
        Some(Self { rate, frames, cues })
    }

    pub fn time(&self, frame: u64) -> Duration {
        let rate = u64::from(self.rate);
        // Round up to ensure that seeking to a cue lands inside it.
        Duration::new(
            frame / rate,
            ((frame % rate) * 1_000_000_000).div_ceil(rate) as u32,
        )
    }

    pub fn duration(&self) -> Duration {
        self.time(self.frames)
    }

    /// One passage may produce several consecutive clips. Never cross a
    /// different passage even if a later cue repeats this ID.
    pub fn passage(&self, span: i64) -> Option<(Duration, Duration)> {
        let mut cues = self
            .cues
            .iter()
            .skip_while(|c| c.span != span)
            .take_while(|c| c.span == span);
        let first = cues.next()?;
        Some((
            self.time(first.start),
            self.time(cues.last().unwrap_or(first).end),
        ))
    }

    pub fn active(&self, position: Duration) -> Option<i64> {
        let frame =
            u64::try_from(position.as_nanos() * u128::from(self.rate) / 1_000_000_000).ok()?;
        let i = self.cues.partition_point(|c| c.end <= frame);
        self.cues
            .get(i)
            .filter(|c| c.start <= frame)
            .map(|c| c.span)
    }
}

/// Peak pooling keeps short transients visible even in a narrow player.
pub fn waveform(peaks: &[u8], width: usize) -> Vec<i32> {
    if peaks.is_empty() || width == 0 {
        return vec![];
    }
    (0..width)
        .map(|n| {
            let start = n * peaks.len() / width;
            let end = ((n + 1) * peaks.len()).div_ceil(width);
            i32::from(*peaks[start..end].iter().max().unwrap_or(&0))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_offsets_are_not_bytes_or_graphemes() {
        let source = Source::new("a\u{309} 🌊海\n");
        assert_eq!(source.range(0, 2), Some("a\u{309}"));
        assert_eq!(source.range(3, 6), Some("🌊海\n"));
        assert_eq!(source.range(4, 1), None);
        assert_eq!(source.range(0, 7), None);
    }
    #[test]
    fn passage_stops_at_the_last_consecutive_clip() {
        let cue = |span, start| Cue {
            span,
            start,
            end: start + 15,
        };
        let t = Timeline::new(
            1000,
            100,
            vec![cue(1, 0), cue(1, 25), cue(2, 50), cue(1, 75)],
        )
        .unwrap();
        assert_eq!(
            t.passage(1),
            Some((Duration::ZERO, Duration::from_millis(40)))
        );
        assert_eq!(t.passage(3), None);
    }
    #[test]
    fn gaps_and_end_are_silent() {
        let a = Cue {
            span: 7,
            start: 1,
            end: 24_000,
        };
        let b = Cue {
            span: 9,
            start: 36_000,
            end: 48_000,
        };
        let t = Timeline::new(24_000, 48_000, vec![a, b]).unwrap();
        assert_eq!(t.active(Duration::ZERO), None);
        assert_eq!(t.active(t.time(1)), Some(7));
        assert_eq!(t.active(Duration::from_secs(1)), None);
        assert_eq!(t.active(Duration::from_millis(1500)), Some(9));
        assert_eq!(t.active(t.duration()), None);
        assert!(Timeline::new(0, 48_000, vec![a]).is_none());
        assert!(Timeline::new(24_000, 48_000, vec![b, a]).is_none());
    }
    #[test]
    fn peak_bins_preserve_maximum() {
        assert_eq!(waveform(&[0, 2, 254, 1], 2), [2, 254]);
        assert_eq!(waveform(&[24], 3), [24; 3]);
        assert!(waveform(&[], 10).is_empty());
    }
}
