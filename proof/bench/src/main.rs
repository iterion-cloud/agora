//! Sizes and timings: `proof-bench <awslc|rustcrypto> <devices>`.
//!
//! Every operation goes through the SQLite file, group state loaded and saved
//! each time, so these are upper bounds for a daemon that keeps it in memory.
use openmls_rust_crypto::RustCrypto;
use proof_core::{
    awslc::AwsLc,
    client::{Backend, Change, Client, Directory},
    relay::{Body, Draft, MemRelay, Relay},
};
use std::time::Instant;

fn cpu_ms() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid, writable timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}

/// Median wall clock and median CPU time, in milliseconds.
fn time<T>(runs: usize, mut f: impl FnMut() -> T) -> (f64, f64) {
    let (mut wall, mut cpu) = (vec![], vec![]);
    for _ in 0..runs {
        let (w, c) = (Instant::now(), cpu_ms());
        std::hint::black_box(f());
        cpu.push(cpu_ms() - c);
        wall.push(w.elapsed().as_secs_f64() * 1e3);
    }
    wall.sort_by(f64::total_cmp);
    cpu.sort_by(f64::total_cmp);
    (wall[runs / 2], cpu[runs / 2])
}

fn mls(d: &Draft) -> usize {
    match &d.body {
        Body::Commit(b) | Body::App(b) => b.len(),
        Body::Welcome { bytes, .. } => bytes.len(),
        _ => 0,
    }
}

fn stored<C: Backend>(c: &Client<C>) -> i64 {
    let mut q = c
        .conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'openmls_%'")
        .unwrap();
    let names: Vec<String> = q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    let mut total = 0i64;
    for n in names {
        let mut q = c.conn.prepare(&format!("SELECT * FROM \"{n}\"")).unwrap();
        let cols = q.column_count();
        let mut rows = q.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            for i in 0..cols {
                if let rusqlite::types::ValueRef::Blob(b) = r.get_ref(i).unwrap() {
                    total += b.len() as i64;
                }
            }
        }
    }
    total
}

fn measure<C: Backend + Sync>(
    label: &str,
    all: &mut [Client<C>],
    relay: &mut MemRelay,
    newcomer: &Client<C>,
) {
    let n = all.len();
    let (a, rest) = all.split_first_mut().unwrap();
    let b = &mut rest[n / 2];
    a.sync(relay).unwrap();
    b.sync(relay).unwrap();
    let ms = |t: (f64, f64)| format!("{:6.1} ms ({:5.1} cpu)", t.0, t.1);

    println!("  [{label}] state on disk {} KB", stored(a) / 1000);
    println!("    load the group      {}", ms(time(9, || a.group().unwrap())));
    let text = "x".repeat(200);
    let mut size = 0;
    let t = time(9, || {
        let uid = a.note(&text).unwrap();
        let d = a.seal(&uid).unwrap();
        size = mls(&d);
        relay.append(d).unwrap();
    });
    println!("    write a note        {}   {:7.1} KB for 200 characters", ms(t), size as f64 / 1e3);
    println!("    read a note         {}", ms(time(9, || b.sync_some(relay, 1).unwrap())));
    b.sync(relay).unwrap();
    a.flush(relay).unwrap();

    let mut size = 0;
    let (mut make, mut apply) = ((0.0, 0.0), (0.0, 0.0));
    for _ in 0..3 {
        make = time(1, || size = mls(&a.propose(Change::Refresh).unwrap()));
        a.flush(relay).unwrap();
        apply = time(1, || b.sync(relay).unwrap());
    }
    println!("    make a change       {}   {:7.1} KB", ms(make), size as f64 / 1e3);
    println!("    apply it            {}", ms(apply));

    let kp = newcomer.key_package().unwrap();
    let t = time(1, || size = mls(&a.propose(Change::Add(vec![kp.clone()])).unwrap()));
    a.flush(relay).unwrap();
    let w = relay
        .log
        .iter()
        .rev()
        .find(|e| matches!(e.draft.body, Body::Welcome { .. }))
        .map(|e| mls(&e.draft))
        .unwrap();
    println!("    add a device        {}   {:7.1} KB", ms(t), size as f64 / 1e3);
    let last = relay.log.len();
    newcomer.sync_some(relay, last - 1 - newcomer.head().unwrap().seq as usize).unwrap();
    let t = time(1, || newcomer.sync(relay).unwrap());
    println!("    join                {}   {:7.1} KB of welcome", ms(t), w as f64 / 1e3);
    b.sync(relay).unwrap();
    let t = time(1, || size = mls(&a.propose(Change::Remove(vec![newcomer.id.clone()])).unwrap()));
    println!("    remove a device     {}   {:7.1} KB", ms(t), size as f64 / 1e3);
    a.flush(relay).unwrap();
    let t = time(1, || b.sync(relay).unwrap());
    println!("    apply the removal   {}", ms(t));
    assert_eq!(a.state(), b.state());
}

fn run<C: Backend + Sync + Send>(n: usize, mk: impl Fn() -> C) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = Directory::default();
    let open = |id: String| Client::open(&tmp.path().join(&id), &id, mk(), dir.clone()).unwrap();
    let mut all: Vec<_> = (0..n).map(|i| open(format!("d{i:03}"))).collect();
    let mut relay = MemRelay::new();
    let everyone = all.iter().map(|c| c.id.clone()).collect();
    all[0].create(&everyone).unwrap();
    let kps: Vec<_> = all[1..].iter().map(|c| c.key_package().unwrap()).collect();
    println!("  key package {} KB", {
        use openmls::prelude::tls_codec::Serialize as _;
        kps[0].tls_serialize_detached().unwrap().len() as f64 / 1e3
    });
    all[0].change(&mut relay, Change::Add(kps)).unwrap();
    let extra = [open("new1".into()), open("new2".into())];
    let sync_all = |v: &mut [Client<C>], relay: &MemRelay| {
        let size = v.len().div_ceil(6).max(1);
        std::thread::scope(|s| {
            for part in v.chunks_mut(size) {
                s.spawn(move || part.iter().for_each(|c| drop(c.sync(relay).unwrap())));
            }
        });
    };
    sync_all(&mut all, &relay);
    measure("just added in one go", &mut all, &mut relay, &extra[0]);
    // One change per pair of devices fills every inner node of the tree.
    for i in (0..n).step_by(2) {
        sync_all(&mut all[i..], &relay);
        all[i].change(&mut relay, Change::Refresh).unwrap();
    }
    measure("settled", &mut all, &mut relay, &extra[1]);
}

fn main() {
    let which = std::env::args().nth(1).expect("backend");
    let n: usize = std::env::args().nth(2).expect("devices").parse().expect("number");
    println!("{which}, {n} devices");
    match which.as_str() {
        "awslc" => run(n, || AwsLc),
        "rustcrypto" => run(n, RustCrypto::default),
        _ => panic!("unknown backend"),
    }
}
