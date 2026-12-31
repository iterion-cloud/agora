//! Serves the empty page, to look at it: `cargo run -p agora-desk --example shell -- DIRECTORY`.
//! The directory is closed to other accounts, and the passphrase is `open sesame`.
use agora_desk::{Page, Program, Vault};
use std::{io, path::Path, thread::sleep, time::Instant};

struct Shell;
impl Vault for Shell {
    fn opens(&self, passphrase: &[u8]) -> Result<bool, String> {
        Ok(passphrase == b"open sesame")
    }
}
impl Program for Shell {
    fn act(&self, name: &str, _: &[u8]) -> Result<Vec<u8>, String> {
        Err(format!("nothing answers to {name:?}"))
    }
    fn news(&self, _: u64, until: Instant) -> Result<Option<(u64, Vec<u8>)>, String> {
        sleep(until.saturating_duration_since(Instant::now()));
        Ok(None)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args_os().nth(1).ok_or("give a directory")?;
    let show = |address: &str| -> io::Result<()> {
        println!("{address}");
        Ok(())
    };
    match Page::open(Path::new(&root), show)? {
        Some(page) => match page.serve(&Shell, &Shell, show)? {},
        None => Ok(()),
    }
}
