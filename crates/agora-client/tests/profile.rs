//! Reader-only microbenchmark. Run with `cargo test --release -p agora-client
//! --features profiling --test profile -- --ignored --nocapture`. Each JSON
//! line covers eight confirmed notes. Stage durations include nested stages.
#![cfg(all(unix, feature = "profiling"))]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod crowd;
mod pair;

use agora_awslc::AwsLc;
use agora_client::{
    Client, Error, Provider, Transport,
    profile::{self, Stage},
};
use agora_contract::{
    directory::Level,
    frame::{Detail, Point},
    policy::Class,
    relay::{Append, Entry, Page, Progress, Slot},
};
use agora_core::{group::Identity, ids};
use common::{Grown, at, clock, code, kept, person};
use crowd::Member;
use pair::{Host, Link, host, made, now, people};
use std::{
    fs,
    time::{Duration, Instant},
};

const NOTES: usize = 8;
const NOTE_BYTES: usize = 1024;

// Number entries locally: one invitation to 99 peers can exceed the
// in-memory relay fixture's entry limit. Keep real signed entries and chain.
fn place(writer: &mut Member<'_>, append: Append) -> Entry {
    let entry = Entry {
        number: at(writer.chain.position().number.get() + 1),
        time: clock().try_into().unwrap(),
        device: writer.id.device.clone(),
        request: append.request,
        kind: append.kind,
        cites: append.cites,
        payload: append.payload,
    };
    writer.pass(&entry);
    entry
}

fn group(g: &mut Grown, devices: usize) -> (Member<'_>, Host<'_>) {
    let mut guests = Vec::new();
    for _ in 2..devices {
        let device = person(Level::Separate);
        let who = ids::person(&AwsLc).unwrap();
        let line = g.ledger.enrol(&AwsLc, &g.admin.id, &g.organisation, &who, &device, &code());
        kept(line, &g.world, &mut g.ledger, &g.admin.id);
        let id = Identity { device: &device.id, pair: &device.key };
        let package = id.package(&Provider::default(), clock(), false).unwrap();
        guests.push((device.id, package));
    }

    let (alice, bob) = people(g);
    let b = Provider::default();
    let package = bob.package(&b, clock(), false).unwrap();
    let mut targets = vec![(bob.device, package.as_slice())];
    targets.extend(guests.iter().map(|(id, package)| (id, package.as_slice())));
    let (log, chain, a, mut first) = made(g, Class::Internal);
    let (change, welcome) = first.invite(&a, &alice, now(&g.ledger), &targets).unwrap();
    let mut writer = Member::new(g, alice, &g.ledger, &log, chain.position(), (a, first));
    let signed = writer.sign(Detail::Change, change);
    let change = place(&mut writer, signed);
    writer.group.apply_change(&writer.p, &g.ledger, &change).unwrap();
    let pos = writer.chain.position();
    let detail = Detail::Welcome {
        to: targets.iter().map(|(id, _)| (*id).clone()).collect(),
        change: Point { number: change.number, digest: pos.digest },
    };
    let signed = writer.sign(detail, welcome);
    let welcome = place(&mut writer, signed);
    assert!(writer.group.settle(&writer.p, &g.ledger, &welcome).unwrap().is_none());
    let mut second = bob.join(&b, &log, &g.ledger, &change, pos, &welcome).unwrap();
    assert!(second.settle(&b, &g.ledger, &welcome).unwrap().is_none());
    let reader = host(g, bob, log, &writer.chain, b, second);
    (writer, reader)
}

struct Ready<'a> {
    link: Link<'a>,
    page: Vec<u8>,
}

impl Transport for Ready<'_> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        if method == "GET" && path.contains("/entries?after=") {
            return Ok((200, self.page.clone()));
        }
        self.link.request(method, path, body)
    }
}

fn ready(writer: &mut Member<'_>, client: &mut Client, notes: &[String]) {
    let mut entries = Vec::new();
    for text in notes {
        let append = writer.try_say(text).unwrap();
        entries.push(Slot::Entry(place(writer, append)));
    }
    let page = Page { entries, last: writer.chain.position().number };
    let source = Ready {
        link: Link::new(writer.g, &writer.g.member.id),
        page: serde_json::to_vec(&page).unwrap(),
    };
    assert_eq!(client.pull(&source).unwrap(), Progress::More);
    assert_eq!(client.pull(&source).unwrap(), Progress::CaughtUp);
}

#[test]
#[ignore = "release microbenchmark with a durable store and up to 100 real group members"]
fn eight_ready_notes() {
    for devices in [2, 16, 100] {
        let mut g = Grown::new();
        let (mut writer, mut reader) = group(&mut g, devices);
        // Warm both paths, then alternate which one gets the next eight notes.
        // Never roll a store or an MLS sender back to repeat a measurement.
        for repetition in 0..=3 {
            for batch_size in if repetition % 2 == 0 { [1, NOTES] } else { [NOTES, 1] } {
                let start = writer.chain.position().number.get() + 1;
                let notes = (start..start + NOTES as u64)
                    .map(|n| format!("{n:0NOTE_BYTES$}"))
                    .collect::<Vec<_>>();
                let client = reader.client();
                ready(&mut writer, client, &notes);
                let mut reads = Vec::with_capacity(NOTES);
                let _ = profile::take();
                let started = Instant::now();
                if batch_size == 1 {
                    for _ in 0..NOTES {
                        let read = client.consume(&writer.ledger, |_, read| Ok(read)).unwrap();
                        reads.push(read.unwrap());
                    }
                } else {
                    let batch = client
                        .consume_batch(&writer.ledger, batch_size, Duration::MAX, Ok)
                        .unwrap()
                        .unwrap();
                    reads.extend(batch.into_iter().map(|(_, read)| read));
                }
                let elapsed = started.elapsed();
                let stages = profile::take();
                assert_eq!(reads.len(), NOTES);
                for (read, text) in reads.into_iter().zip(notes) {
                    assert!(read == agora_client::Read::Note(text.into_bytes()));
                }
                assert_eq!(stages[&Stage::Commit].calls, (NOTES / batch_size) as u64);
                assert_eq!(stages[&Stage::Settle].calls, NOTES as u64);
                assert!(!stages.contains_key(&Stage::Pull));
                if repetition > 0 {
                    let sample = serde_json::json!({
                        "devices": devices, "batch_size": batch_size, "repetition": repetition,
                        "notes": NOTES, "note_bytes": NOTE_BYTES,
                        "elapsed_ns": elapsed.as_nanos(), "stages": stages,
                    });
                    println!("{sample}");
                }
            }
        }
        drop(reader.client.take());
        fs::remove_dir_all(reader.dir).unwrap();
    }
}
