use super::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::{self, DirBuilder, File, Permissions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

const PHRASE: &[u8] = b"correct horse battery staple";
const GIVEN: [u8; 32] = [7; 32];
const NAME: &str = "device-of-the-test";
const SEED: &[u8] = b"a seed that nobody else may read";

thread_local! {
    static STOP: Cell<Option<&'static str>> = const { Cell::new(None) };
    static FAIL: Cell<Option<(&'static str, i32)>> = const { Cell::new(None) };
    static STEPS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static MEANWHILE: RefCell<Option<Meanwhile>> = const { RefCell::new(None) };
}
type Meanwhile = (&'static str, Box<dyn FnOnce()>);
/// Do this once, as soon as the step of this name is done.
pub fn meanwhile(here: &'static str, what: impl FnOnce() + 'static) {
    MEANWHILE.set(Some((here, Box::new(what))));
}
pub fn cut(here: &str) {
    if STOP.get() == Some(here) {
        STOP.set(None);
        panic!("the test stops the program at `{here}`");
    }
}
/// Does it, writes it down, then stops or fails there when a test asks. With `no ` before the
/// name, it fails and nothing is done.
pub fn step(here: &str, run: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
    let refused = |(point, _): &(&str, i32)| point.strip_prefix("no ") == Some(here);
    if let Some((_, code)) = FAIL.get().filter(refused) {
        return Err(std::io::Error::from_raw_os_error(code));
    }
    run()?;
    STEPS.with_borrow_mut(|steps| steps.push(here.into()));
    if let Some((_, what)) = MEANWHILE.with_borrow_mut(|one| one.take_if(|(at, _)| *at == here)) {
        what();
    }
    cut(here);
    match FAIL.get() {
        Some((point, code)) if point == here => Err(std::io::Error::from_raw_os_error(code)),
        _ => Ok(()),
    }
}
/// Every step of this name answers this error of the system.
pub fn fail(how: Option<(&'static str, i32)>) {
    FAIL.set(how);
}
/// The steps since the last call.
pub fn steps() -> Vec<String> {
    STEPS.take()
}
/// Run this until it reaches the point, and drop what it held, as the end of a process does.
pub fn stop_at(point: &'static str, run: impl FnOnce()) {
    STOP.set(Some(point));
    assert!(catch_unwind(AssertUnwindSafe(run)).is_err(), "never reached {point}");
}

#[derive(Default)]
struct Fake {
    keys: Mutex<BTreeMap<String, Vec<u8>>>,
    refuse: Mutex<Option<fn() -> Error>>,
    deaf: Mutex<bool>,
    /// Keeps the key, and answers that it failed.
    says_no: Mutex<bool>,
    /// How many readings find a key before it is lost.
    readings: Mutex<Option<usize>>,
    /// When each key came, and how long the vault waits for it to be on the disk.
    came: Mutex<BTreeMap<String, Instant>>,
    settles: Mutex<Duration>,
    /// Loses each key this long after it came.
    loses_after: Mutex<Option<Duration>>,
    /// Runs while the keyring takes a key.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl Fake {
    fn new() -> &'static Self {
        Box::leak(Box::default())
    }
    fn entries(&self) -> Vec<String> {
        self.keys.lock().unwrap().keys().cloned().collect()
    }
    fn refuse(&self, why: Option<fn() -> Error>) {
        *self.refuse.lock().unwrap() = why;
    }
    /// End the keyring as a power cut does, when it writes its file this long after a change.
    fn cut_power(&self, writes_after: Duration) {
        let came = self.came.lock().unwrap();
        self.keys.lock().unwrap().retain(|entry, _| came[entry].elapsed() >= writes_after);
    }
    fn answer(&self) -> Result<(), Error> {
        self.refuse.lock().unwrap().map_or(Ok(()), |why| Err(why()))
    }
}
impl Keyring for Fake {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        self.answer()?;
        if let Some(left) = &mut *self.readings.lock().unwrap() {
            if *left == 0 {
                return Ok(None);
            }
            *left -= 1;
        }
        if let Some(after) = *self.loses_after.lock().unwrap()
            && self.came.lock().unwrap()[entry].elapsed() >= after
        {
            return Ok(None);
        }
        Ok(self.keys.lock().unwrap().get(entry).cloned().map(Zeroizing::new))
    }
    fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
        self.answer()?;
        if !*self.deaf.lock().unwrap() {
            self.keys.lock().unwrap().insert(entry.into(), key.to_vec());
            self.came.lock().unwrap().insert(entry.into(), Instant::now());
        }
        if let Some(run) = self.meanwhile.lock().unwrap().take() {
            run();
        }
        if *self.says_no.lock().unwrap() {
            return Err(Error::KeyringRefused("TimedOut".into()));
        }
        Ok(())
    }
    fn remove(&self, entry: &str) -> Result<(), Error> {
        self.answer()?;
        self.keys.lock().unwrap().remove(entry);
        Ok(())
    }
    fn settles(&self) -> Duration {
        *self.settles.lock().unwrap()
    }
}

/// A new private directory of the build tree.
pub fn root() -> PathBuf {
    let name = u128::from_be_bytes(random().unwrap());
    let root = std::env::current_exe().unwrap().with_file_name(format!("vault-{name:032x}"));
    DirBuilder::new().mode(0o700).create(&root).unwrap();
    root
}
fn made(key: Key, keyring: &'static Fake) -> (PathBuf, Vault) {
    let root = root();
    let mut vault = Vault::create_with(&root, NAME, key, keyring).unwrap();
    vault.put("seed", SEED).unwrap();
    (root, vault)
}
fn given() -> (PathBuf, Vault) {
    made(Key::Given(&GIVEN), Fake::new())
}
fn open(root: &Path, key: Key, keyring: &'static Fake) -> Result<Vault, Error> {
    Vault::open_with(root, NAME, key, keyring)
}
fn seed(vault: &Vault) -> Vec<u8> {
    vault.get("seed").unwrap().unwrap().to_vec()
}
pub fn listed(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}
fn write(root: &Path, bytes: &[u8]) {
    fs::write(root.join("vault"), bytes).unwrap();
}

#[test]
fn each_way_gives_the_entries_back() {
    for key in [Key::Keyring, Key::Passphrase(PHRASE), Key::Given(&GIVEN)] {
        let keyring = Fake::new();
        let (root, mut vault) = made(key, keyring);
        vault.put("empty", b"").unwrap();
        vault.put("token", b"one").unwrap();
        vault.put("token", b"two").unwrap();
        assert!(vault.remove("empty").unwrap());
        assert!(!vault.remove("empty").unwrap());
        drop(vault);
        assert_eq!(Vault::way_of(&root).unwrap(), key.way());
        let vault = open(&root, key, keyring).unwrap();
        assert_eq!(vault.way(), key.way());
        assert_eq!(vault.names().unwrap(), ["seed", "token"]);
        assert_eq!(seed(&vault), SEED);
        assert_eq!(vault.get("token").unwrap().unwrap()[..], *b"two");
        assert!(vault.get("empty").unwrap().is_none());
        assert_eq!(keyring.entries().len(), usize::from(key.way() == Way::Keyring));
    }
}

/// The file of an earlier build: the format does not move by accident.
#[test]
fn a_file_written_before_still_opens() {
    let root = root();
    let file: Vec<u8> = include_str!("passphrase.hex")
        .trim()
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    write(&root, &file);
    fs::set_permissions(root.join("vault"), Permissions::from_mode(0o600)).unwrap();
    assert_eq!(seed(&open(&root, Key::Passphrase(PHRASE), Fake::new()).unwrap()), SEED);
}

#[test]
fn a_wrong_key_and_an_altered_file_answer_alike() {
    let keyring = Fake::new();
    let (root, vault) = made(Key::Passphrase(PHRASE), keyring);
    drop(vault);
    let wrong = open(&root, Key::Passphrase(b"correct horse battery stapl"), keyring);
    assert!(matches!(wrong, Err(Error::Authentication)));
    let (root, vault) = given();
    drop(vault);
    let wrong = open(&root, Key::Given(&[8; 32]), keyring);
    assert!(matches!(wrong, Err(Error::Authentication)));
    let (root, vault) = made(Key::Keyring, keyring);
    drop(vault);
    keyring.keys.lock().unwrap().values_mut().for_each(|key| key[0] ^= 1);
    assert!(matches!(open(&root, Key::Keyring, keyring), Err(Error::Authentication)));
}

#[test]
fn another_way_is_named() {
    let (root, vault) = given();
    drop(vault);
    let asked = open(&root, Key::Passphrase(PHRASE), Fake::new());
    assert!(matches!(asked, Err(Error::OtherWay(Way::Given))));
}

#[test]
fn no_byte_of_the_file_can_change() {
    let (root, vault) = given();
    drop(vault);
    let file = fs::read(root.join("vault")).unwrap();
    let opened = || open(&root, Key::Given(&GIVEN), Fake::new());
    for at in 0..file.len() {
        let mut bytes = file.clone();
        bytes[at] ^= 1;
        write(&root, &bytes);
        assert!(opened().is_err(), "byte {at}");
    }
    // Costs in range, which this way does not use: only their authentication notices.
    let last = file.windows(12).position(costs_of).unwrap() + 11;
    let mut bytes = file.clone();
    bytes[last] += 1;
    write(&root, &bytes);
    assert!(Header::parse(&bytes).is_ok());
    assert!(matches!(opened(), Err(Error::Authentication)));
    for len in 0..file.len() {
        write(&root, &file[..len]);
        assert!(matches!(opened(), Err(Error::Format | Error::Authentication)), "{len} bytes");
    }
    write(&root, &[&file[..], &[0]].concat());
    assert!(matches!(opened(), Err(Error::Authentication)));
    write(&root, &file);
    assert_eq!(seed(&opened().unwrap()), SEED);
}
fn costs_of(window: &[u8]) -> bool {
    window == [0, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 4]
}

#[test]
fn a_hostile_header_costs_nothing() {
    let (root, vault) = made(Key::Passphrase(PHRASE), Fake::new());
    drop(vault);
    let file = fs::read(root.join("vault")).unwrap();
    let at = file.windows(12).position(costs_of).unwrap();
    let with = |cost: [u32; 3]| {
        let mut bytes = file.clone();
        let cost: Vec<u8> = cost.iter().flat_map(|n| n.to_be_bytes()).collect();
        bytes[at..at + 12].copy_from_slice(&cost);
        bytes
    };
    assert!(Header::parse(&with([256 * 1024, 12, 16])).is_ok());
    for cost in [
        [u32::MAX, 3, 4],
        [256 * 1024 + 1, 3, 4],
        [64 * 1024 - 1, 3, 4],
        [64 * 1024, 13, 4],
        [64 * 1024, 2, 4],
        [64 * 1024, 3, 17],
        [64 * 1024, 3, 3],
    ] {
        // Parsed first: a missing bound shows here, before it takes the memory.
        assert!(matches!(Header::parse(&with(cost)), Err(Error::Format)), "{cost:?}");
        write(&root, &with(cost));
        let opened = open(&root, Key::Passphrase(PHRASE), Fake::new());
        assert!(matches!(opened, Err(Error::Format)), "{cost:?}");
    }
}

/// Same key, same keyring: only the name tells the two vaults apart.
#[test]
fn another_vault_does_not_open_in_its_place() {
    let keyring = Fake::new();
    for key in [Key::Keyring, Key::Passphrase(PHRASE), Key::Given(&GIVEN)] {
        let (ours, vault) = made(key, keyring);
        drop(vault);
        let theirs = root();
        drop(Vault::create_with(&theirs, "another", key, keyring).unwrap());
        fs::copy(theirs.join("vault"), ours.join("vault")).unwrap();
        assert!(matches!(open(&ours, key, keyring), Err(Error::Authentication)));
        assert!(Vault::open_with(&ours, "another", key, keyring).is_ok());
    }
}

#[test]
fn nothing_repeats_between_writes() {
    let (root, mut vault) = given();
    let file = || fs::read(root.join("vault")).unwrap();
    let start = file().len() - (SEED.len() + 12 + 16) - 12;
    let nonce = || file()[start..start + 12].to_vec();
    let before = nonce();
    vault.put("seed", SEED).unwrap();
    assert_ne!(nonce(), before);
    let (_, other) = given();
    assert_ne!(vault.lid.header.entry(), other.lid.header.entry());
}

const REKEYS: [(Key, Key); 4] = [
    (Key::Keyring, Key::Passphrase(PHRASE)),
    (Key::Passphrase(PHRASE), Key::Given(&GIVEN)),
    (Key::Given(&GIVEN), Key::Keyring),
    (Key::Keyring, Key::Keyring),
];

#[test]
fn rekey_keeps_the_entries_and_ends_the_old_key() {
    for (from, to) in REKEYS {
        let keyring = Fake::new();
        let (root, mut vault) = made(from, keyring);
        let old = keyring.entries();
        vault.rekey(to).unwrap();
        assert_eq!((vault.way(), seed(&vault)), (to.way(), SEED.to_vec()));
        vault.put("after", b"").unwrap();
        drop(vault);
        assert_eq!(seed(&open(&root, to, keyring).unwrap()), SEED);
        assert_eq!(keyring.entries().len(), usize::from(to.way() == Way::Keyring));
        assert!(old.iter().all(|entry| !keyring.entries().contains(entry)));
    }
    let (root, mut vault) = given();
    vault.rekey(Key::Given(&[8; 32])).unwrap();
    drop(vault);
    let old = open(&root, Key::Given(&GIVEN), Fake::new());
    assert!(matches!(old, Err(Error::Authentication)));
}

#[test]
fn a_rekey_cut_anywhere_leaves_one_vault_that_opens() {
    for (from, to) in REKEYS {
        for point in ["created", "written", "synced", "kept", "renamed", "durable"] {
            if point == "kept" && to.way() != Way::Keyring {
                continue;
            }
            let keyring = Fake::new();
            let (root, mut vault) = made(from, keyring);
            stop_at(point, move || vault.rekey(to).unwrap());
            let key = if ["renamed", "durable"].contains(&point) { to } else { from };
            assert_eq!(Vault::way_of(&root).unwrap(), key.way(), "{point}");
            let mut vault = open(&root, key, keyring).expect(point);
            assert_eq!(seed(&vault), SEED);
            assert_eq!(listed(&root), ["vault"]);
            vault.rekey(to).unwrap();
            assert_eq!(seed(&vault), SEED);
        }
    }
}

#[test]
fn a_write_cut_anywhere_leaves_the_old_or_the_new() {
    for (point, expected) in
        [("created", SEED), ("written", SEED), ("synced", SEED), ("renamed", &b"new"[..])]
    {
        let (root, mut vault) = given();
        stop_at(point, move || vault.put("seed", b"new").unwrap());
        let vault = open(&root, Key::Given(&GIVEN), Fake::new()).unwrap();
        assert_eq!(seed(&vault), expected, "{point}");
        assert_eq!(listed(&root), ["vault"]);
    }
    let root = root();
    let create = || Vault::create_with(&root, NAME, Key::Given(&GIVEN), Fake::new());
    stop_at("synced", || _ = create());
    let opened = open(&root, Key::Given(&GIVEN), Fake::new());
    assert!(matches!(opened, Err(Error::Missing)));
    assert!(create().is_ok());
}

/// `/dev/null` cannot be synced, as a directory on a failing disk.
#[test]
fn the_old_key_stays_until_the_new_file_is_durable() {
    let keyring = Fake::new();
    let (root, mut vault) = made(Key::Keyring, keyring);
    let before = fs::read(root.join("vault")).unwrap();
    let real = std::mem::replace(&mut vault.dir.lock, File::open("/dev/null").unwrap());
    assert!(matches!(vault.rekey(Key::Given(&GIVEN)), Err(Error::Reopen)));
    assert!(matches!(vault.get("seed"), Err(Error::Reopen)));
    assert!(matches!(vault.put("seed", b""), Err(Error::Reopen)));
    drop((vault, real));
    assert_eq!(seed(&open(&root, Key::Given(&GIVEN), keyring).unwrap()), SEED);
    write(&root, &before);
    assert_eq!(seed(&open(&root, Key::Keyring, keyring).unwrap()), SEED);
}

#[test]
fn a_keyring_that_refuses_changes_nothing() {
    let refusals: [fn() -> Error; 3] =
        [|| Error::KeyringAbsent, || Error::KeyringLocked, || Error::KeyringRefused("no".into())];
    for why in refusals {
        let same = |e: Error| assert_eq!(e.to_string(), why().to_string());
        let keyring = Fake::new();
        let (kept, vault) = made(Key::Keyring, keyring);
        drop(vault);
        let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
        keyring.refuse(Some(why));
        same(open(&kept, Key::Keyring, keyring).unwrap_err());
        same(vault.rekey(Key::Keyring).unwrap_err());
        assert_eq!(seed(&vault), SEED);
        vault.put("after", b"").expect("the refused file is out of the way");
        drop(vault);
        assert_eq!(seed(&open(&root, Key::Given(&GIVEN), keyring).unwrap()), SEED);
        let new = self::root();
        same(Vault::create_with(&new, NAME, Key::Keyring, keyring).unwrap_err());
        assert!(matches!(Vault::way_of(&new), Err(Error::Missing)));
    }
}

#[test]
fn the_keyring_hears_nothing_of_a_file_that_cannot_be_written() {
    let keyring = Fake::new();
    let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
    fs::create_dir(root.join("vault.next")).unwrap();
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::Io(_))));
    assert!(keyring.entries().is_empty());
}

#[test]
fn a_keyring_that_forgets_is_not_trusted() {
    let keyring = Fake::new();
    let (root, vault) = made(Key::Keyring, keyring);
    drop(vault);
    keyring.keys.lock().unwrap().clear();
    assert!(matches!(open(&root, Key::Keyring, keyring), Err(Error::KeyringWithoutKey)));
    let (_, mut vault) = made(Key::Given(&GIVEN), keyring);
    *keyring.deaf.lock().unwrap() = true;
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::KeyringRefused(_))));
    assert_eq!((vault.way(), seed(&vault)), (Way::Given, SEED.to_vec()));
}

/// As KWallet, which answers from memory before it writes.
#[test]
fn a_keyring_that_writes_late_is_waited_for() {
    let writes_after = Duration::from_millis(300);
    let late = || {
        let keyring = Fake::new();
        *keyring.settles.lock().unwrap() = Duration::from_millis(400);
        keyring
    };
    let keyring = late();
    let root = root();
    drop(Vault::create_with(&root, NAME, Key::Keyring, keyring).unwrap());
    keyring.cut_power(writes_after);
    assert!(open(&root, Key::Keyring, keyring).is_ok(), "the key of a new vault is lost");
    for from in [Key::Given(&GIVEN), Key::Keyring] {
        let keyring = late();
        let (root, mut vault) = made(from, keyring);
        vault.rekey(Key::Keyring).unwrap();
        drop(vault);
        keyring.cut_power(writes_after);
        let vault = open(&root, Key::Keyring, keyring).expect("the new key is lost");
        assert_eq!(seed(&vault), SEED);
    }
}

#[test]
fn a_key_lost_during_the_wait_does_not_take_over() {
    let keyring = Fake::new();
    *keyring.settles.lock().unwrap() = Duration::from_millis(1);
    let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
    *keyring.readings.lock().unwrap() = Some(1);
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::KeyringRefused(_))));
    drop(vault);
    assert_eq!(seed(&open(&root, Key::Given(&GIVEN), keyring).unwrap()), SEED);
}

/// The first reading finds it, and the wait is what shows its loss.
#[test]
fn a_key_is_read_again_after_the_wait() {
    let keyring = Fake::new();
    let wait = Duration::from_millis(400);
    *keyring.settles.lock().unwrap() = wait;
    let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
    *keyring.loses_after.lock().unwrap() = Some(wait);
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::KeyringRefused(_))));
    drop(vault);
    assert_eq!(seed(&open(&root, Key::Given(&GIVEN), keyring).unwrap()), SEED);
}

/// The power goes as soon as the new file is in place.
#[test]
fn the_file_waits_for_its_key() {
    let keyring = Fake::new();
    *keyring.settles.lock().unwrap() = Duration::from_millis(400);
    let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
    stop_at("renamed", move || vault.rekey(Key::Keyring).unwrap());
    keyring.cut_power(Duration::from_millis(300));
    assert!(open(&root, Key::Keyring, keyring).is_ok(), "the file came before its key");
}

/// A rename over a network can be done, and answer an error.
#[test]
fn a_key_whose_file_is_in_place_stays() {
    let keyring = Fake::new();
    let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
    let [next, file] = ["vault.next", "vault"].map(|name| root.join(name));
    let renames = move || fs::rename(next, file).unwrap();
    *keyring.meanwhile.lock().unwrap() = Some(Box::new(renames));
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::Reopen)));
    drop(vault);
    assert_eq!(seed(&open(&root, Key::Keyring, keyring).unwrap()), SEED);
}

/// Someone puts a copy back while the keyring takes its time.
#[test]
fn a_vault_that_comes_meanwhile_keeps_its_place() {
    let keyring = Fake::new();
    let (before, vault) = made(Key::Given(&GIVEN), keyring);
    drop(vault);
    let root = root();
    let file = root.join("vault");
    let copies = move || _ = fs::copy(before.join("vault"), file).unwrap();
    *keyring.meanwhile.lock().unwrap() = Some(Box::new(copies));
    let made = Vault::create_with(&root, NAME, Key::Keyring, keyring);
    assert!(matches!(made, Err(Error::Exists)));
    assert!(keyring.entries().is_empty());
    assert_eq!(seed(&open(&root, Key::Given(&GIVEN), keyring).unwrap()), SEED);
}

#[cfg(target_os = "linux")]
#[test]
fn the_real_keyring_gets_more_time_than_kwallet_takes() {
    assert!(System.settles() > Duration::from_secs(5));
}

#[test]
fn a_change_that_fails_leaves_no_key() {
    let failing: [fn(&Fake); 2] = [
        |keyring| *keyring.says_no.lock().unwrap() = true,
        |keyring| *keyring.readings.lock().unwrap() = Some(0),
    ];
    for fail in failing {
        let keyring = Fake::new();
        let (_, mut vault) = made(Key::Given(&GIVEN), keyring);
        fail(keyring);
        assert!(matches!(vault.rekey(Key::Keyring), Err(Error::KeyringRefused(_))));
        assert!(keyring.entries().is_empty());
        let made = Vault::create_with(&root(), NAME, Key::Keyring, keyring);
        assert!(matches!(made, Err(Error::KeyringRefused(_))));
        assert!(keyring.entries().is_empty());
        assert_eq!(seed(&vault), SEED);
    }
}

/// The other directory holds the same two files: only its identity tells.
#[test]
fn a_directory_replaced_while_the_keyring_answers_is_refused() {
    let keyring = Fake::new();
    let (root, mut vault) = made(Key::Given(&GIVEN), keyring);
    let before = fs::read(root.join("vault")).unwrap();
    let (place, away) = (root.clone(), root.with_extension("away"));
    *keyring.meanwhile.lock().unwrap() = Some(Box::new(move || {
        fs::rename(&place, &away).unwrap();
        DirBuilder::new().mode(0o700).create(&place).unwrap();
        for file in ["vault", "vault.next"] {
            fs::copy(away.join(file), place.join(file)).unwrap();
        }
    }));
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::Replaced)));
    assert_eq!(fs::read(root.join("vault")).unwrap(), before);
    assert!(keyring.entries().is_empty());
}

/// The new file is in place: without its key, nothing would open.
#[test]
fn a_change_that_may_not_be_durable_keeps_both_keys() {
    let keyring = Fake::new();
    let (root, mut vault) = made(Key::Keyring, keyring);
    let real = std::mem::replace(&mut vault.dir.lock, File::open("/dev/null").unwrap());
    assert!(matches!(vault.rekey(Key::Keyring), Err(Error::Reopen)));
    drop((vault, real));
    assert_eq!(keyring.entries().len(), 2);
    assert_eq!(seed(&open(&root, Key::Keyring, keyring).unwrap()), SEED);
}

/// `docs/vault.md` tells a person where to read it.
#[test]
fn the_file_tells_which_key_is_its_own() {
    let keyring = Fake::new();
    let (root, _vault) = made(Key::Keyring, keyring);
    let file = fs::read(root.join("vault")).unwrap();
    let id: String = file[49..65].iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(keyring.entries(), [id]);
}

/// A key that moves with its owner leaves a copy at each place.
#[test]
fn the_key_of_the_file_does_not_move() {
    let lid = Lid::new(Header::new(Way::Given).unwrap(), &secret(&GIVEN)).unwrap();
    let place = lid.place();
    let moved = Box::new(lid);
    assert_eq!(moved.place(), place);
}

#[test]
fn a_header_altered_under_an_open_vault_shows() {
    let (root, mut vault) = given();
    let file = fs::read(root.join("vault")).unwrap();
    let mut bytes = file.clone();
    // The passes of Argon2id: in range, and without use for this way.
    let passes = file.windows(12).position(costs_of).unwrap() + 7;
    bytes[passes] += 1;
    write(&root, &bytes);
    assert!(matches!(vault.get("seed"), Err(Error::Authentication)));
    assert!(matches!(vault.put("seed", b""), Err(Error::Authentication)));
    write(&root, &file);
    assert_eq!(seed(&vault), SEED);
}

#[test]
fn an_old_key_that_stays_is_told() {
    struct Sticky(&'static Fake);
    impl Keyring for Sticky {
        fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
            self.0.get(entry)
        }
        fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
            self.0.set(entry, key)
        }
        fn remove(&self, _: &str) -> Result<(), Error> {
            Err(Error::KeyringLocked)
        }
        fn settles(&self) -> Duration {
            self.0.settles()
        }
    }
    let keyring = Box::leak(Box::new(Sticky(Fake::new())));
    let mut vault = Vault::create_with(&root(), NAME, Key::Keyring, keyring).unwrap();
    vault.put("seed", SEED).unwrap();
    assert!(matches!(vault.rekey(Key::Given(&GIVEN)), Err(Error::OldKeyKept)));
    assert_eq!((vault.way(), seed(&vault)), (Way::Given, SEED.to_vec()));
}

#[test]
fn nobody_else_has_access() {
    let (root, mut vault) = given();
    assert_eq!(fs::metadata(root.join("vault")).unwrap().mode() & 0o777, 0o600);
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    };
    for open_to in [0o710, 0o701] {
        mode(&root, open_to);
        assert!(matches!(vault.get("seed"), Err(Error::OpenToOthers)));
        assert!(matches!(vault.put("seed", b""), Err(Error::OpenToOthers)));
        assert!(matches!(Vault::way_of(&root), Err(Error::OpenToOthers)));
    }
    drop(vault);
    let opened = || open(&root, Key::Given(&GIVEN), Fake::new());
    assert!(matches!(opened(), Err(Error::OpenToOthers)));
    mode(&root, 0o700);
    mode(&root.join("vault"), 0o640);
    assert!(matches!(opened(), Err(Error::OpenToOthers)));
    mode(&root.join("vault"), 0o600);
    assert!(opened().is_ok());
    assert_eq!(Vault::way_of(&root).unwrap(), Way::Given);
    let shared = self::root();
    mode(&shared, 0o755);
    let made = Vault::create_with(&shared, NAME, Key::Given(&GIVEN), Fake::new());
    assert!(matches!(made, Err(Error::OpenToOthers)));
    assert!(listed(&shared).is_empty());
}

/// As a disk that is not mounted. `Missing` would have the caller make a second vault.
#[test]
fn a_directory_that_is_not_there_is_no_missing_vault() {
    let absent = root().join("absent");
    let not_found = |e: Error| matches!(e, Error::Io(e) if e.kind() == ErrorKind::NotFound);
    assert!(not_found(Vault::way_of(&absent).unwrap_err()));
    assert!(not_found(open(&absent, Key::Given(&GIVEN), Fake::new()).unwrap_err()));
    assert!(matches!(Vault::way_of(&root()), Err(Error::Missing)));
}

#[test]
fn one_writer_at_a_time() {
    let (root, vault) = given();
    let opened = || open(&root, Key::Given(&GIVEN), Fake::new());
    assert!(matches!(opened(), Err(Error::Busy)));
    let copy = vault.dir.lock.try_clone().unwrap();
    drop(vault);
    assert!(opened().is_ok(), "a copy of the descriptor keeps the lock");
    drop(copy);
    let again = Vault::create_with(&root, NAME, Key::Given(&GIVEN), Fake::new());
    assert!(matches!(again, Err(Error::Exists)));
    assert_eq!(seed(&opened().unwrap()), SEED);
}

#[test]
fn a_directory_put_in_its_place_is_refused() {
    let (root, mut vault) = given();
    let away = root.with_extension("away");
    fs::rename(&root, &away).unwrap();
    DirBuilder::new().mode(0o700).create(&root).unwrap();
    fs::copy(away.join("vault"), root.join("vault")).unwrap();
    assert!(matches!(vault.get("seed"), Err(Error::Replaced)));
    assert!(matches!(vault.put("seed", b""), Err(Error::Replaced)));
}

#[test]
fn only_a_file_of_a_bounded_size_is_read() {
    // It starts as a vault does, so only its length can refuse it.
    let (long, vault) = given();
    drop(vault);
    let file = File::options().write(true).open(long.join("vault")).unwrap();
    for (len, right) in [(MAX, true), (MAX + 1, false)] {
        file.set_len(len).unwrap();
        let said = Vault::way_of(&long);
        assert_eq!(matches!(said, Ok(Way::Given)), right, "{len}: {said:?}");
    }
    let (root, mut vault) = given();
    let most = seal::MAX as usize - fs::metadata(root.join("vault")).unwrap().len() as usize;
    assert!(matches!(vault.put("more", &vec![0; most]), Err(Error::TooLarge)));
    assert!(matches!(vault.put("more", &vec![0; seal::MAX as usize + 1]), Err(Error::TooLarge)));
    vault.put("more", &vec![0; most - 12]).unwrap();
    assert_eq!(fs::metadata(root.join("vault")).unwrap().len(), seal::MAX);
    assert_eq!(seed(&vault), SEED);
    drop(vault);
    let away = root.with_extension("away");
    fs::rename(root.join("vault"), &away).unwrap();
    symlink(&away, root.join("vault")).unwrap();
    assert!(matches!(Vault::way_of(&root), Err(Error::Format)));
    fs::remove_file(root.join("vault")).unwrap();
    File::options()
        .write(true)
        .create_new(true)
        .open(root.join("vault"))
        .and_then(|file| file.set_len(1 << 40))
        .unwrap();
    fs::set_permissions(root.join("vault"), Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(dir::read(&root, FILE, FORMAT, MAX), Err(Error::Format)));
}

#[test]
fn an_empty_passphrase_is_refused() {
    let root = root();
    let made = Vault::create_with(&root, NAME, Key::Passphrase(b""), Fake::new());
    assert!(matches!(made, Err(Error::EmptyPassphrase)));
    assert!(listed(&root).is_empty());
}

#[test]
fn no_secret_shows() {
    let keyring = Fake::new();
    let (root, mut vault) = made(Key::Passphrase(PHRASE), keyring);
    let shows = |bytes: &[u8]| {
        [PHRASE, SEED, &GIVEN, b"seed", NAME.as_bytes()]
            .iter()
            .any(|secret| bytes.windows(secret.len()).any(|w| w == *secret))
    };
    vault.put("seed", b"another").unwrap();
    vault.put("seed", SEED).unwrap();
    assert_eq!(listed(&root), ["vault"]);
    assert!(!shows(&fs::read(root.join("vault")).unwrap()));
    let mut said = format!("{vault:?} {:?} {:?}", Key::Passphrase(PHRASE), Key::Given(&GIVEN));
    drop(vault);
    let errors = [
        open(&root, Key::Passphrase(SEED), keyring).unwrap_err(),
        open(&root, Key::Given(&GIVEN), keyring).unwrap_err(),
        Vault::open_with(&root, "seed", Key::Passphrase(PHRASE), keyring).unwrap_err(),
    ];
    errors.iter().for_each(|e| said += &format!(" {e:?} {e}"));
    assert!(!shows(said.as_bytes()), "{said}");
    assert!(!said.contains("7, 7"), "{said}");
}

/// Writes to the keyring of whoever runs it, and removes what it wrote.
#[test]
#[ignore = "it uses the real keyring of this account"]
fn the_real_keyring_keeps_a_key() {
    let root = root();
    let mut vault = Vault::create(&root, NAME, Key::Keyring).unwrap();
    vault.put("seed", SEED).unwrap();
    drop(vault);
    let mut vault = Vault::open(&root, NAME, Key::Keyring).unwrap();
    assert_eq!(seed(&vault), SEED);
    let entry = vault.lid.header.entry();
    vault.rekey(Key::Given(&GIVEN)).unwrap();
    assert!(System.get(&entry).unwrap().is_none());
}

/// The name of the file may come from a rename that was never made durable. After `Reopen`, the old
/// key is let go once the vault has opened again.
#[test]
fn an_opening_makes_the_name_durable() {
    let (root, vault) = given();
    drop(vault);
    steps();
    drop(open(&root, Key::Given(&GIVEN), Fake::new()).unwrap());
    assert_eq!(steps(), ["held"]);
    fail(Some(("held", 5)));
    assert!(matches!(open(&root, Key::Given(&GIVEN), Fake::new()), Err(Error::Io(_))));
    fail(None);
}
