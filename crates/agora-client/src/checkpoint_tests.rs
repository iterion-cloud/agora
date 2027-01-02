//! Crash boundaries of a real two-file transaction. Hooks exist only under cfg(test).
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
use super::*;
use crate::{Client, Identity, Provider, Snapshot};
use agora_contract::{
    ids::{DeviceId, LogId},
    policy::{Class, Policy, Writers},
};
use common::Grown;
use std::{
    cell::Cell,
    io::Read,
    process::{self, Command, Stdio},
};

thread_local! {
    static STOP: Cell<Option<&'static str>> = const { Cell::new(None) };
    static SWAP: Cell<Option<File>> = const { Cell::new(None) };
}
pub(super) fn stop(point: &str) {
    if STOP.get() == Some(point) {
        process::exit(76);
    }
}

pub(super) fn after_rename(lock: &mut File) {
    stop("renamed");
    if let Some(broken) = SWAP.take() {
        SWAP.set(Some(std::mem::replace(lock, broken)));
    }
}

#[test]
fn the_previous_group_survives_an_uncertain_manifest_sync() {
    let g = Grown::new();
    let root = super::tests::root();
    let key = AwsLc.random_array().unwrap();
    let mut c = channel(&g, &root, key);
    let first = c.queue(&identity(&g), snapshot(&g), b"first").unwrap();
    // The group and manifest files have synced. Only the directory sync
    // after publishing the manifest fails. Keep the actual lock alive.
    SWAP.set(Some(File::open("/dev/null").unwrap()));
    let second = c.queue(&identity(&g), snapshot(&g), b"second").unwrap();
    c.store.lock = SWAP.take().unwrap();
    assert!(matches!(c.waiting(), Err(Error::Reopen)));
    assert!(root.join("group.0").is_file() && root.join("group.1").is_file());
    let log = c.log.clone();
    drop(c);
    let reopened = Client::open(&root, key, g.admin.id.clone(), log).unwrap();
    assert_eq!(reopened.waiting().unwrap(), [first, second]);
    assert!(root.join("group.0").is_file());
    assert!(!root.join("group.1").exists());
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_uncertain_wait_never_returns_a_deadline() {
    use agora_contract::relay::Ready;
    use std::time::Duration;
    let g = Grown::new();
    let root = super::tests::root();
    let key = AwsLc.random_array().unwrap();
    let mut c = channel(&g, &root, key);
    let log = c.log.clone();
    let head = (c.position().unwrap().number.get() + 1).try_into().unwrap();
    let ready = Ready { logs: [(log.clone(), head)].into(), ..Ready::default() };
    SWAP.set(Some(File::open("/dev/null").unwrap()));
    let result = c.observe_for_batch(&ready, 16, Duration::from_secs(30));
    c.store.lock = SWAP.take().unwrap();
    assert!(matches!(result, Err(Error::Reopen)));
    drop(c);
    let reopened = Client::open(&root, key, g.admin.id.clone(), log).unwrap();
    assert_eq!(reopened.store.read().unwrap().seen, head);
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_uncertain_wait_never_returns_success() {
    use agora_contract::relay::Ready;
    let g = Grown::new();
    let root = super::tests::root();
    let key = AwsLc.random_array().unwrap();
    let mut c = channel(&g, &root, key);
    let log = c.log.clone();
    let head = (c.position().unwrap().number.get() + 1).try_into().unwrap();
    let ready = Ready { logs: [(log.clone(), head)].into(), ..Ready::default() };
    SWAP.set(Some(File::open("/dev/null").unwrap()));
    let result = c.observe_wait(&ready);
    c.store.lock = SWAP.take().unwrap();
    assert!(matches!(result, Err(Error::Reopen)));
    drop(c);
    let reopened = Client::open(&root, key, g.admin.id.clone(), log).unwrap();
    assert_eq!(reopened.store.read().unwrap().seen, head);
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

fn identity(g: &Grown) -> Identity<'_> {
    Identity { device: &g.admin.id, pair: &g.admin.key }
}

fn snapshot(g: &Grown) -> Snapshot<'_> {
    Snapshot::new(&g.ledger, Grown::point(&g.ledger)).unwrap()
}

fn channel(g: &Grown, path: &Path, key: [u8; 32]) -> Client {
    let (log, chain) = g.channel();
    let policy = Policy {
        channel: log.clone(),
        name: "test".to_owned().try_into().unwrap(),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone()],
        by: g.admin.id.clone(),
        replaces: None,
    }
    .write()
    .unwrap();
    let signed = g.admin.authority().policy(&AwsLc, &policy).unwrap();
    let p = Provider::default();
    let group = identity(g).create(&p, &log, snapshot(g), &signed).unwrap();
    Client::create(path, key, g.admin.id.clone(), chain.position(), p, group).unwrap()
}

// Rebuild the previous on-disk fixture. Its manifest omits the encoding.
fn json_checkpoint(store: &mut Store<State>) -> Reference {
    let mut state = store.read().unwrap();
    let active = state.reference.unwrap();
    let image = store.image(active).unwrap();
    let legacy = Reference {
        slot: active.slot,
        generation: AwsLc.random_array().unwrap(),
        encoding: Encoding::Json,
    };
    let aad = Fields::new("agora.local/group/1 AES-256-GCM")
        .bytes(&store.aad)
        .bytes(group_name(legacy.slot).as_bytes())
        .bytes(&legacy.generation)
        .done();
    let (nonce, ct) = store.seal(|| encode_json(&image), &aad).unwrap();
    store.remove_group(legacy.slot).unwrap();
    let path = store.root.join(group_name(legacy.slot));
    store.write_file(&path, JSON_GROUP_FORMAT, &nonce, &ct).unwrap();
    store.lock.sync_all().unwrap();
    state.reference = Some(legacy);
    assert!(serde_json::to_value(legacy).unwrap().get("encoding").is_none());
    store.commit(&state).unwrap();
    legacy
}

#[test]
fn the_manifest_and_the_group_must_agree_on_the_encoding() {
    let g = Grown::new();
    let root = super::tests::root();
    let key = AwsLc.random_array().unwrap();
    let mut c = channel(&g, &root, key);
    let old = json_checkpoint(&mut c.store);
    let path = root.join(group_name(old.slot));
    let bytes = fs::read(&path).unwrap();
    c.forget().unwrap();
    assert!(bytes == fs::read(&path).unwrap());
    assert!(c.store.read().unwrap().reference.unwrap().encoding == Encoding::Json);
    let forged = Reference { encoding: Encoding::Compact, ..old };
    assert!(matches!(c.store.image(forged), Err(Error::StorageFormat)));
    // Even replacing the public header cannot re-label authenticated data.
    fs::write(&path, [GROUP_FORMAT, bytes.strip_prefix(JSON_GROUP_FORMAT).unwrap()].concat())
        .unwrap();
    assert!(matches!(c.store.image(forged), Err(Error::Authentication)));
    assert!(matches!(c.store.image(old), Err(Error::StorageFormat)));
    drop(c);
    fs::remove_dir_all(root).unwrap();
}

fn child_store() -> (PathBuf, [u8; 32]) {
    let mut pipe = std::io::stdin().lock();
    let mut key = [0; 32];
    pipe.read_exact(&mut key).unwrap();
    (serde_json::from_reader(pipe).unwrap(), key)
}

fn crash(test: &str, step: &str, root: &Path, key: &[u8; 32]) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("store::checkpoint_tests::{test}")])
        .env("AGORA_TEST_CHECKPOINT", step)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(key).unwrap();
    serde_json::to_writer(&mut input, root).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(76));
}

#[test]
fn crash_during_batch_delay_does_not_forget_or_renew_the_wait() {
    use agora_contract::relay::Ready;
    use std::time::Duration;
    let delay = Duration::from_secs(30);
    if std::env::var("AGORA_TEST_CHECKPOINT").as_deref() == Ok("fill") {
        let (path, key) = child_store();
        let g = Grown::new();
        let mut c = channel(&g, &path, key);
        let before = c.position().unwrap().number;
        let head = (before.get() + 1).try_into().unwrap();
        let ready = Ready { logs: [(c.log.clone(), head)].into(), ..Ready::default() };
        let ids = serde_json::to_vec(&(&c.device, &c.log, &ready)).unwrap();
        fs::write(path.join("ids"), ids).unwrap();
        assert!(c.observe_for_batch(&ready, 16, delay).unwrap().is_some());
        process::exit(76);
    }
    let root = super::tests::root();
    let key = AwsLc.random_array().unwrap();
    crash("crash_during_batch_delay_does_not_forget_or_renew_the_wait", "fill", &root, &key);
    let (device, log, ready): (DeviceId, LogId, Ready) =
        serde_json::from_slice(&fs::read(root.join("ids")).unwrap()).unwrap();
    let mut c = Client::open(&root, key, device, log.clone()).unwrap();
    let state = c.store.read().unwrap();
    assert_eq!(state.seen, ready.logs[&log]);
    assert_eq!(state.settled.number.get() + 1, state.seen.get());
    assert!(state.inbox.is_empty() && state.outbox.is_empty());
    assert!(c.observe_for_batch(&ready, 16, delay).unwrap().is_none());
    assert!(matches!(c.at_the_end(&state), Err(Error::Pending)));
    drop(c);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn crash_between_group_and_manifest() {
    use agora_contract::ids::RequestId;
    const CASES: [(&str, bool); 4] =
        [("staged", false), ("prepared", false), ("renamed", true), ("published", true)];
    if let Ok(name) = std::env::var("AGORA_TEST_CHECKPOINT") {
        let (format, point) = name.split_once('-').unwrap();
        let (step, _) = CASES.into_iter().find(|(step, _)| *step == point).unwrap();
        let (path, key) = child_store();
        let g = Grown::new();
        let mut c = channel(&g, &path, key);
        let first = c.queue(&identity(&g), snapshot(&g), b"first").unwrap();
        if format == "legacy" {
            json_checkpoint(&mut c.store);
        }
        // Public coordinates of this fixture only. No secret goes through argv or a file.
        let ids = serde_json::to_vec(&(&c.device, &c.log, &first)).unwrap();
        fs::write(path.join("ids"), ids).unwrap();
        STOP.set(Some(step));
        c.queue(&identity(&g), snapshot(&g), b"second").unwrap();
        panic!("did not reach the crash boundary")
    }
    for format in ["legacy", "compact"] {
        for (step, committed) in CASES {
            let root = super::tests::root();
            let key = AwsLc.random_array().unwrap();
            crash("crash_between_group_and_manifest", &format!("{format}-{step}"), &root, &key);
            let (device, log, first): (DeviceId, LogId, RequestId) =
                serde_json::from_slice(&fs::read(root.join("ids")).unwrap()).unwrap();
            assert!(root.join("group.0").exists() && root.join("group.1").exists());
            let client = Client::open(&root, key, device, log).unwrap();
            let requests = client.waiting().unwrap();
            assert_eq!(requests.len(), if committed { 2 } else { 1 });
            assert!(requests[0] == first);
            let active = client.store.read().unwrap().reference.unwrap();
            assert_eq!(active.encoding.is_json(), format == "legacy" && !committed);
            assert!(root.join(group_name(!committed)).exists());
            assert!(!root.join(group_name(committed)).exists());
            assert!(!root.join("state.next").exists());
            drop(client);
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn an_inline_store_migrates_on_the_first_successful_write() {
    let g = Grown::new();
    let root = super::tests::root();
    let key = AwsLc.random_array().unwrap();
    let mut c = channel(&g, &root, key);
    let request = c.queue(&identity(&g), snapshot(&g), b"retained").unwrap();
    // Reproduce the original layout: group and storage inline, no reference.
    let mut state = c.store.read().unwrap();
    let active = state.reference.take().unwrap();
    let image = c.store.image(active).unwrap();
    state.group = Some(image.group);
    state.storage = Some(image.storage);
    c.store.commit(&state).unwrap();
    c.store.remove_group(active.slot).unwrap();
    let log = c.log.clone();
    drop(c);
    let open = || Client::open(&root, key, g.admin.id.clone(), log.clone()).unwrap();
    let mut old = open();
    assert!(old.store.read().unwrap().reference.is_none());
    let position = old.position().unwrap();
    // The new group is durable but the manifest cannot be created.
    let obstacle = root.join("state.next");
    fs::create_dir(&obstacle).unwrap();
    assert!(matches!(old.forget(), Err(Error::Io(_))));
    assert!(old.store.read().unwrap().reference.is_none());
    assert!(!root.join("group.0").exists());
    fs::remove_dir(&obstacle).unwrap();
    drop(old);
    let mut old = open();
    old.forget().unwrap();
    drop(old);
    let migrated = open();
    assert_eq!(migrated.position().unwrap(), position);
    assert_eq!(migrated.waiting().unwrap(), [request]);
    let state = migrated.store.read().unwrap();
    assert!(state.group.is_none() && state.storage.is_none() && state.reference.is_some());
    drop(migrated);
    fs::remove_dir_all(root).unwrap();
}
