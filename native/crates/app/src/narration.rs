//! Interpret opted-in narration markup before splitting for worker limits.
//! Offsets refer to the rendered edition in memory, never to the source database.
use anyhow::{Context, Result, ensure};

#[derive(Debug, PartialEq)]
pub(super) struct Phrase<'a> {
    pub row: usize,
    pub text: &'a str,
    pub voice: Option<&'a str>,
    pub emotion: Option<&'static str>,
    pub silence: u32,
}

pub(super) struct Part<'a> {
    pub row: usize,
    pub text: &'a str,
    pub voice: Option<&'a str>,
    pub emotion: Option<&'static str>,
    pub silence: u32,
    pub gap: u32,
}

pub(super) struct DraftRow<'a> {
    pub source: &'a str,
    pub role: &'a str,
    pub voice_role: &'a str,
    pub pauses: &'a [(usize, String)],
}

/// The chapter editor exposes a minimum. The book creation form instead
/// specifies the pause between paragraphs, which must not split a sentence.
#[derive(Clone, Copy)]
pub(super) enum Pauses {
    Minimum(u32),
    Paragraph(u32),
}

fn book_gap(
    paragraph_ms: u32,
    paragraph: bool,
    speaker_change: bool,
    sentence: bool,
    before: &str,
    level: Option<&str>,
) -> u32 {
    let text = before.trim_end_matches(['”', '’', '»', '」', '』', '）', ')', ']', '"', '\'']);
    let clause = text.ends_with([',', '，', ';', '；', ':', '：', '、']);
    let automatic = if paragraph {
        paragraph_ms
    } else if clause || text.ends_with('…') || text.ends_with("...") {
        160
    } else if speaker_change {
        320
    } else if sentence {
        280
    } else {
        // A worker size limit or a new database row is not a pause.
        0
    };
    match level {
        Some("shorter") => automatic.saturating_sub(180),
        Some("longer") => automatic.saturating_add(250).min(1000),
        _ => automatic,
    }
}

/// Translate the text boundaries into gaps before invoking a worker. SML can
/// split a row into several phrases. Offsets remain relative to the full row.
pub(super) fn parts<'a>(
    script: &'a str,
    ends: &[usize],
    rows: &[reader_storage::Row],
    markup: bool,
    pauses: Pauses,
) -> Result<Vec<Part<'a>>> {
    let view: Vec<DraftRow<'_>> = rows
        .iter()
        .map(|r| DraftRow {
            source: &r.source,
            role: &r.role,
            voice_role: r.voice_role(),
            pauses: &r.pauses,
        })
        .collect();
    parts_for_rows(script, ends, &view, markup, pauses)
}

pub(super) fn parts_for_rows<'a>(
    script: &'a str,
    ends: &[usize],
    rows: &[DraftRow<'_>],
    markup: bool,
    pauses: Pauses,
) -> Result<Vec<Part<'a>>> {
    use reader_script::reading::{has_paragraph_break, pause_target, reading_breaks, speech_parts};
    let role = |i: usize| {
        let r = &rows[i];
        if r.role == "narrator" || r.role.is_empty() {
            "narrator"
        } else if r.voice_role.is_empty() {
            r.role
        } else {
            r.voice_role
        }
    };
    let mut result = Vec::<Part>::new();
    let mut previous_end = 0;
    let mut previous_level = None;
    let mut previous_sentence = false;
    let mut cursor = 0;
    let mut offset = 0;
    let mut phrases = phrases(script, ends, markup)?.into_iter().peekable();
    while let Some(phrase) = phrases.next() {
        let i = phrase.row;
        let start = phrase.text.as_ptr() as usize - script.as_ptr() as usize;
        let row_start = if i == 0 { 0 } else { ends[i - 1] };
        if cursor <= row_start {
            cursor = row_start;
            offset = 0;
        }
        offset += script[cursor..start].chars().count();
        cursor = start;
        let breaks = reading_breaks(phrase.text);
        let count = result.len();
        for (_, end, raw) in speech_parts(phrase.text) {
            let text = raw.trim();
            let head = text.as_ptr() as usize - script.as_ptr() as usize;
            let new_phrase = count == result.len();
            if let Some(prev) = result.last_mut() {
                let paragraph = has_paragraph_break(&script[previous_end..head])
                    || (prev.row != i && {
                        let before = rows[prev.row].source;
                        let after = rows[i].source;
                        let mut space = before[before.trim_end().len()..].to_owned();
                        for skipped in &rows[prev.row + 1..i] {
                            space.push_str(skipped.source);
                        }
                        space.push_str(&after[..after.len() - after.trim_start().len()]);
                        has_paragraph_break(&space)
                    });
                prev.gap = match pauses {
                    Pauses::Paragraph(_) if prev.silence > 0 => 0,
                    Pauses::Paragraph(ms) => book_gap(
                        ms,
                        paragraph,
                        role(prev.row) != role(i) || prev.voice != phrase.voice,
                        previous_sentence,
                        prev.text,
                        previous_level,
                    ),
                    Pauses::Minimum(ms) if prev.silence > 0 => ms,
                    Pauses::Minimum(ms) => {
                        let target = pause_target(
                            prev.text,
                            text,
                            paragraph,
                            role(prev.row),
                            role(i),
                            previous_level,
                            previous_sentence,
                        );
                        if prev.row != i || target > 0 || new_phrase {
                            ms.max(target)
                        } else {
                            0
                        }
                    }
                };
            }
            previous_end = head + text.len();
            previous_sentence = breaks.contains(&end);
            previous_level = rows[i]
                .pauses
                .iter()
                .find(|p| p.0 == offset + end)
                .map(|p| p.1.as_str());
            result.push(Part {
                row: i,
                text,
                voice: phrase.voice,
                emotion: phrase.emotion,
                silence: 0,
                gap: 0,
            });
        }
        if result.len() > count {
            let last = result.last_mut().unwrap();
            last.silence = phrase.silence;
            if !rows[i].pauses.is_empty() && phrases.peek().is_none_or(|next| next.row != i) {
                let end = script[row_start..ends[i]].trim_end().chars().count();
                if let Some(hint) = rows[i].pauses.iter().find(|p| p.0 == end) {
                    previous_level = Some(hint.1.as_str());
                }
            }
        }
    }
    Ok(result)
}

fn milliseconds(raw: &str) -> Result<u32> {
    let (whole, part) = raw.split_once('.').unwrap_or((raw, ""));
    ensure!(
        !whole.is_empty()
            && whole.len() <= 2
            && part.len() <= 3
            && whole
                .bytes()
                .chain(part.bytes())
                .all(|b| b.is_ascii_digit()),
        "[pause:0.001–30]"
    );
    let ms = whole.parse::<u32>()? * 1000 + format!("{part:0<3}").parse::<u32>()?;
    ensure!((1..=30_000).contains(&ms), "Pause must be 0.001–30 seconds");
    Ok(ms)
}

/// Parse tags across arbitrary Reader row breaks. Other bracketed prose stays literal.
pub(super) fn phrases<'a>(text: &'a str, ends: &[usize], markup: bool) -> Result<Vec<Phrase<'a>>> {
    let mut result: Vec<Phrase<'a>> = Vec::new();
    let mut pos = 0;
    let mut row = 0;
    let mut voice = None;
    let mut emotion = None;
    let mut search = 0;
    let mut total = 0u64;
    loop {
        let mut tag = None;
        while markup && let Some(offset) = text[search..].find('[') {
            let start = search + offset;
            search = start + 1;
            let after = &text[search..];
            if ![
                "break]",
                "pause]",
                "pause:",
                "voice:",
                "/voice]",
                "emotion:",
                "/emotion]",
            ]
            .iter()
            .any(|prefix| after.starts_with(prefix))
            {
                continue;
            }
            let length = after.find(']').context("Unclosed speech tag")?;
            ensure!(length <= 180, "Speech tag too long");
            tag = Some((start, &after[..length]));
            search += length + 1;
            break;
        }
        let stop = tag.map_or(text.len(), |(i, _)| i);
        while pos < stop {
            while ends.get(row).is_some_and(|&end| end <= pos) {
                row += 1;
            }
            let next = stop.min(*ends.get(row).context("Missing passage boundary")?);
            let piece = &text[pos..next];
            if piece.chars().any(char::is_alphanumeric) {
                result.push(Phrase {
                    row,
                    text: piece,
                    voice,
                    emotion,
                    silence: 0,
                });
            }
            pos = next;
        }
        let Some((_, name)) = tag else { break };
        pos = search;
        if let Some(id) = name.strip_prefix("voice:") {
            let id = id.trim();
            ensure!(
                voice.is_none()
                    && !id.is_empty()
                    && !id.contains(['/', '\\', ':', '['])
                    && !id.chars().any(char::is_control),
                "Use [voice:ID] with a local voice ID, without nesting"
            );
            voice = Some(id);
        } else if let Some(mood) = name.strip_prefix("emotion:") {
            ensure!(emotion.is_none(), "Nested emotion tags");
            emotion = Some(match mood.trim() {
                "happiness" | "happy" => "happy",
                "sadness" | "sad" => "sad",
                "anger" | "angry" => "angry",
                "neutral" => "neutral",
                _ => anyhow::bail!("Use happiness, sadness, anger or neutral"),
            });
        } else if name == "/emotion" {
            ensure!(emotion.take().is_some(), "Unexpected [/emotion]");
        } else if name == "/voice" {
            ensure!(voice.take().is_some(), "Unexpected [/voice]");
        } else {
            let ms = match name {
                "break" => 450,
                "pause" => 1300,
                _ => milliseconds(name.strip_prefix("pause:").context("Invalid pause")?)?,
            };
            let previous = result
                .last_mut()
                .context("Place pause tags after spoken text")?;
            previous.silence += ms;
            total += u64::from(ms);
            ensure!(
                previous.silence <= 30000 && total <= 3_600_000,
                "Excessive silence in chapter"
            );
        }
    }
    ensure!(voice.is_none(), "Missing [/voice]");
    ensure!(emotion.is_none(), "Missing [/emotion]");
    Ok(result)
}

#[test]
fn paragraph_setting_does_not_interrupt_a_continuation() -> Result<()> {
    let script = "Trời vừa tạnh, chúng ta đi thôi. Tôi đã sẵn sàng.\n\nĐi nhé!";
    let split = script.find(',').unwrap() + 1;
    let row = |source| DraftRow {
        source,
        role: "narrator",
        voice_role: "",
        pauses: &[],
    };
    let rows = [row(&script[..split]), row(&script[split..])];
    for paragraph in [0, 400, 1000] {
        let parts = parts_for_rows(
            script,
            &[split, script.len()],
            &rows,
            false,
            Pauses::Paragraph(paragraph),
        )?;
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].text, "Trời vừa tạnh,");
        assert!(parts[0].gap <= 160, "clause gap {}", parts[0].gap);
        assert!(
            parts[1].gap > parts[0].gap && parts[1].gap <= 320,
            "sentence gap {}",
            parts[1].gap
        );
        assert_eq!(parts[2].gap, paragraph);
        assert_eq!(parts[3].gap, 0);
    }
    Ok(())
}

#[test]
fn paragraph_setting_does_not_extend_an_explicit_pause() -> Result<()> {
    let script = "Mình sẽ[pause:0.25] quay lại.";
    let rows = [DraftRow {
        source: script,
        role: "narrator",
        voice_role: "",
        pauses: &[],
    }];
    let parts = parts_for_rows(script, &[script.len()], &rows, true, Pauses::Paragraph(800))?;
    assert_eq!((parts[0].gap, parts[0].silence), (0, 250));
    Ok(())
}

#[test]
fn book_pauses_follow_speakers_and_direction_but_keep_editor_minimum() -> Result<()> {
    let script = "Chờ nhé! Tôi về ngay.";
    let split = script.find('!').unwrap() + 1;
    let pauses = [(script[..split].chars().count(), "longer".to_string())];
    let mut rows = [
        DraftRow {
            source: &script[..split],
            role: "a",
            voice_role: "a",
            pauses: &[],
        },
        DraftRow {
            source: &script[split..],
            role: "b",
            voice_role: "b",
            pauses: &[],
        },
    ];
    let ends = [split, script.len()];
    assert_eq!(
        parts_for_rows(script, &ends, &rows, false, Pauses::Paragraph(800))?[0].gap,
        320
    );
    assert_eq!(
        parts_for_rows(script, &ends, &rows, false, Pauses::Minimum(800))?[0].gap,
        800
    );
    rows[0].pauses = &pauses;
    assert_eq!(
        parts_for_rows(script, &ends, &rows, false, Pauses::Paragraph(800))?[0].gap,
        570
    );
    assert_eq!(book_gap(400, false, false, false, "chúng ta", None), 0);
    assert_eq!(book_gap(400, false, false, true, "Đợi đã…”", None), 160);
    assert_eq!(
        book_gap(400, true, false, true, "Xong.", Some("shorter")),
        220
    );
    Ok(())
}

#[test]
fn tags_can_cross_rows_without_leaking_to_speech() -> Result<()> {
    let text = "Xin [break][voice:Mira]chào[pause:1.25][/voice] đẹp [1][pause]";
    let parts = phrases(text, &[7, 16, text.len()], true)?;
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0].silence, 450);
    assert_eq!(
        parts[1],
        Phrase {
            row: 2,
            text: "chào",
            voice: Some("Mira"),
            emotion: None,
            silence: 1250
        }
    );
    assert_eq!(parts[2].text, " đẹp [1]");
    assert_eq!(parts[2].silence, 1300);
    assert_eq!(parts[2].voice, None);
    assert_eq!(phrases(text, &[text.len()], false)?[0].text, text);
    let expressive = "[voice:Mira][emotion:sadness]Sorry[/emotion] OK[/voice]";
    let tagged = phrases(expressive, &[expressive.len()], true)?;
    assert_eq!(tagged[0].emotion, Some("sad"));
    assert_eq!(tagged[1].emotion, None);
    assert_eq!(tagged[1].voice, Some("Mira"));
    for bad in [
        "[emotion:unknown]x[/emotion]",
        "[emotion:happy]oops",
        "[pause]Hello",
        "A[pause:inf]",
        "A[pause:30.1]",
        "A[pause:0]",
        "A[/voice]",
        "[voice:A]text",
        "[voice:C:/file.wav]x[/voice]",
        "A[pause:1",
        "A[voice:a][voice:b]B[/voice][/voice]",
    ] {
        assert!(phrases(bad, &[bad.len()], true).is_err(), "{bad}");
    }
    Ok(())
}
