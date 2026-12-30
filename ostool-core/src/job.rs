//! Bounded operation history. A cancellation request is distinct from cleanup.
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[cfg_attr(feature = "hardware", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "hardware", schemars(rename = "JobPhase"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Running,
    Canceling,
    Succeeded,
    Failed,
    Canceled,
    TimedOut,
}

#[cfg_attr(feature = "hardware", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "hardware", schemars(rename = "JobSnapshot"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub id: String,
    pub session_id: String,
    pub kind: String,
    pub phase: Phase,
    pub error: Option<String>,
    pub cleanup_error: Option<String>,
    pub exit_code: Option<i32>,
    pub bytes: u64,
    pub log_truncated: bool,
}

#[derive(Debug)]
struct Record {
    changes: watch::Sender<()>,
    snapshot: Snapshot,
    cancel: watch::Sender<bool>,
    log: VecDeque<u8>,
    check: Option<Result<(), (Phase, String)>>,
}

#[derive(Clone, Debug)]
pub struct Job(Arc<Mutex<Record>>);
impl Job {
    pub fn snapshot(&self) -> Snapshot {
        self.0.lock().unwrap().snapshot.clone()
    }
    pub fn subscribe_cancel(&self) -> watch::Receiver<bool> {
        self.0.lock().unwrap().cancel.subscribe()
    }
    pub fn cancel(&self) {
        let mut record = self.0.lock().unwrap();
        if matches!(record.snapshot.phase, Phase::Running | Phase::Queued) {
            record.snapshot.phase = Phase::Canceling;
            record.cancel.send_replace(true);
            record.changes.send_replace(());
        }
    }
    pub fn running(&self) -> bool {
        let mut record = self.0.lock().unwrap();
        if record.snapshot.phase != Phase::Queued {
            return false;
        }
        record.snapshot.phase = Phase::Running;
        record.changes.send_replace(());
        true
    }
    pub fn output(&self, bytes: &[u8]) {
        const LIMIT: usize = 256 * 1024;
        let mut record = self.0.lock().unwrap();
        record.snapshot.bytes += bytes.len() as u64;
        let excess = (record.log.len() + bytes.len()).saturating_sub(LIMIT);
        if excess > 0 {
            record.snapshot.log_truncated = true;
            let remove = excess.min(record.log.len());
            record.log.drain(..remove);
        }
        record
            .log
            .extend(&bytes[bytes.len().saturating_sub(LIMIT)..]);
        record.changes.send_replace(());
    }
    /// Return the actual start of a bounded read and the bytes at that offset.
    /// Compute both under one lock so concurrent output cannot shift the window.
    pub fn read_from(&self, offset: u64) -> (u64, Vec<u8>) {
        let record = self.0.lock().unwrap();
        let first = record.snapshot.bytes - record.log.len() as u64;
        let start = offset.clamp(first, record.snapshot.bytes);
        (
            start,
            record
                .log
                .iter()
                .skip((start - first) as usize)
                .copied()
                .collect(),
        )
    }
    pub fn log(&self) -> Vec<u8> {
        self.0.lock().unwrap().log.iter().copied().collect()
    }
    /// Record the authoritative check before sending its result to a client.
    /// Its close frame can race the acknowledgement. Finalize only after cleanup.
    pub fn begin_check(&self) {
        self.0.lock().unwrap().check = Some(Err((
            Phase::Failed,
            "console closed before checks completed".into(),
        )));
    }
    pub fn complete_check(&self, result: Result<(), (Phase, String)>) {
        self.0.lock().unwrap().check = Some(result);
    }
    pub fn finish(
        &self,
        phase: Phase,
        code: Option<i32>,
        error: Option<String>,
        cleanup_error: Option<String>,
    ) {
        let mut record = self.0.lock().unwrap();
        if record.finished() {
            return;
        }
        let (phase, error) = match record.check.take() {
            Some(Err((expected, reason)))
                if phase != Phase::Canceled && (error.is_none() || expected == Phase::TimedOut) =>
            {
                (expected, Some(reason))
            }
            _ => (phase, error),
        };
        record.snapshot.phase = phase;
        record.snapshot.exit_code = code;
        record.snapshot.error = error;
        record.snapshot.cleanup_error = cleanup_error;
        record.changes.send_replace(());
    }
}
impl Record {
    fn finished(&self) -> bool {
        !matches!(
            self.snapshot.phase,
            Phase::Queued | Phase::Running | Phase::Canceling
        )
    }
}

#[derive(Clone)]
pub struct Jobs(Arc<Mutex<History>>, watch::Sender<()>);
#[derive(Default)]
struct History {
    entries: VecDeque<Job>,
    closed: bool,
}
impl Default for Jobs {
    fn default() -> Self {
        Self(Default::default(), watch::channel(()).0)
    }
}
impl Jobs {
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.1.subscribe()
    }
    pub fn submit(&self, session_id: String, kind: &str) -> anyhow::Result<Job> {
        let mut history = self.0.lock().unwrap();
        anyhow::ensure!(!history.closed, "service is shutting down");
        let jobs = &mut history.entries;
        if jobs.len() >= 128 {
            let index = jobs
                .iter()
                .position(|j| j.0.lock().unwrap().finished())
                .ok_or_else(|| anyhow::anyhow!("too many active jobs"))?;
            jobs.remove(index);
        }
        let job = Job(Arc::new(Mutex::new(Record {
            changes: self.1.clone(),
            snapshot: Snapshot {
                created_at: Some(chrono::Utc::now()),
                id: uuid::Uuid::new_v4().to_string(),
                session_id,
                kind: kind.into(),
                phase: Phase::Queued,
                error: None,
                cleanup_error: None,
                exit_code: None,
                bytes: 0,
                log_truncated: false,
            },
            cancel: watch::channel(false).0,
            log: VecDeque::new(),
            check: None,
        })));
        jobs.push_back(job.clone());
        self.1.send_replace(());
        Ok(job)
    }
    pub fn snapshots(&self) -> Vec<Snapshot> {
        self.0
            .lock()
            .unwrap()
            .entries
            .iter()
            .map(Job::snapshot)
            .collect()
    }
    pub fn get(&self, id: &str) -> Option<Job> {
        self.0
            .lock()
            .unwrap()
            .entries
            .iter()
            .find(|j| j.0.lock().unwrap().snapshot.id == id)
            .cloned()
    }
    pub fn cancel_all(&self) {
        let mut history = self.0.lock().unwrap();
        history.closed = true;
        for job in &history.entries {
            job.cancel()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shutdown_closes_admission_and_cancels_existing_jobs() {
        let jobs = super::Jobs::default();
        let job = jobs.submit("session".into(), "qemu").unwrap();
        jobs.cancel_all();
        assert!(*job.subscribe_cancel().borrow());
        assert!(jobs.submit("late".into(), "qemu").is_err());
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    #[test]
    fn slow_observer_can_detect_a_gap_and_resume() {
        let job = Jobs::default().submit("session".into(), "qemu").unwrap();
        job.output(&vec![0; 256 * 1024]);
        job.output(b"abc");
        let (start, bytes) = job.read_from(0);
        assert_eq!(start, 3);
        assert_eq!(bytes.len(), 256 * 1024);
        job.output(b"xyz");
        assert_eq!(
            job.read_from(start + bytes.len() as u64),
            (262147, b"xyz".to_vec())
        );
    }
}
