//! Offline, provider-independent forecast for a fresh run of the selected phases.
//! Keep only aggregate counts. No credentials, journal, or generated text are needed.
use crate::{Result, StartMode, prescan};
use reader_script::{
    analysis::SegmentType,
    prompt::{self, Schema},
    segmentation, translation,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct BookStats {
    chapters: u64,
    titles: u64,
    source: u64,
    bytes: u64,
    sentences: u64,
    batches: u64,
    previous: u64,
    following: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estimate {
    pub input: u64,
    pub output: u64,
}

// Approximate subword density per Unicode scalar. In particular, UTF-8 byte
// length alone substantially undercounts short CJK passages on some models.
fn tokens(s: &str) -> u64 {
    s.chars()
        .map(|c| match c {
            '\u{3000}'..='\u{9fff}' | '\u{20000}'..='\u{323af}' => 100u64,
            '\u{ac00}'..='\u{d7af}' | '\u{0900}'..='\u{097f}' | '\u{0e00}'..='\u{0e7f}' => 80,
            c if c.is_ascii_punctuation() => 48,
            c if c.is_ascii() => 24,
            c if c.is_alphabetic() => 55,
            _ => 100,
        })
        .sum::<u64>()
        .div_ceil(100)
}

// Relative output length for equivalent prose. This is a planning heuristic,
// independent of the locale used to display the estimate.
fn density(language: &str) -> u64 {
    match language {
        "zh" => 90,
        "vi" | "ko" | "ru" | "th" => 145,
        "hi" => 175,
        "ja" | "fr" | "de" | "it" | "es" | "pt" | "id" => 120,
        _ => 100,
    }
}

impl BookStats {
    pub fn add_chapter(&mut self, title: &str, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let chunks = segmentation::plan(text, &[])?;
        self.chapters += 1;
        self.titles += tokens(title);
        self.source += tokens(text);
        self.bytes += (text.len() + title.len() + 40) as u64;
        for chunk in chunks {
            // Actual speaker boundaries are unknown until the model replies.
            // Use one passage per source sentence with the production batch planner.
            let passages: Vec<_> = chunk
                .sentences
                .iter()
                .map(|s| translation::Passage {
                    text: &s.text,
                    segment_type: SegmentType::Narration,
                })
                .collect();
            self.sentences += passages.len() as u64;
            for range in translation::plan_batches(&passages) {
                self.batches += 1;
                let (before, after) =
                    translation::source_context(&passages[..range.start], &passages[range.end..]);
                self.previous += tokens(&before);
                self.following += after.into_iter().map(tokens).sum::<u64>();
            }
        }
        Ok(())
    }

    pub fn estimate(
        &self,
        source: &str,
        target: &str,
        mode: StartMode,
        analysis_only: bool,
    ) -> Estimate {
        let mut cost = Estimate::default();
        if self.chapters == 0 {
            return cost;
        }
        // Count real instructions and JSON schemas in both schema delivery modes.
        // The remaining constants approximate compact JSON fields and response rows.
        if matches!(mode, StartMode::Continue | StartMode::All) {
            let scan = prescan::partition_prompt(target, &[], &Default::default());
            let overhead = scan.instruction.len()
                + scan.schema.to_string().len()
                + scan.payload.to_string().len();
            let partitions = self.bytes.div_ceil(
                prescan::MAX_PRESCAN_CONTEXT_BYTES
                    .saturating_sub(overhead)
                    .max(1) as u64,
            );
            cost.input += self.source
                + self.titles
                + 14 * self.chapters
                + partitions
                    * (tokens(&scan.instruction)
                        + tokens(&scan.schema.to_string())
                        + tokens(&scan.payload.to_string()));
            // POV entries and an allowance for named characters and evidence.
            cost.output += 32 * self.chapters + 100 * partitions + self.source / 40;
        }
        if mode != StartMode::Translate {
            let instruction = prompt::analysis_instruction() + prompt::COVERAGE_INSTRUCTION;
            let fixed = tokens(&instruction) + tokens(&Schema::AnalysisFixedPov.json().to_string());
            cost.input +=
                self.source + self.titles + 5 * self.sentences + (fixed + 160) * self.chapters;
            cost.output += 52 * self.sentences + 40 * self.chapters;
        }
        if !analysis_only && source != target {
            let instruction = prompt::batch_instruction(target)
                .unwrap_or_else(|_| prompt::BATCH_INSTRUCTION.into());
            let fixed = tokens(&instruction) + tokens(&Schema::Translation.json().to_string());
            let translated = |n: u64| (n * density(target)).div_ceil(density(source));
            cost.input += self.source
                + self.previous
                + self.following
                + translated(self.previous)
                + 27 * self.sentences
                + (fixed + 130 + self.titles / self.chapters) * self.batches;
            cost.output += translated(self.source) + 9 * self.sentences + 5 * self.batches;
        }
        cost
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn estimates_follow_selected_phases_and_book_scope() -> Result<()> {
        let mut book = BookStats::default();
        book.add_chapter("Empty", " \n")?;
        assert_eq!(
            book.estimate("en", "vi", StartMode::Continue, false),
            Estimate::default()
        );
        book.add_chapter("One", &"A lantern appeared in the mist. ".repeat(110))?;
        assert!(book.batches > 1 && book.previous > 0 && book.following > 0);
        let full = book.estimate("en", "vi", StartMode::Continue, false);
        let script = book.estimate("en", "vi", StartMode::Continue, true);
        assert_eq!(script, book.estimate("en", "en", StartMode::All, false));
        let translation = book.estimate("en", "vi", StartMode::Translate, false);
        assert_eq!(full.input, script.input + translation.input);
        assert_eq!(full.output, script.output + translation.output);
        assert!(full.input > book.estimate("en", "vi", StartMode::Analyze, false).input);
        assert!(full.output > book.estimate("en", "zh", StartMode::Continue, false).output);
        book.add_chapter("二", "夜が明けた。空が青い。")?;
        let series = book.estimate("en", "vi", StartMode::Continue, false);
        assert!(series.input > full.input && series.output > full.output);
        Ok(())
    }
}
