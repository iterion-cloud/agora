//! Who is at the other end of the socket. The kernel says it, never the program.

use crate::server::Process;
use nix::{sys::socket::getsockopt, unistd::geteuid};
use std::{
    io::{self, ErrorKind},
    os::unix::net::UnixStream,
    path::PathBuf,
};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("the link with the daemon is written for Linux and macOS");

#[cfg(target_os = "linux")]
fn account(stream: &UnixStream) -> io::Result<u32> {
    Ok(getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)?.uid())
}

#[cfg(target_os = "macos")]
fn account(stream: &UnixStream) -> io::Result<u32> {
    Ok(getsockopt(stream, nix::sys::socket::sockopt::LocalPeerCred)?.uid())
}

/// The number of its process.
#[cfg(target_os = "linux")]
fn number(stream: &UnixStream) -> io::Result<u32> {
    let id = getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)?.pid();
    id.try_into().map_err(io::Error::other)
}

#[cfg(target_os = "macos")]
fn number(stream: &UnixStream) -> io::Result<u32> {
    let id = getsockopt(stream, nix::sys::socket::sockopt::LocalPeerPid)?;
    id.try_into().map_err(io::Error::other)
}

/// Refuses a program of another account.
pub(crate) fn same_account(stream: &UnixStream) -> io::Result<()> {
    same(account(stream)?, geteuid().as_raw())
}

fn same(theirs: u32, ours: u32) -> io::Result<()> {
    if theirs == ours {
        return Ok(());
    }
    Err(io::Error::new(ErrorKind::PermissionDenied, "the other end belongs to another account"))
}

/// The working directory of the program, without any link in it.
#[cfg(target_os = "linux")]
pub(crate) fn folder(stream: &UnixStream) -> io::Result<PathBuf> {
    use std::{fs, os::unix::fs::MetadataExt};

    let link = format!("/proc/{}/cwd", number(stream)?);
    let path = fs::read_link(&link)?;
    // A folder that is gone reads `<path> (deleted)`, and a program in a container
    // has paths of its own: neither may pass for a folder of this machine.
    let (theirs, ours) = (fs::metadata(&link)?, fs::metadata(&path)?);
    if (theirs.dev(), theirs.ino()) != (ours.dev(), ours.ino()) {
        return Err(io::Error::new(ErrorKind::NotFound, "that folder is another one here"));
    }
    Ok(path)
}

/// The working directory of the program, without any link in it.
#[cfg(target_os = "macos")]
pub(crate) fn folder(stream: &UnixStream) -> io::Result<PathBuf> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let pid = Pid::from_u32(number(stream)?);
    let mut system = System::new().map_err(io::Error::other)?;
    let only = ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, only);
    let path = system.process(pid).and_then(|p| p.cwd()).filter(|p| p.is_absolute());
    path.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no such process"))?.canonicalize()
}

/// How far above it looks. A shell or two can stand between a program and what it starts.
const ABOVE: usize = 4;

/// The processes above the program, the nearest first, as far as the kernel tells.
pub(crate) fn above(stream: &UnixStream) -> Vec<Process> {
    let mut above = vec![];
    let mut below = number(stream).ok().and_then(parent);
    while let Some((id, child)) = below.filter(|_| above.len() < ABOVE) {
        below = parent(id);
        // The parent has ended when the one that has its number starts after the child.
        let Some((_, start)) = below.filter(|(_, start)| *start <= child) else { break };
        above.push(Process { id, start });
    }
    above
}

/// The number of the parent of this process, and when this process started.
#[cfg(target_os = "linux")]
fn parent(id: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read(format!("/proc/{id}/stat")).ok()?;
    // The name of the program is in parentheses, and can hold any byte.
    let name = stat.iter().rposition(|b| *b == b')')?;
    let fields: Vec<_> = str::from_utf8(&stat[name..]).ok()?.split(' ').collect();
    Some((fields.get(2)?.parse().ok()?, fields.get(20)?.parse().ok()?))
}

/// The number of the parent of this process, and when this process started.
#[cfg(target_os = "macos")]
fn parent(id: u32) -> Option<(u32, u64)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let (pid, mut system) = (Pid::from_u32(id), System::new().ok()?);
    let only = ProcessRefreshKind::nothing();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, only);
    let process = system.process(pid)?;
    Some((process.parent()?.as_u32(), process.start_time()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process::Command, thread::sleep, time::Duration};

    /// Another process can have its number later, and then not its start.
    #[test]
    fn a_process_has_a_parent_and_a_start() {
        let begins = || Command::new("/bin/sleep").arg("20").spawn().unwrap();
        let first = begins();
        // macOS counts these in seconds.
        sleep(Duration::from_millis(if cfg!(target_os = "macos") { 1100 } else { 50 }));
        let mut both = [first, begins()];
        let [first, second] = both.each_ref().map(|child| parent(child.id()).unwrap());
        assert_eq!((first.0, second.0), (std::process::id(), std::process::id()));
        assert!(first.1 < second.1, "{first:?} {second:?}");
        both.iter_mut().for_each(|child| child.kill().and(child.wait().map(drop)).unwrap());
        // This process made the two ends.
        let above = above(&UnixStream::pair().unwrap().0);
        assert_eq!(above[0].id, parent(std::process::id()).unwrap().0);
        assert!(above.len() <= ABOVE && above.is_sorted_by(|one, other| one.start >= other.start));
    }

    /// A second account is not at hand in a test: only the comparison is tried.
    #[test]
    fn another_account_is_refused() {
        assert!(same(1000, 1000).is_ok());
        assert_eq!(same(1001, 1000).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(same(0, 1000).unwrap_err().kind(), ErrorKind::PermissionDenied);
    }
}
