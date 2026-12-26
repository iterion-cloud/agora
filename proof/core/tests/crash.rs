//! Kills the client at every durable step, starts it again, and checks the group.
use proof_core::{
    awslc::AwsLc,
    client::{Change, Client, Directory, Mute, Verdict},
    relay::FileRelay,
};
use std::{
    path::Path,
    process::Command,
    sync::atomic::{AtomicI64, AtomicUsize, Ordering},
};

const CHILD: &str = env!("CARGO_BIN_EXE_crash-child");

fn fixture(at: &Path) {
    let dir = Directory::default();
    let mut a = Client::open(&at.join("a"), "a", AwsLc, dir.clone()).unwrap();
    let b = Client::open(&at.join("b"), "b", AwsLc, dir.clone()).unwrap();
    let c = Client::open(&at.join("c"), "c", AwsLc, dir.clone()).unwrap();
    let mut relay = FileRelay::open(at.join("relay.jsonl"));
    a.create(&["a".to_string(), "b".into()].into()).unwrap();
    a.change(&mut relay, Change::Add(vec![b.key_package().unwrap(), c.key_package().unwrap()]))
        .unwrap();
    a.sync(&relay).unwrap();
    b.sync(&relay).unwrap();
    c.sync(&relay).unwrap();
    let keys: Vec<_> = dir.read().unwrap().clone().into_iter().collect();
    std::fs::write(at.join("keys.json"), serde_json::to_vec(&keys).unwrap()).unwrap();
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for f in std::fs::read_dir(from).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
    }
}

fn child(at: &Path, die: i64, transactions: bool) -> (bool, String) {
    let mut c = Command::new(CHILD);
    c.arg(at).arg(die.to_string());
    if !transactions {
        c.env("NO_TRANSACTION", "1");
    }
    let o = c.output().unwrap();
    let text = if o.status.success() { o.stdout } else { o.stderr };
    (o.status.success(), String::from_utf8_lossy(&text).trim().to_string())
}

/// What the other members see once `b` has finished.
fn check(at: &Path) -> Result<(), String> {
    let keys: Vec<(String, Vec<u8>)> =
        serde_json::from_slice(&std::fs::read(at.join("keys.json")).unwrap()).unwrap();
    let dir = Directory::default();
    dir.write().unwrap().extend(keys);
    let relay = FileRelay::open(at.join("relay.jsonl"));
    let open = |id: &str| Client::open(&at.join(id), id, AwsLc, dir.clone()).unwrap();
    let (a, b, c) = (open("a"), open("b"), open("c"));
    let seen = a.sync(&relay)?;
    if seen.iter().any(|(_, v)| matches!(v, Verdict::Unreadable | Verdict::Muted)) {
        return Err(format!("a cannot read everything: {seen:?}"));
    }
    b.sync(&relay)?;
    c.sync(&relay)?;
    let want = ["note 1", "note 3", "note 5"];
    if a.notes() != want || b.notes() != want || c.notes() != want[..2] {
        return Err(format!("a {:?}, b {:?}, c {:?}", a.notes(), b.notes(), c.notes()));
    }
    if a.state() != b.state() {
        return Err("two epochs".into());
    }
    if !matches!(c.muted()?, Some(Mute::Removed { .. })) {
        return Err("c is still there".into());
    }
    Ok(())
}

fn campaign(transactions: bool) -> (i64, Vec<(i64, String)>) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("base");
    std::fs::create_dir(&base).unwrap();
    fixture(&base);
    let whole = tmp.path().join("whole");
    copy(&base, &whole);
    let (ok, total) = child(&whole, 0, transactions);
    assert!(ok, "{total}");
    check(&whole).unwrap();
    let total: i64 = total.parse().unwrap();
    let next = AtomicI64::new(1);
    let died = AtomicUsize::new(0);
    let bad = std::sync::Mutex::new(vec![]);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    if n > total {
                        return;
                    }
                    let at = tmp.path().join(n.to_string());
                    copy(&base, &at);
                    let (survived, _) = child(&at, n, transactions);
                    died.fetch_add(usize::from(!survived), Ordering::SeqCst);
                    let (ok, why) = child(&at, 0, transactions);
                    let r = if ok {
                        std::panic::catch_unwind(|| check(&at)).unwrap_or(Err("panic".into()))
                    } else {
                        Err(why)
                    };
                    if let Err(e) = r {
                        bad.lock().unwrap().push((n, e));
                    }
                }
            });
        }
    });
    assert_eq!(died.into_inner() as i64, total, "every run was really cut short");
    (total, bad.into_inner().unwrap())
}

#[test]
fn a_crash_at_any_write_loses_nothing() {
    let (total, bad) = campaign(true);
    println!("{total} places to die, {} broken", bad.len());
    assert!(total > 50);
    assert!(bad.is_empty(), "{bad:?}");
}

/// The same campaign without transactions: the test above can fail.
#[test]
fn without_transactions_the_same_crashes_break_the_group() {
    let (total, bad) = campaign(false);
    println!("{total} places to die, {} broken", bad.len());
    let mut kinds: Vec<_> = bad.iter().map(|(_, e)| e.chars().take(70).collect::<String>()).collect();
    kinds.sort();
    kinds.dedup();
    kinds.iter().take(12).for_each(|k| println!("  {k}"));
    assert!(!bad.is_empty());
}
