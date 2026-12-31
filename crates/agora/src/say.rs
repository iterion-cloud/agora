//! The error output. It may be closed, and nobody may read it.

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use std::{
    io::{self, Write},
    os::fd::AsFd,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};

/// What a pipe with any room left takes at once.
const ROOM: usize = nix::libc::PIPE_BUF;

static BUSY: AtomicBool = AtomicBool::new(false);

/// One line at a time, on a thread of its own. When nobody reads it, the next ones are
/// dropped, and nothing waits.
pub fn say(line: &str) {
    _ = said(line);
}

/// False when no thread is left to say it.
fn said(line: &str) -> bool {
    if BUSY.swap(true, SeqCst) {
        return true;
    }
    let line = format!("{line}\n");
    let writes = move || {
        _ = io::stderr().write_all(line.as_bytes());
        BUSY.store(false, SeqCst);
    };
    let started = thread::Builder::new().spawn(writes).is_ok();
    if !started {
        BUSY.store(false, SeqCst);
    }
    started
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
    // With room, nothing can make it wait, and no other thread has to get its turn in time.
    let out = io::stderr();
    let mut room = [PollFd::new(out.as_fd(), PollFlags::POLLOUT)];
    if line.len() < ROOM && poll(&mut room, PollTimeout::ZERO).is_ok_and(|n| n > 0) {
        _ = io::stderr().write_all(format!("{line}\n").as_bytes());
        return;
    }
    if !said(line) {
        // Nothing can wait in its place: it writes only if there is room, and no more than the
        // room that is sure.
        let out = io::stderr();
        let mut room = [PollFd::new(out.as_fd(), PollFlags::POLLOUT)];
        if poll(&mut room, PollTimeout::from(1000_u16)).is_ok_and(|n| n > 0) {
            let start = &line[..line.floor_char_boundary(ROOM - 1)];
            _ = io::stderr().write_all(format!("{start}\n").as_bytes());
        }
    }
    idle();
}
