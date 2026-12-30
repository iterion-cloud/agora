//! Which account is at the other end of a connection of this machine.
use std::{io, net::SocketAddr};

/// Whether another account opened this connection to our port. Linux says it. Elsewhere nothing
/// does without unsafe code, and the answer is always no.
#[cfg(not(target_os = "linux"))]
pub fn is_stranger(_: SocketAddr, _: u16, _: u32) -> io::Result<bool> {
    Ok(false)
}

/// Whether another account opened this connection to our port. A connection that the kernel does
/// not list any more counts as one.
#[cfg(target_os = "linux")]
pub fn is_stranger(peer: SocketAddr, port: u16, owner: u32) -> io::Result<bool> {
    use std::{fs, io::ErrorKind, net::Ipv4Addr};
    let SocketAddr::V4(peer) = peer else { return Ok(true) };
    // As the kernel writes them: the address in the order of the machine.
    let end = |ip: &Ipv4Addr, port| format!("{:08X}:{port:04X}", u32::from_ne_bytes(ip.octets()));
    let (theirs, ours) = (end(peer.ip(), peer.port()), end(&Ipv4Addr::LOCALHOST, port));
    // A program can reach an IPv4 address from an IPv6 socket: the same address ends the longer one.
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let table = match fs::read_to_string(table) {
            Err(e) if e.kind() == ErrorKind::NotFound && table.ends_with('6') => continue,
            table => table?,
        };
        for line in table.lines() {
            let fields: Vec<_> = line.split_ascii_whitespace().take(8).collect();
            if let [_, local, remote, _, _, _, _, account] = fields[..]
                && local.ends_with(&theirs)
                && remote.ends_with(&ours)
            {
                return Ok(account.parse() != Ok(owner));
            }
        }
    }
    Ok(true)
}
