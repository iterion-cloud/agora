//! Per-thread timings for local load tests, enabled with the `profiling` feature.
//! Only fixed stage names and aggregate counters leave the client. Durations
//! include time inside other stages, e.g. a commit includes its file sync.
use serde::Serialize;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::Instant,
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Stage {
    /// Reading and decoding the separately stored group.
    GroupRead,
    /// Preparing the durable group file before a manifest commit.
    GroupWrite,
    FileRead,
    Decrypt,
    Decode,
    Restore,
    Settle,
    Capture,
    /// Publishing the state record. Excludes staging a new group.
    Commit,
    Encode,
    Encrypt,
    FileWrite,
    FileSync,
    Rename,
    DirectorySync,
    Consume,
    Batch,
    Queue,
    Flush,
    Pull,
}

#[derive(Default, Debug, Serialize)]
pub struct Metrics {
    /// Completed attempts, including those that returned an error.
    pub calls: u64,
    /// Elapsed wall time on this thread, in nanoseconds.
    pub nanos: u64,
    /// Bytes in successful file reads and writes, or processed by the stage.
    /// Zero for stages without a byte count. Syncs do not count as writes.
    pub bytes: u64,
}

thread_local! {
    static TOTALS: RefCell<BTreeMap<Stage, Metrics>> = const { RefCell::new(BTreeMap::new()) };
}

/// Collect and clear completed stages on the calling thread. Collect on each
/// worker before it exits. No samples are written to disk or sent to the relay.
pub fn take() -> BTreeMap<Stage, Metrics> {
    TOTALS.with(RefCell::take)
}

pub(crate) struct Span {
    stage: Stage,
    started: Instant,
    bytes: Cell<u64>,
}

#[must_use]
pub(crate) fn start(stage: Stage) -> Span {
    Span { stage, started: Instant::now(), bytes: Cell::new(0) }
}

impl Span {
    pub(crate) fn bytes(&self, n: usize) {
        self.bytes.set(n as u64);
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let nanos = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        // A client used by a thread-local destructor may outlive these counters.
        _ = TOTALS.try_with(|totals| {
            let mut totals = totals.borrow_mut();
            let m = totals.entry(self.stage).or_default();
            m.calls = m.calls.saturating_add(1);
            m.nanos = m.nanos.saturating_add(nanos);
            m.bytes = m.bytes.saturating_add(self.bytes.get());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_finished_spans_on_the_calling_thread_are_counted() {
        let _ = take();
        let outer = start(Stage::Commit);
        start(Stage::FileWrite).bytes(12);
        start(Stage::FileWrite).bytes(24);
        std::thread::spawn(|| {
            assert!(take().is_empty());
            start(Stage::FileRead).bytes(5);
            assert_eq!(take()[&Stage::FileRead].bytes, 5);
        })
        .join()
        .unwrap();
        let done = take();
        assert_eq!(done.len(), 1);
        assert_eq!(done[&Stage::FileWrite].calls, 2);
        assert_eq!(done[&Stage::FileWrite].bytes, 36);
        assert!(take().is_empty());
        drop(outer);
        assert_eq!(take()[&Stage::Commit].calls, 1);
    }
}
