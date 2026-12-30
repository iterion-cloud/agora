//! Who is at the other end of the socket. The kernel says it, never the program.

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

    let pid = getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)?.pid();
    let link = format!("/proc/{pid}/cwd");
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

    let pid = getsockopt(stream, nix::sys::socket::sockopt::LocalPeerPid)?;
    let pid = Pid::from_u32(pid.try_into().map_err(io::Error::other)?);
    let mut system = System::new().map_err(io::Error::other)?;
    let only = ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, only);
    let path = system.process(pid).and_then(|p| p.cwd()).filter(|p| p.is_absolute());
    path.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no such process"))?.canonicalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second account is not at hand in a test: only the comparison is tried.
    #[test]
    fn another_account_is_refused() {
        assert!(same(1000, 1000).is_ok());
        assert_eq!(same(1001, 1000).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(same(0, 1000).unwrap_err().kind(), ErrorKind::PermissionDenied);
    }
}
