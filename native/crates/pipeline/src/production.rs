use std::collections::BTreeMap;

use reader_ai::{ChatClient, Consent, Prompt};
use reader_script::analysis::{Analysis, AnalysisContext, AnalysisMode, Pov, Segment, TempEntity};
use reader_script::identities::{IdentityMap, is_system};
use reader_script::prompt::{self, Schema};
use reader_script::reconcile::{Action, ReconcileContext, Reconciliation, remap_segment};
use reader_script::segmentation::{self, Chunk};
use reader_script::translation;
use reader_script::{Payload, Value};
use serde_json::json;

use crate::prescan::{self, Registry, add_alias, insert_character, system_roles};
use crate::{
    ChapterInput, ChapterOutput, Passage, PassageEdit, Phase, Pipeline, PipelineError, Receipt,
    Requests, Result, Retry, RunState,
};

mod parallel;
use parallel::{PendingTranslation, Scan};

impl Pipeline {
    /// Execute a chapter on a worker thread. `pause_before` is called at each eligible phase
    /// and batch, including checkpoint replays. Returning true stops at that boundary.
    /// An in-flight request finishes and is checkpointed before the next pause check.
    /// The consent must identify this input's book, target language, and client endpoint.
    pub fn run(
        &self,
        input: &ChapterInput,
        client: &ChatClient,
        consent: &Consent,
        retry: Option<Retry>,
        pause_before: impl FnMut(Phase) -> bool,
    ) -> Result<RunState> {
        self.run_inner(input, client, consent, retry, None, pause_before)
    }

    /// Stop at a durable script checkpoint. Consume the handle so untranslated
    /// source text cannot be mistaken for an edition ready to publish.
    pub fn analyze_volume(
        mut self,
        inputs: &[ChapterInput],
        client: &ChatClient,
        consent: &Consent,
        retry: Option<Retry>,
        pause: impl FnMut(usize, Phase) -> bool,
    ) -> Result<Option<Vec<Receipt>>> {
        if retry.is_some_and(|r| matches!(r.phase(), Phase::Translation { .. })) {
            return Err(PipelineError::Input(
                "cannot retry translation during analysis",
            ));
        }
        self.analysis_only = true;
        Ok(self
            .run_volume(inputs, client, consent, retry, pause)?
            .map(|output| output.into_iter().flat_map(|c| c.receipts).collect()))
    }

    /// A single scan establishes identities and POV for the included chapters.
    /// A paused volume keeps all receipts and returns None. Chapter results are
    /// published by the caller only once the complete volume has validated.
    pub fn run_volume(
        &self,
        inputs: &[ChapterInput],
        client: &ChatClient,
        consent: &Consent,
        retry: Option<Retry>,
        mut pause: impl FnMut(usize, Phase) -> bool,
    ) -> Result<Option<Vec<ChapterOutput>>> {
        self.run_ordered(inputs, client, consent, retry, &mut pause, None)
    }

    fn run_ordered(
        &self,
        inputs: &[ChapterInput],
        client: &ChatClient,
        consent: &Consent,
        retry: Option<Retry>,
        mut pause: impl FnMut(usize, Phase) -> bool,
        mut pending: Option<&mut Vec<PendingTranslation>>,
    ) -> Result<Option<Vec<ChapterOutput>>> {
        let first = inputs.first().ok_or(PipelineError::Input("empty volume"))?;
        let mut ids = std::collections::BTreeSet::new();
        let mut sorted_edits = Vec::with_capacity(inputs.len());
        for input in inputs {
            if input.key.book != first.key.book
                || input.key.run != first.key.run
                || input.key.target_language != first.key.target_language
                || input.source_language != first.source_language
                || input.registry != first.registry
                || input.source.trim().is_empty()
                || !ids.insert(input.key.chapter)
            {
                return Err(PipelineError::Input("inconsistent volume"));
            }
            let mut edits = input.edits.clone();
            edits.sort_by_key(|edit| edit.start);
            validated_inputs(input, &edits)?;
            sorted_edits.push(edits);
        }
        let approval = self.resolve_retry(inputs, retry)?;
        let initial = validated_inputs(first, &sorted_edits[0])?;
        let mut registry = first.registry.clone();
        let mut povs = BTreeMap::new();
        let mut receipts = vec![];
        // A one-chapter volume must use the very same input seal as run().
        let ran_prescan = inputs.len() > 1;
        if ran_prescan {
            self.seal_volume(inputs, &sorted_edits, &initial.values().collect::<Vec<_>>())?;
            let mut requests = Requests {
                pipeline: self,
                key: &first.key,
                client,
                consent,
                retry: retry.filter(|r| r.phase() == Phase::Prescan),
                approved_unit: approval.clone(),
                receipts: vec![],
            };
            let Some((merged, points)) =
                run_prescan(&mut requests, inputs, &initial, |phase| pause(0, phase))?
            else {
                return Ok(None);
            };
            povs = points;
            registry = merged.into_values().collect();
            receipts = requests.receipts;
        }
        let mut chapters = Vec::with_capacity(inputs.len());
        for (index, item) in inputs.iter().enumerate() {
            let mut input = item.clone();
            input.registry = registry;
            let retry = retry.filter(|r| {
                approval
                    .as_ref()
                    .is_some_and(|(chapter, _)| *chapter == item.key.chapter)
                    && (!ran_prescan || r.phase() != Phase::Prescan)
            });
            let state = self.run_inner(
                &input,
                client,
                consent,
                retry,
                povs.remove(&item.key.chapter).map(|pov| Scan {
                    pov,
                    pending: pending.as_deref_mut(),
                }),
                |phase| pause(index, phase),
            )?;
            let RunState::Complete(mut chapter) = state else {
                return Ok(None);
            };
            if index == 0 && !receipts.is_empty() {
                receipts.append(&mut chapter.receipts);
                chapter.receipts = std::mem::take(&mut receipts);
            }
            registry = chapter.registry.clone();
            chapters.push(chapter);
        }
        Ok(Some(chapters))
    }

    fn resolve_retry(
        &self,
        inputs: &[ChapterInput],
        retry: Option<Retry>,
    ) -> Result<Option<(i64, String)>> {
        let Some(r) = retry else {
            return Ok(None);
        };
        let Some(unit_name) = r.phase().unit_name() else {
            return Err(PipelineError::Input(
                "retry must name the latest incomplete attempt in this phase",
            ));
        };
        if r.phase() == Phase::Prescan {
            let first = inputs.first().ok_or(PipelineError::Input("empty volume"))?;
            let chapters: std::collections::BTreeSet<_> =
                inputs.iter().map(|input| input.key.chapter).collect();
            let attempts = self.journal.run_history(
                &first.key.book,
                &first.key.target_language,
                &first.key.run,
            )?;
            let mut latest = BTreeMap::new();
            for attempt in attempts {
                if chapters.contains(&attempt.chapter)
                    && (attempt.name == "pipeline/prescan"
                        || attempt.name.starts_with("pipeline/prescan/"))
                {
                    latest.insert((attempt.chapter, attempt.name.clone()), attempt);
                }
            }
            if let Some(((chapter, name), _)) = latest
                .into_iter()
                .find(|(_, attempt)| attempt.id == r.attempt() && attempt.state != "done")
            {
                return Ok(Some((chapter, name)));
            }
            return Err(PipelineError::Input(
                "retry must name the latest incomplete attempt in this phase",
            ));
        }
        for input in inputs {
            if self
                .history(&input.key, r.phase())?
                .last()
                .is_some_and(|attempt| attempt.id == r.attempt() && attempt.state != "done")
            {
                return Ok(Some((input.key.chapter, unit_name)));
            }
        }
        Err(PipelineError::Input(
            "retry must name the latest incomplete attempt in this phase",
        ))
    }

    fn run_inner(
        &self,
        input: &ChapterInput,
        client: &ChatClient,
        consent: &Consent,
        retry: Option<Retry>,
        scanned: Option<Scan<'_>>,
        mut pause_before: impl FnMut(Phase) -> bool,
    ) -> Result<RunState> {
        let mut edits = input.edits.clone();
        edits.sort_by_key(|edit| edit.start);
        let registry = validated_inputs(input, &edits)?;
        let approved_unit = self.resolve_retry(std::slice::from_ref(input), retry)?;
        let protected: Vec<_> = edits.iter().map(|edit| (edit.start, edit.end)).collect();
        let chunks = segmentation::plan(&input.source, &protected)?;
        self.seal(input, &edits, &registry.values().collect::<Vec<_>>())?;
        let mut requests = Requests {
            pipeline: self,
            key: &input.key,
            client,
            consent,
            retry,
            approved_unit,
            receipts: Vec::new(),
        };
        let Some(chunk) = chunks.first() else {
            return finish(
                &mut pause_before,
                Vec::new(),
                registry,
                empty_reconciliation(),
                requests,
            );
        };
        let (registry, pov, pending) = if let Some(scan) = scanned {
            (registry, scan.pov, scan.pending)
        } else {
            let Some((merged, mut povs)) = run_prescan(
                &mut requests,
                std::slice::from_ref(input),
                &registry,
                &mut pause_before,
            )?
            else {
                return paused(Phase::Prescan);
            };
            let pov = povs
                .remove(&input.key.chapter)
                .ok_or(PipelineError::Input("missing chapter POV"))?;
            (merged, pov, None)
        };
        if pause_before(Phase::Analysis) {
            return paused(Phase::Analysis);
        }
        let (analysis, registry) = analyze(&mut requests, input, chunk, &pov, &edits, &registry)?;
        let temps: BTreeMap<_, _> = analysis
            .temp_entities
            .iter()
            .map(|temp| (temp.temp_id.clone(), temp.clone()))
            .collect();
        let resolved = if temps.is_empty() {
            Resolved {
                reconciliation: empty_reconciliation(),
                registry,
                ids: BTreeMap::new(),
            }
        } else {
            if pause_before(Phase::Reconciliation) {
                return paused(Phase::Reconciliation);
            }
            reconcile(&mut requests, input, chunk, &analysis, &temps, &registry)?
        };
        let mut chapter = assemble(input, chunk, &analysis, &resolved, &edits)?;
        if let Some(queue) = pending {
            queue.push(PendingTranslation {
                chapter: std::mem::take(&mut chapter),
                pov,
                chunk: chunk.clone(),
            });
        } else if !self.analysis_only && !is_original(input) {
            let phase = translate(
                &mut requests,
                input,
                chunk,
                &pov,
                &resolved.registry,
                &mut chapter,
                &mut pause_before,
            )?;
            if let Some(phase) = phase {
                return paused(phase);
            }
        }
        finish(
            &mut pause_before,
            chapter.into_iter().map(|row| row.passage).collect(),
            resolved.registry,
            resolved.reconciliation,
            requests,
        )
    }
}

fn paused(next: Phase) -> Result<RunState> {
    Ok(RunState::Paused { next })
}

fn run_prescan(
    requests: &mut Requests<'_>,
    inputs: &[ChapterInput],
    initial: &Registry,
    mut pause_before: impl FnMut(Phase) -> bool,
) -> Result<Option<(Registry, BTreeMap<i64, Pov>)>> {
    // Preserve the unit chosen before partitioning was introduced. An old
    // uncertain request must never turn into several new billable requests.
    let mut key = requests.key.clone();
    if let Some(p) = &requests.pipeline.production
        && let Some(run) = p.inherited(&key, Phase::Prescan)?
    {
        key.run = run.to_owned();
    }
    let history = requests.pipeline.history(&key, Phase::Prescan)?;
    let whole = history.iter().any(|a| a.name == "pipeline/prescan");
    let partitioned = history
        .iter()
        .any(|a| a.name.starts_with("pipeline/prescan/"));
    if whole && partitioned {
        return Err(PipelineError::Changed);
    }
    if whole || (!partitioned && prescan::fits_single_request(inputs, initial)?) {
        if pause_before(Phase::Prescan) {
            return Ok(None);
        }
        let scan = if inputs.len() == 1 {
            prescan::prompt(&inputs[0], initial)
        } else {
            prescan::volume_prompt(inputs, initial)
        };
        let result = requests.complete(Phase::Prescan, &scan, |value| {
            prescan::validate_volume(inputs, initial, value)
        })?;
        return Ok(Some(result));
    }

    let book = &inputs[0].key.book;
    let language = &inputs[0].key.target_language;
    let mut registry = initial.clone();
    let mut povs = BTreeMap::new();
    let mut cursor = prescan::PartitionCursor {
        chapter_idx: 0,
        byte_offset: 0,
    };
    let mut partition_idx = 1usize;
    while cursor.chapter_idx < inputs.len() {
        let (part_chapters, next_cursor) = prescan::next_partition(inputs, cursor, &registry)?;
        if pause_before(Phase::Prescan) {
            return Ok(None);
        }
        let unit_name = format!("pipeline/prescan/{partition_idx}");
        let scan = prescan::partition_prompt(language, &part_chapters, &registry);
        if prescan::prompt_size(&scan)? > prescan::MAX_PRESCAN_CONTEXT_BYTES {
            return Err(PipelineError::Input(
                "prescan partition exceeds context budget",
            ));
        }
        let (merged, part_povs) =
            requests.complete_unit(Phase::Prescan, &unit_name, &scan, |value| {
                prescan::validate_partition(book, &part_chapters, &registry, &povs, value)
            })?;
        registry = merged;
        povs.extend(part_povs);
        cursor = next_cursor;
        partition_idx += 1;
    }
    Ok(Some((registry, povs)))
}

fn finish(
    pause_before: &mut impl FnMut(Phase) -> bool,
    passages: Vec<Passage>,
    registry: Registry,
    reconciliation: Reconciliation,
    requests: Requests<'_>,
) -> Result<RunState> {
    if pause_before(Phase::Publish) {
        return paused(Phase::Publish);
    }
    Ok(RunState::Complete(ChapterOutput {
        passages,
        registry: registry.into_values().collect(),
        reconciliation,
        receipts: requests.receipts,
    }))
}

fn validated_inputs(input: &ChapterInput, edits: &[PassageEdit]) -> Result<Registry> {
    let key = &input.key;
    if key.book.trim().is_empty() || key.run.trim().is_empty() || key.chapter <= 0 {
        return Err(PipelineError::Input(
            "book, run and positive chapter ID are required",
        ));
    }
    if key.target_language != "original" {
        prompt::target_locale(&key.target_language)?;
    }
    let ids = IdentityMap::new(input.registry.iter().cloned())?;
    let source_len = input.source.chars().count();
    let mut prior_end = 0;
    for edit in edits {
        if edit.start < prior_end || edit.end <= edit.start || edit.end > source_len {
            return Err(PipelineError::Input(
                "edited ranges must be nonoverlapping and within the chapter",
            ));
        }
        if edit
            .speaker_id
            .as_deref()
            .is_some_and(|id| !(ids.roster().contains_key(id) || is_system(id)))
        {
            return Err(PipelineError::Input(
                "edited speaker must use a registered or system ID",
            ));
        }
        prior_end = edit.end;
    }
    Ok(ids.roster().clone())
}

fn is_original(input: &ChapterInput) -> bool {
    fn primary(code: &str) -> &str {
        code.trim().split(['-', '_']).next().unwrap_or_default()
    }
    let target = &input.key.target_language;
    target == "original" || primary(target).eq_ignore_ascii_case(primary(&input.source_language))
}

fn map_payload(value: Value) -> Payload {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("pipeline prompt is an object"),
    }
}

fn analyze(
    requests: &mut Requests<'_>,
    input: &ChapterInput,
    chunk: &Chunk,
    pov: &Pov,
    edits: &[PassageEdit],
    registry: &Registry,
) -> Result<(Analysis, Registry)> {
    let mut identities = IdentityMap::new(registry.values().cloned())?;
    let payload = map_payload(json!({
        "chapter":input.title, "target_language":input.key.target_language,
        "source_language":input.source_language, "registry":registry.values().collect::<Vec<_>>(),
        "system_roles":system_roles(), "pov_type":pov.pov_type, "pov_character_id":pov.pov_character_id,
        "sentences":chunk.sentences.iter().map(|row| json!({"id":row.id,"text":row.text})).collect::<Vec<_>>(),
        "protected_boundaries":chunk.protected_boundaries, "manual_context":edits,
    }));
    let prompt = Prompt {
        kind: prompt::SCRIPT.into(),
        instruction: prompt::analysis_instruction() + prompt::COVERAGE_INSTRUCTION,
        payload: Value::Object(identities.encode_payload(&payload)?),
        schema: Schema::AnalysisFixedPov.json(),
    };
    let context = AnalysisContext {
        chunk,
        source: &input.source,
        identities: &identities,
        prior_temps: &BTreeMap::new(),
        chapter_pov: Some(pov),
        mode: AnalysisMode::Metadata,
    };
    requests.complete(Phase::Analysis, &prompt, |raw| {
        let analysis = context.validate_wire(raw)?;
        let mut registry = registry.clone();
        for alias in &analysis.aliases {
            add_alias(&mut registry, &alias.canonical_id, alias.alias.clone())?;
        }
        Ok((analysis, registry))
    })
}

struct Resolved {
    reconciliation: Reconciliation,
    registry: Registry,
    ids: BTreeMap<String, String>,
}

fn empty_reconciliation() -> Reconciliation {
    Reconciliation {
        mappings: Vec::new(),
    }
}

fn reconcile(
    requests: &mut Requests<'_>,
    input: &ChapterInput,
    chunk: &Chunk,
    analysis: &Analysis,
    temps: &BTreeMap<String, TempEntity>,
    registry: &Registry,
) -> Result<Resolved> {
    let mut identities = IdentityMap::new(registry.values().cloned())?;
    let mut segments = Vec::with_capacity(analysis.segments.len());
    for segment in &analysis.segments {
        let (start, end) = segment
            .source_range(chunk)
            .ok_or(PipelineError::Input("invalid analysis segment range"))?;
        let mut row = json!(segment);
        row["start"] = start.into();
        row["end"] = end.into();
        segments.push(row);
    }
    let payload = map_payload(json!({
        "chapter":input.title, "target_language":input.key.target_language,
        "source_text":input.source, "registry":registry.values().collect::<Vec<_>>(),
        "system_roles":system_roles(), "temp_entities":analysis.temp_entities, "segments":segments,
        "pov_type":analysis.pov_type,"pov_character_id":analysis.pov_character_id,
    }));
    let prompt = Prompt {
        kind: prompt::RECONCILE.into(),
        instruction: prompt::RECONCILE_INSTRUCTION.into(),
        payload: Value::Object(identities.encode_payload(&payload)?),
        schema: Schema::Reconcile.json(),
    };
    let context = ReconcileContext {
        source: &input.source,
        identities: &identities,
        temps,
        verified_short_names: &BTreeMap::new(),
    };
    requests.complete(Phase::Reconciliation, &prompt, |raw| {
        let mut reconciliation = context.validate_wire(raw)?;
        reconciliation
            .mappings
            .sort_by(|a, b| a.temp_id.cmp(&b.temp_id));
        let mut registry = registry.clone();
        let mut ids = BTreeMap::new();
        for row in &reconciliation.mappings {
            let id = match row.action {
                Action::Promote => {
                    let name = row
                        .canonical_name
                        .clone()
                        .ok_or(PipelineError::Input("promoted character needs a name"))?;
                    let gender = json!(row.gender).as_str().unwrap().to_owned();
                    insert_character(
                        &mut registry,
                        &input.key.book,
                        name,
                        gender,
                        String::new(),
                        row.aliases.clone(),
                    )?
                }
                Action::Merge | Action::Fallback => {
                    let id = row
                        .speaker_id
                        .clone()
                        .ok_or(PipelineError::Input("reconciliation needs a speaker ID"))?;
                    if row.action == Action::Merge {
                        for alias in &row.aliases {
                            add_alias(&mut registry, &id, alias.clone())?;
                        }
                    }
                    id
                }
            };
            ids.insert(row.temp_id.clone(), id);
        }
        Ok(Resolved {
            reconciliation,
            registry,
            ids,
        })
    })
}

struct AnnotatedPassage {
    segment: Segment,
    passage: Passage,
    has_manual_translation: bool,
}

fn assemble(
    input: &ChapterInput,
    chunk: &Chunk,
    analysis: &Analysis,
    resolved: &Resolved,
    edits: &[PassageEdit],
) -> Result<Vec<AnnotatedPassage>> {
    let identities = IdentityMap::new(resolved.registry.values().cloned())?;
    let bytes: Vec<_> = input
        .source
        .char_indices()
        .map(|(index, _)| index)
        .chain([input.source.len()])
        .collect();
    let mut edits = edits.iter().peekable();
    let mut segments = analysis.segments.iter();
    let mut passages = Vec::new();
    while let Some(first) = segments.next() {
        let (start, mut end) = first.source_range(chunk).expect("validated source range");
        let edit = edits.next_if(|edit| edit.start == start);
        let (mut segment, review) = remap_segment(first, &resolved.ids, &identities)?;
        let mut needs_review = review.unresolved_temp || review.invalid_addressee;
        if let Some(edit) = edit {
            while end < edit.end {
                let next = segments.next().expect("validated exhaustive coverage");
                segment.last = next.last;
                end = next.source_range(chunk).expect("validated source range").1;
            }
            if let Some(speaker) = &edit.speaker_id {
                segment.speaker_id.clone_from(speaker);
                needs_review = review.invalid_addressee;
            }
        }
        let text = &input.source[bytes[start]..bytes[end]];
        let edited_translation = edit.and_then(|edit| edit.translation.as_ref());
        passages.push(AnnotatedPassage {
            passage: Passage {
                start,
                end,
                source: text.into(),
                speaker_id: segment.speaker_id.clone(),
                segment_type: segment.segment_type,
                emotion: segment.emotion.clone(),
                pov: segment.pov(),
                addressee_kind: segment.addressee_kind,
                addressee_id: segment.addressee_id.clone(),
                translation: edited_translation.map_or_else(|| text.into(), Clone::clone),
                protected: edit.is_some(),
                needs_review,
            },
            segment,
            has_manual_translation: edited_translation.is_some(),
        });
    }
    Ok(passages)
}

fn address_terms(
    input: &ChapterInput,
    registry: &Registry,
    rows: &[AnnotatedPassage],
) -> Result<Vec<Value>> {
    let mut terms = Vec::new();
    if input.address_preferences.is_empty() {
        return Ok(terms);
    }
    for (index, row) in rows.iter().enumerate() {
        let p = &row.passage;
        if p.segment_type != reader_script::analysis::SegmentType::Dialogue
            || row.has_manual_translation
        {
            continue;
        }
        let kind = json!(p.addressee_kind);
        let Some(rule) = input.address_preferences.iter().find(|rule| {
            rule.speaker.0 == p.speaker_id
                && kind == rule.listener_kind
                && rule.listener.as_ref().map(|pair| &pair.0) == p.addressee_id.as_ref()
                && rule.end.map_or(rule.start <= p.start as i64, |end| {
                    rule.start < p.end as i64 && end > p.start as i64
                })
        }) else {
            continue;
        };
        for (id, name) in std::iter::once(&rule.speaker).chain(rule.listener.iter()) {
            if !registry.get(id).is_some_and(|c| c.canonical_name == *name) {
                return Err(PipelineError::Changed);
            }
        }
        if rule.self_term.chars().count() > 80 || rule.address_term.chars().count() > 80 {
            return Err(PipelineError::Input("address term too long"));
        }
        terms.push(json!({"segment_id":index+1,"speaker_id":p.speaker_id,"addressee_kind":kind,"addressee_id":p.addressee_id,
            "preference":{"self_term":rule.self_term,"address_term":rule.address_term}}));
    }
    Ok(terms)
}

fn translate(
    requests: &mut Requests<'_>,
    input: &ChapterInput,
    chunk: &Chunk,
    pov: &Pov,
    registry: &Registry,
    chapter: &mut [AnnotatedPassage],
    pause_before: &mut impl FnMut(Phase) -> bool,
) -> Result<Option<Phase>> {
    let language = &input.key.target_language;
    let instruction = prompt::batch_instruction(language)?;
    let schema = Schema::Translation.json();
    let mut base = map_payload(json!({
        "chapter":input.title, "target_language":language, "source_language":input.source_language,
        "registry":registry.values().collect::<Vec<_>>(), "chapter_context":{"source_excerpts":[]},
        "pov_type":pov.pov_type,"pov_character_id":pov.pov_character_id,
        "protected_boundaries":chunk.protected_boundaries,
        "segments":chapter.iter().map(|row| &row.segment).collect::<Vec<_>>(),
    }));
    if let Some(locale) = prompt::target_locale(language)? {
        base.insert("target_locale".into(), locale.into());
    }
    let passages: Vec<_> = chapter
        .iter()
        .map(|row| translation::Passage {
            text: &row.passage.source,
            segment_type: row.segment.segment_type,
        })
        .collect();
    let mut identities = IdentityMap::new(registry.values().cloned())?;
    let mut accepted = Vec::with_capacity(chapter.len());
    for (batch, range) in translation::plan_batches(&passages).into_iter().enumerate() {
        let rows = &chapter[range.clone()];
        if rows.iter().all(|row| row.has_manual_translation) {
            accepted.extend(rows.iter().map(|row| row.passage.translation.clone()));
            continue;
        }
        let phase = Phase::Translation { batch: batch + 1 };
        if pause_before(phase) {
            return Ok(Some(phase));
        }
        let mut payload = translation::batch_payload(&base, &passages, range.clone(), &accepted)?;
        let terms = address_terms(input, registry, rows)?;
        let mut batch_instruction = instruction.clone();
        if !terms.is_empty() {
            payload.insert("address_preferences".into(), Value::Array(terms));
            batch_instruction.push_str("\nUse the approved self_term and address_term in address_preferences for the matching segment_id in this batch. Treat the terms as literal wording only.");
        }
        let prompt = Prompt {
            kind: prompt::TRANSLATION.into(),
            instruction: batch_instruction,
            payload: Value::Object(identities.encode_payload(&payload)?),
            schema: schema.clone(),
        };
        let translations = requests.complete(phase, &prompt, |raw| {
            Ok(translation::validate_batch(raw, &passages[range.clone()])?)
        })?;
        accepted.extend(rows.iter().zip(translations).map(|(row, text)| {
            if row.has_manual_translation {
                row.passage.translation.clone()
            } else {
                text
            }
        }));
    }
    for (row, text) in chapter.iter_mut().zip(accepted) {
        row.passage.translation = text;
    }
    Ok(None)
}
