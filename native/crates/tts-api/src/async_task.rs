//! Durable MiniMax asynchronous TTS (`t2a_async_v2`) create/query/retrieve and
//! polling recovery (T13).
//!
//! Persists the remote `task_id` (and later `file_id`) in `<root>/tts.sqlite3`
//! (`tts_async_tasks`) before polling or downloading, never stores credentials,
//! `task_token`, or signed download URLs, never re-creates a remote task once an
//! ID is persisted for `(job, part)`, and keeps the record until the caller
//! commits the verified audio output and clears it with [`finish`].

mod protocol;
mod store;
#[cfg(test)]
mod tests;

use crate::{Access, Audio, Failure, Speech};
use protocol::{DownloadError, QueryError, QueryOutcome, RetrieveError};
use std::{
    error::Error,
    fmt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use store::RecordState;

#[cfg(not(test))]
const POLL_TIMEOUT: Duration = Duration::from_secs(600);
#[cfg(test)]
const POLL_TIMEOUT: Duration = Duration::from_secs(15);

#[cfg(not(test))]
const SLEEP_SLICE: Duration = Duration::from_millis(50);
#[cfg(test)]
const SLEEP_SLICE: Duration = Duration::from_millis(5);

/// Stage of an active durable MiniMax async task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Remote `task_id` persisted; recovery resumes at `t2a_async_query_v2`.
    Query,
    /// Remote `file_id` persisted; recovery resumes at `files/retrieve`.
    Retrieve,
    /// Downloading audio from a transient signed URL (never persisted).
    Download,
}

/// Metadata for a recoverable persisted async task associated with a ledger attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingTask {
    pub part: String,
    pub slot: i64,
    pub attempt: i64,
    pub stage: Stage,
}

/// Typed outcome distinguishing recoverable remote-task interruptions from
/// terminal failures.
///
/// Invariant: [`AsyncError::Resumable`] is returned whenever a durable remote
/// task record remains recoverable in `tts_async_tasks` (polling/retrieving on
/// `slot` can recover without creating a duplicate task or triggering T12
/// resend confirmation). [`AsyncError::Terminal`] is returned only when no
/// recoverable remote task remains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsyncError {
    Resumable {
        failure: Failure,
        slot: i64,
        attempt: i64,
        stage: Stage,
    },
    Terminal(Failure),
}

impl AsyncError {
    pub fn is_resumable(&self) -> bool {
        matches!(self, Self::Resumable { .. })
    }

    pub fn failure(&self) -> &Failure {
        match self {
            Self::Resumable { failure, .. } | Self::Terminal(failure) => failure,
        }
    }

    pub fn into_failure(self) -> Failure {
        match self {
            Self::Resumable { failure, .. } | Self::Terminal(failure) => failure,
        }
    }
}

impl fmt::Display for AsyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resumable {
                failure,
                slot,
                attempt,
                stage,
            } => write!(
                f,
                "Resumable MiniMax async task failure ({failure:?}) at {stage:?} for slot {slot} attempt {attempt}"
            ),
            Self::Terminal(failure) => write!(f, "MiniMax async task failure: {failure:?}"),
        }
    }
}

impl Error for AsyncError {}

/// Return `(slot, attempt)` if `(job, part)` has a persisted, recoverable
/// MiniMax async task in `<root>/tts.sqlite3`.
pub fn pending(root: &Path, job: &str, part: &str) -> anyhow::Result<Option<(i64, i64)>> {
    store::pending(root, job, part)
}

/// Look up whether `(job, attempt)` has a persisted, recoverable MiniMax async
/// task (for example when checking if an uncertain ledger attempt after a crash
/// can resume polling without T12 resend approval).
pub fn pending_attempt(
    root: &Path,
    job: &str,
    attempt: i64,
) -> anyhow::Result<Option<PendingTask>> {
    store::pending_attempt(root, job, attempt)
}

/// Clear the persisted async task record for `(job, part, attempt)` once the
/// synthesized audio has been durably committed (or terminally abandoned).
///
/// Idempotent when absent; a mismatched `attempt` leaves the stored record intact.
pub fn finish(root: &Path, job: &str, part: &str, attempt: i64) -> anyhow::Result<()> {
    store::finish(root, job, part, attempt)
}

/// Synthesize one MiniMax async unit with durable `task_id`/`file_id` recovery.
///
/// Persists the remote `task_id` before polling, recovers an existing task for
/// `(job, part)` without re-creating, and keeps the persisted record until
/// [`finish`] is called after committing the result.
#[allow(clippy::too_many_arguments)]
pub fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
    root: &Path,
    job: &str,
    part: &str,
    slot: i64,
    attempt: i64,
) -> Result<Audio, Failure> {
    synthesize_resumable(access, speech, cancel, root, job, part, slot, attempt)
        .map_err(AsyncError::into_failure)
}

/// Detailed variant of [`synthesize`] that distinguishes recoverable remote-task
/// interruptions ([`AsyncError::Resumable`]) from terminal failures
/// ([`AsyncError::Terminal`]).
#[allow(clippy::too_many_arguments)]
pub fn synthesize_resumable(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
    root: &Path,
    job: &str,
    part: &str,
    slot: i64,
    attempt: i64,
) -> Result<Audio, AsyncError> {
    store::validate_key("job", job).map_err(|_| AsyncError::Terminal(Failure::Unsupported))?;
    store::validate_key("part", part).map_err(|_| AsyncError::Terminal(Failure::Unsupported))?;
    store::validate_non_negative("slot", slot)
        .map_err(|_| AsyncError::Terminal(Failure::Unsupported))?;
    store::validate_non_negative("attempt", attempt)
        .map_err(|_| AsyncError::Terminal(Failure::Unsupported))?;

    let base = protocol::validate_minimax_base(access).map_err(AsyncError::Terminal)?;
    let existing =
        store::load(root, job, part).map_err(|_| AsyncError::Terminal(Failure::Uncertain))?;

    let (session, active_attempt, task_id, saved_file_id, state) = match existing {
        Some(rec) if matches!(rec.state, RecordState::Created | RecordState::Ready) => {
            let stage = rec.state.recovery_stage();
            if cancel.load(Ordering::Acquire) {
                return Err(AsyncError::Resumable {
                    failure: Failure::Cancelled,
                    slot: rec.slot,
                    attempt: rec.attempt,
                    stage,
                });
            }
            if rec.slot != slot || attempt < rec.attempt {
                return Err(AsyncError::Resumable {
                    failure: Failure::Uncertain,
                    slot: rec.slot,
                    attempt: rec.attempt,
                    stage,
                });
            }
            let session =
                protocol::new_api_session(access).map_err(|failure| AsyncError::Resumable {
                    failure,
                    slot: rec.slot,
                    attempt: rec.attempt,
                    stage,
                })?;
            if attempt > rec.attempt {
                store::adopt_attempt(root, job, part, slot, rec.attempt, attempt).map_err(
                    |_| AsyncError::Resumable {
                        failure: Failure::Uncertain,
                        slot: rec.slot,
                        attempt: rec.attempt,
                        stage,
                    },
                )?;
            }
            (session, attempt, rec.task_id, rec.file_id, rec.state)
        }
        Some(rec) => {
            // Prior attempt reached a terminal remote state (Failed/Expired/Invalid).
            // Refuse to re-create unless a strictly newer (T12-approved) attempt is supplied.
            if cancel.load(Ordering::Acquire) {
                return Err(AsyncError::Terminal(Failure::Cancelled));
            }
            if attempt <= rec.attempt {
                return Err(AsyncError::Terminal(Failure::Uncertain));
            }
            let session = protocol::new_api_session(access).map_err(AsyncError::Terminal)?;
            let created = protocol::create_task(&session, access.model, speech, cancel)
                .map_err(AsyncError::Terminal)?;
            store::persist_created(
                root,
                job,
                part,
                slot,
                attempt,
                access.model.trim(),
                &created.task_id,
                created.file_id.as_deref(),
                Some(rec.attempt),
            )
            .map_err(|_| AsyncError::Terminal(Failure::Uncertain))?;
            (
                session,
                attempt,
                created.task_id,
                created.file_id,
                RecordState::Created,
            )
        }
        None => {
            if cancel.load(Ordering::Acquire) {
                return Err(AsyncError::Terminal(Failure::Cancelled));
            }
            let session = protocol::new_api_session(access).map_err(AsyncError::Terminal)?;
            let created = protocol::create_task(&session, access.model, speech, cancel)
                .map_err(AsyncError::Terminal)?;
            store::persist_created(
                root,
                job,
                part,
                slot,
                attempt,
                access.model.trim(),
                &created.task_id,
                created.file_id.as_deref(),
                None,
            )
            .map_err(|_| AsyncError::Terminal(Failure::Uncertain))?;
            (
                session,
                attempt,
                created.task_id,
                created.file_id,
                RecordState::Created,
            )
        }
    };

    if cancel.load(Ordering::Acquire) {
        return Err(AsyncError::Resumable {
            failure: Failure::Cancelled,
            slot,
            attempt: active_attempt,
            stage: state.recovery_stage(),
        });
    }

    let mut file_id = match (state, saved_file_id) {
        (RecordState::Ready, Some(fid)) => fid,
        (_, hint_file_id) => poll_until_ready(
            &session,
            cancel,
            root,
            job,
            part,
            slot,
            active_attempt,
            &task_id,
            hint_file_id,
        )?,
    };

    let mut refreshed_url = false;
    let mut requeried_task = false;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(AsyncError::Resumable {
                failure: Failure::Cancelled,
                slot,
                attempt: active_attempt,
                stage: Stage::Retrieve,
            });
        }

        let download_url = match protocol::retrieve_download_url(&session, &file_id, &base, cancel)
        {
            Ok(url) => url,
            Err(RetrieveError::MissingFile) => {
                if !requeried_task {
                    requeried_task = true;
                    match requery_for_updated_file(
                        &session,
                        cancel,
                        root,
                        job,
                        part,
                        slot,
                        active_attempt,
                        &task_id,
                        &file_id,
                        Stage::Retrieve,
                    )? {
                        Some(new_fid) => {
                            file_id = new_fid;
                            refreshed_url = false;
                            continue;
                        }
                        None => return Err(AsyncError::Terminal(Failure::Uncertain)),
                    }
                }
                let _ = store::mark_terminal(root, job, part, active_attempt, &task_id);
                return Err(AsyncError::Terminal(Failure::Uncertain));
            }
            Err(RetrieveError::Resumable(failure)) => {
                return Err(AsyncError::Resumable {
                    failure,
                    slot,
                    attempt: active_attempt,
                    stage: Stage::Retrieve,
                });
            }
        };

        match protocol::download_audio(&download_url, cancel) {
            Ok(audio) => return Ok(audio),
            Err(DownloadError::ExpiredUrl) => {
                if !refreshed_url {
                    refreshed_url = true;
                    continue;
                }
                if !requeried_task {
                    requeried_task = true;
                    match requery_for_updated_file(
                        &session,
                        cancel,
                        root,
                        job,
                        part,
                        slot,
                        active_attempt,
                        &task_id,
                        &file_id,
                        Stage::Download,
                    )? {
                        Some(new_fid) => {
                            file_id = new_fid;
                            refreshed_url = false;
                            continue;
                        }
                        None => return Err(AsyncError::Terminal(Failure::Uncertain)),
                    }
                }
                let _ = store::mark_terminal(root, job, part, active_attempt, &task_id);
                return Err(AsyncError::Terminal(Failure::Uncertain));
            }
            Err(DownloadError::InvalidAudio) => {
                let _ = store::mark_terminal(root, job, part, active_attempt, &task_id);
                return Err(AsyncError::Terminal(Failure::InvalidAudio));
            }
            Err(DownloadError::Resumable(failure)) => {
                return Err(AsyncError::Resumable {
                    failure,
                    slot,
                    attempt: active_attempt,
                    stage: Stage::Download,
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn poll_until_ready(
    session: &crate::transport::http::Session,
    cancel: &AtomicBool,
    root: &Path,
    job: &str,
    part: &str,
    slot: i64,
    attempt: i64,
    task_id: &str,
    mut hint_file_id: Option<String>,
) -> Result<String, AsyncError> {
    let deadline = Instant::now() + POLL_TIMEOUT;
    let mut step: u32 = 0;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(AsyncError::Resumable {
                failure: Failure::Cancelled,
                slot,
                attempt,
                stage: Stage::Query,
            });
        }
        match protocol::query_task(session, task_id, cancel) {
            Ok(QueryOutcome::Processing) => {
                if Instant::now() >= deadline {
                    return Err(AsyncError::Resumable {
                        failure: Failure::Uncertain,
                        slot,
                        attempt,
                        stage: Stage::Query,
                    });
                }
                if !sleep_interruptible(poll_delay(step), cancel) {
                    return Err(AsyncError::Resumable {
                        failure: Failure::Cancelled,
                        slot,
                        attempt,
                        stage: Stage::Query,
                    });
                }
                step = step.saturating_add(1);
            }
            Ok(QueryOutcome::Success { file_id }) => {
                let Some(resolved) = file_id.or_else(|| hint_file_id.take()) else {
                    let _ = store::mark_terminal(root, job, part, attempt, task_id);
                    return Err(AsyncError::Terminal(Failure::Uncertain));
                };
                store::mark_ready(root, job, part, attempt, task_id, &resolved).map_err(|_| {
                    AsyncError::Resumable {
                        failure: Failure::Uncertain,
                        slot,
                        attempt,
                        stage: Stage::Query,
                    }
                })?;
                return Ok(resolved);
            }
            Ok(QueryOutcome::Terminal) | Err(QueryError::MissingTask) => {
                let _ = store::mark_terminal(root, job, part, attempt, task_id);
                return Err(AsyncError::Terminal(Failure::Uncertain));
            }
            Err(QueryError::Resumable(failure)) => {
                return Err(AsyncError::Resumable {
                    failure,
                    slot,
                    attempt,
                    stage: Stage::Query,
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn requery_for_updated_file(
    session: &crate::transport::http::Session,
    cancel: &AtomicBool,
    root: &Path,
    job: &str,
    part: &str,
    slot: i64,
    attempt: i64,
    task_id: &str,
    current_file_id: &str,
    stage: Stage,
) -> Result<Option<String>, AsyncError> {
    match protocol::query_task(session, task_id, cancel) {
        Ok(QueryOutcome::Success {
            file_id: Some(new_fid),
        }) if new_fid != current_file_id => {
            store::mark_ready(root, job, part, attempt, task_id, &new_fid).map_err(|_| {
                AsyncError::Resumable {
                    failure: Failure::Uncertain,
                    slot,
                    attempt,
                    stage,
                }
            })?;
            Ok(Some(new_fid))
        }
        Ok(QueryOutcome::Processing) => Err(AsyncError::Resumable {
            failure: Failure::Uncertain,
            slot,
            attempt,
            stage: Stage::Query,
        }),
        Err(QueryError::Resumable(failure)) => Err(AsyncError::Resumable {
            failure,
            slot,
            attempt,
            stage,
        }),
        Ok(QueryOutcome::Success { .. })
        | Ok(QueryOutcome::Terminal)
        | Err(QueryError::MissingTask) => {
            let _ = store::mark_terminal(root, job, part, attempt, task_id);
            Ok(None)
        }
    }
}

#[cfg(not(test))]
fn poll_delay(step: u32) -> Duration {
    match step {
        0 => Duration::from_millis(500),
        1 => Duration::from_millis(1_000),
        2 => Duration::from_millis(1_500),
        3 => Duration::from_millis(2_000),
        _ => Duration::from_secs(3),
    }
}

#[cfg(test)]
fn poll_delay(step: u32) -> Duration {
    match step {
        0 => Duration::from_millis(10),
        1 => Duration::from_millis(20),
        _ => Duration::from_millis(30),
    }
}

fn sleep_interruptible(total: Duration, cancel: &AtomicBool) -> bool {
    let end = Instant::now() + total;
    loop {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        if now >= end {
            return true;
        }
        thread::sleep((end - now).min(SLEEP_SLICE));
    }
}
