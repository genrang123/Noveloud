//! Resolve the shared cast in order, then translate independent chapters in pairs.
//! Each chapter retains the exact registry it would have had in a serial run.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Scan<'a> {
    pub pov: Pov,
    pub pending: Option<&'a mut Vec<PendingTranslation>>,
}

pub(super) struct PendingTranslation {
    pub chapter: Vec<AnnotatedPassage>,
    pub pov: Pov,
    pub chunk: Chunk,
}

impl Pipeline {
    /// Explicit opt-in only. Serialize recovery to ensure a failed or uncertain
    /// unit is resolved before starting any work beyond the interruption.
    pub fn run_parallel(
        &self,
        inputs: &[ChapterInput],
        client: &ChatClient,
        consent: &Consent,
        retry: Option<Retry>,
        pause: impl Fn(usize, Phase) -> bool + Sync,
    ) -> Result<Option<Vec<ChapterOutput>>> {
        if inputs.len() < 2 || is_original(&inputs[0]) || retry.is_some() {
            return self.run_volume(inputs, client, consent, retry, pause);
        }
        let key = &inputs[0].key;
        let mut latest = BTreeMap::new();
        for attempt in self
            .journal
            .run_history(&key.book, &key.target_language, &key.run)?
        {
            latest.insert((attempt.chapter, attempt.name), attempt.state);
        }
        if latest.values().any(|state| state != "done") {
            return self.run_volume(inputs, client, consent, None, pause);
        }
        let mut queue = Vec::with_capacity(inputs.len());
        let Some(mut output) = self.run_ordered(
            inputs,
            client,
            consent,
            None,
            |i, phase| phase != Phase::Publish && pause(i, phase),
            Some(&mut queue),
        )?
        else {
            return Ok(None);
        };
        if queue.len() != inputs.len() {
            return Err(PipelineError::Input("incomplete analysis queue"));
        }
        let path = self
            .db
            .path()
            .ok_or(PipelineError::Input("expected a disk journal"))?;
        let mut second = Self::open(path)?;
        let stopped = AtomicBool::new(false);
        for (pair, (tasks, chapters)) in queue.chunks_mut(2).zip(output.chunks_mut(2)).enumerate() {
            let run = |pipeline: &Pipeline,
                       index: usize,
                       task: &mut PendingTranslation,
                       out: &mut ChapterOutput|
             -> Result<()> {
                let input = &inputs[index];
                let registry = out
                    .registry
                    .iter()
                    .map(|c| (c.id.clone(), c.clone()))
                    .collect();
                let mut requests = Requests {
                    pipeline,
                    key: &input.key,
                    client,
                    consent,
                    retry: None,
                    approved_unit: None,
                    receipts: Vec::new(),
                };
                let result = translate(
                    &mut requests,
                    input,
                    &task.chunk,
                    &task.pov,
                    &registry,
                    &mut task.chapter,
                    &mut |phase| {
                        stopped.load(Ordering::Acquire)
                            || pause(index, phase)
                            || stopped.load(Ordering::Acquire)
                    },
                );
                if !matches!(result, Ok(None)) {
                    stopped.store(true, Ordering::Release);
                }
                if result?.is_none() {
                    out.passages = task.chapter.drain(..).map(|row| row.passage).collect();
                    out.receipts.extend(requests.receipts);
                }
                Ok(())
            };
            let (first, rest) = tasks.split_first_mut().unwrap();
            let (left, right) = chapters.split_first_mut().unwrap();
            if let (Some(next), Some(other)) = (rest.first_mut(), right.first_mut()) {
                std::thread::scope(|scope| -> Result<()> {
                    let sibling = &mut second;
                    let process = &run;
                    let worker = scope.spawn(move || process(sibling, pair * 2 + 1, next, other));
                    let a = run(self, pair * 2, first, left);
                    let b = worker
                        .join()
                        .map_err(|_| PipelineError::Input("translation worker interrupted"))?;
                    a.and(b)
                })?;
            } else {
                run(self, pair * 2, first, left)?;
            }
            if stopped.load(Ordering::Acquire) {
                return Ok(None);
            }
        }
        if pause(inputs.len() - 1, Phase::Publish) {
            return Ok(None);
        }
        Ok(Some(output))
    }
}
