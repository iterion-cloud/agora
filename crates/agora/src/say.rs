//! The error output. It may be closed, and nobody may read it.

use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};

static BUSY: AtomicBool = AtomicBool::new(false);

/// One line at a time, on a thread of its own. When nobody reads it, the next ones are
/// dropped, and nothing waits.
pub fn say(line: &str) {
    if BUSY.swap(true, SeqCst) {
        return;
    }
    let line = format!("{line}\n");
    let writes = move || {
        _ = io::stderr().write_all(line.as_bytes());
        BUSY.store(false, SeqCst);
    };
    if thread::Builder::new().spawn(writes).is_err() {
        BUSY.store(false, SeqCst);
    }
}

/// The last words of a process: they get a moment to go out, and no more.
pub fn say_last(line: &str) {
    let idle = || {
        let start = Instant::now();
        while BUSY.load(SeqCst) && start.elapsed() < Duration::from_secs(1) {
            thread::sleep(Duration::from_millis(2));
        }
    };
    idle();
    say(line);
    idle();
}
