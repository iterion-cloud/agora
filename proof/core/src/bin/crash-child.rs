//! Runs a fixed script as device `b`, and may be told to die on the way.
//! Started again, it goes on from what is on disk.
use proof_core::{
    awslc::AwsLc,
    client::{Change, Client, Directory, crash},
    relay::FileRelay,
};
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("folder"));
    let die: i64 = std::env::args().nth(2).expect("step").parse().expect("number");
    let known: Vec<(String, Vec<u8>)> =
        serde_json::from_slice(&std::fs::read(dir.join("keys.json")).unwrap()).unwrap();
    let keys = Directory::default();
    keys.write().unwrap().extend(known);
    let mut b = Client::open(&dir.join("b"), "b", AwsLc, keys).unwrap();
    b.transactions = std::env::var("NO_TRANSACTION").is_err();
    b.arm();
    let mut relay = FileRelay::open(dir.join("relay.jsonl"));
    if die > 0 {
        crash::at(die);
    }
    let run = |b: &mut Client<AwsLc>, relay: &mut FileRelay| -> Result<(), String> {
        b.flush(relay)?;
        for n in 1..=5 {
            if b.step_done(n) {
                continue;
            }
            match n {
                2 => drop(b.propose_step(Some(n), Change::Refresh)?),
                4 => drop(b.propose_step(Some(n), Change::Remove(vec!["c".into()]))?),
                _ => b.note_step(n, &format!("note {n}"))?,
            }
            b.flush(relay)?;
        }
        Ok(())
    };
    if let Err(e) = run(&mut b, &mut relay) {
        eprintln!("{e}");
        std::process::exit(3);
    }
    println!("{}", crash::seen());
}
