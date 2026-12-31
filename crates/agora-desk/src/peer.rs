//! Which account is at the other end of a connection of this machine.
use std::{
    io,
    net::{SocketAddr, TcpStream},
};

/// Whether our account opened this connection to our port. Linux says it. Elsewhere nothing does
/// without unsafe code, and the answer is always yes.
#[cfg(not(target_os = "linux"))]
pub fn is_ours(_: &TcpStream, _: SocketAddr, _: u16, _: u32) -> io::Result<bool> {
    Ok(true)
}

/// Whether our account opened this connection to our port. A peer that has left is nobody.
#[cfg(target_os = "linux")]
pub fn is_ours(stream: &TcpStream, peer: SocketAddr, port: u16, owner: u32) -> io::Result<bool> {
    use std::{fs::File, io::BufReader, io::ErrorKind};
    let mut found = None;
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let table = match File::open(table) {
            Err(e) if e.kind() == ErrorKind::NotFound && table.ends_with('6') => continue,
            table => BufReader::new(table?),
        };
        found = account(table, peer, port)?;
        if found.is_some() {
            break;
        }
    }
    // Only a connection that was reset leaves its two ends to another one. This one is whole
    // after the reading, so the line that was read is its own.
    Ok(found == Some(owner) && stream.take_error()?.is_none())
}

/// The account of the socket that is connected from `peer` to our port, in a table of the kernel.
#[cfg(target_os = "linux")]
pub fn account(
    mut table: impl io::BufRead,
    peer: SocketAddr,
    port: u16,
) -> io::Result<Option<u32>> {
    use std::net::Ipv4Addr;
    /// How the kernel writes `ESTABLISHED`. In any other state, the socket can be one that tries
    /// to connect from the port of a connection that waits here already.
    const CONNECTED: &str = "01";
    let SocketAddr::V4(peer) = peer else { return Ok(None) };
    // The address is written in the order of the machine.
    let end = |ip: &Ipv4Addr, port| format!("{:08X}:{port:04X}", u32::from_ne_bytes(ip.octets()));
    let (theirs, ours) = (end(peer.ip(), peer.port()), end(&Ipv4Addr::LOCALHOST, port));
    let mut line = String::new();
    while table.read_line(&mut line)? > 0 {
        let mut fields = line.split_ascii_whitespace().skip(1);
        // A program can reach an IPv4 address from an IPv6 socket: the same address ends the
        // longer one.
        if fields.next().is_some_and(|local| local.ends_with(&theirs))
            && fields.next().is_some_and(|remote| remote.ends_with(&ours))
            && fields.next() == Some(CONNECTED)
        {
            return Ok(fields.nth(3).and_then(|account| account.parse().ok()));
        }
        line.clear();
    }
    Ok(None)
}
