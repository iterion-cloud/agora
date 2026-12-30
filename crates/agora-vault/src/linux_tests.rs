//! A Secret Service of the test, over a pair of sockets: no bus, no keyring of this account.
use super::*;
use std::{
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
    thread,
    time::Instant,
};
use zbus::{Guid, interface};

const KEY: [u8; 32] = [9; 32];
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
/// The same entry in a second keyring, as a backup of the first one.
const COPY: &str = "/org/freedesktop/secrets/collection/backup/1";

#[derive(Debug, DBusError)]
#[zbus(prefix = "org.freedesktop.Secret.Error")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    IsLocked(String),
}

/// One keyring with room for one item, and maybe a copy of it.
#[derive(Default)]
struct State {
    item: Option<(HashMap<String, String>, Vec<u8>)>,
    locked: bool,
    /// Unlocking takes a question to the person.
    asks: bool,
    no_default: bool,
    /// Creating and deleting take one too.
    asks_to_write: bool,
    /// The key of the copy, and whether the copy is locked. It opens with a question only.
    copy: Option<(Vec<u8>, bool)>,
    label: String,
    unlocks: usize,
    fails: Option<fn() -> Refusal>,
}
type Shared = Arc<Mutex<State>>;
fn path(path: &str) -> OwnedObjectPath {
    path.parse().unwrap()
}

struct Service(Shared);
#[interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    fn open_session(
        &self,
        algorithm: &str,
        _input: Variant<'_>,
    ) -> (OwnedVariant, OwnedObjectPath) {
        assert_eq!(algorithm, "plain");
        (Variant::from("").try_into().unwrap(), path("/session/1"))
    }
    fn search_items(
        &self,
        sought: HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let state = self.0.lock().unwrap();
        let found = state.item.as_ref().is_some_and(|(about, _)| *about == sought);
        let (mut open, mut locked) = (vec![], vec![]);
        if found {
            if state.locked { &mut locked } else { &mut open }.push(path(ITEM));
            if let Some((_, shut)) = state.copy {
                if shut { &mut locked } else { &mut open }.push(path(COPY));
            }
        }
        (open, locked)
    }
    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        let mut state = self.0.lock().unwrap();
        state.unlocks += 1;
        if (state.locked && state.asks) || objects.contains(&path(COPY)) {
            return (vec![], path("/prompt/1"));
        }
        state.locked = false;
        (objects, path("/"))
    }
    fn read_alias(&self, name: &str) -> OwnedObjectPath {
        assert_eq!(name, "default");
        path(if self.0.lock().unwrap().no_default { "/" } else { LOGIN })
    }
}
struct Collection(Shared);
#[interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    fn create_item(
        &self,
        about: HashMap<String, OwnedVariant>,
        held: Held<Vec<u8>>,
        replace: bool,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), Refusal> {
        let mut state = self.0.lock().unwrap();
        if let Some(why) = state.fails {
            return Err(why());
        }
        assert!(replace && !state.locked);
        assert_eq!(held.0, path("/session/1"));
        let label = about["org.freedesktop.Secret.Item.Label"].try_clone().unwrap();
        let label = String::try_from(label).unwrap();
        let about = about["org.freedesktop.Secret.Item.Attributes"].try_clone().unwrap();
        if state.asks_to_write {
            return Ok((path("/"), path("/prompt/1")));
        }
        state.label = label;
        state.item = Some((about.try_into().unwrap(), held.2));
        Ok((path(ITEM), path("/")))
    }
}
struct Item(Shared, bool);
#[interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: OwnedObjectPath) -> Result<(Held<Vec<u8>>,), Refusal> {
        let state = self.0.lock().unwrap();
        if let Some(why) = state.fails {
            return Err(why());
        }
        let key = match &state.copy {
            Some((key, _)) if self.1 => key.clone(),
            _ => state.item.as_ref().unwrap().1.clone(),
        };
        Ok(((session, vec![], key, "application/octet-stream".into()),))
    }
    fn delete(&self) -> OwnedObjectPath {
        let mut state = self.0.lock().unwrap();
        if state.asks_to_write {
            return path("/prompt/1");
        }
        state.item = None;
        path("/")
    }
}

/// Run this against a service in this state, each time over a new connection.
fn with<T: Send + 'static>(
    state: &Shared,
    run: impl AsyncFnOnce(Session) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let shared = state.clone();
    let server = thread::spawn(move || {
        zbus::block_on(
            connection::Builder::unix_stream(theirs)
                .server(Guid::generate())
                .p2p()
                .serve_at(SERVICE, Service(shared.clone()))
                .serve_at(LOGIN, Collection(shared.clone()))
                .serve_at(ITEM, Item(shared.clone(), false))
                .serve_at(COPY, Item(shared, true))
                .build(),
        )
        .unwrap()
    });
    let bus = connection::Builder::unix_stream(ours).p2p();
    let answer = exchange(bus, Duration::from_secs(20), run);
    drop(server.join().unwrap());
    answer
}

#[test]
fn a_key_is_kept_found_and_removed() {
    let state = Shared::default();
    assert!(with(&state, async |s| s.get("a").await).unwrap().is_none());
    with(&state, async |s| s.set("a", &KEY).await).unwrap();
    let kept = with(&state, async |s| s.get("a").await).unwrap().unwrap();
    assert_eq!(kept[..], KEY);
    assert!(with(&state, async |s| s.get("b").await).unwrap().is_none());
    with(&state, async |s| s.remove("b").await).unwrap();
    assert!(state.lock().unwrap().item.is_some());
    with(&state, async |s| s.remove("a").await).unwrap();
    assert!(state.lock().unwrap().item.is_none());
}

#[test]
fn a_locked_keyring_opens_alone_or_says_so() {
    let state = Shared::default();
    with(&state, async |s| s.set("a", &KEY).await).unwrap();
    state.lock().unwrap().locked = true;
    assert!(with(&state, async |s| s.get("a").await).unwrap().is_some());
    *state.lock().unwrap() = State { locked: true, asks: true, ..State::default() };
    let set = with(&state, async |s| s.set("a", &KEY).await);
    assert!(matches!(set, Err(Error::KeyringLocked)));
    state.lock().unwrap().item = Some((
        attributes("a").iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        KEY.to_vec(),
    ));
    let get = with(&state, async |s| s.get("a").await);
    assert!(matches!(get, Err(Error::KeyringLocked)));
}

#[test]
fn a_write_that_waits_for_a_person_is_not_done_and_is_not_a_lock() {
    let state = Shared::default();
    with(&state, async |s| s.set("a", &KEY).await).unwrap();
    state.lock().unwrap().asks_to_write = true;
    let set = with(&state, async |s| s.set("a", &KEY).await);
    assert!(matches!(set, Err(Error::KeyringAsks)));
    let removed = with(&state, async |s| s.remove("a").await);
    assert!(matches!(removed, Err(Error::KeyringAsks)));
}

#[test]
fn a_copy_of_the_keyring_does_not_close_the_vault() {
    let state = Shared::default();
    with(&state, async |s| s.set("a", &KEY).await).unwrap();
    let get = || with(&state, async |s| s.get("a").await);
    let copy = |key: [u8; 32], locked| state.lock().unwrap().copy = Some((key.to_vec(), locked));
    copy(KEY, true);
    let before = state.lock().unwrap().unlocks;
    assert_eq!(get().expect("the open one is enough").unwrap()[..], KEY);
    assert_eq!(state.lock().unwrap().unlocks, before, "nothing needed to open");
    state.lock().unwrap().locked = true;
    assert_eq!(get().expect("one of the two opens").unwrap()[..], KEY);
    copy(KEY, false);
    assert_eq!(get().expect("the two have one key").unwrap()[..], KEY);
    copy([8; 32], false);
    assert!(matches!(get(), Err(Error::KeyringRefused(_))));
    for locked in [false, true] {
        copy(KEY, locked);
        let removed = with(&state, async |s| s.remove("a").await);
        assert!(matches!(removed, Err(Error::KeyringRefused(_) | Error::KeyringLocked)));
        assert!(state.lock().unwrap().item.is_some(), "a copy would stay, unknown to all");
    }
}

#[test]
fn the_label_has_the_start_of_the_entry() {
    let state = Shared::default();
    with(&state, async |s| s.set("0123456789abcdef", &KEY).await).unwrap();
    assert_eq!(state.lock().unwrap().label, "Agora vault 01234567");
}

/// The other side accepts and says nothing, then closes, so that a wait without a bound ends.
#[test]
fn a_silent_bus_is_not_waited_for_for_ever() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(10));
        drop(theirs);
    });
    let start = Instant::now();
    let bus = connection::Builder::unix_stream(ours);
    let get = exchange(bus, Duration::from_millis(200), async |s| s.get("a").await);
    assert!(matches!(&get, Err(Error::KeyringRefused(why)) if why == "TimedOut"), "{get:?}");
    assert!(start.elapsed() < Duration::from_secs(9));
}

#[test]
fn a_refusal_keeps_its_name_and_loses_its_text() {
    let state = Shared::default();
    let set = || with(&state, async |s| s.set("a", &KEY).await);
    state.lock().unwrap().no_default = true;
    assert!(matches!(set(), Err(Error::KeyringAbsent)));
    state.lock().unwrap().no_default = false;
    state.lock().unwrap().fails = Some(|| Refusal::IsLocked("the text".into()));
    assert!(matches!(set(), Err(Error::KeyringLocked)));
    let denied: fn() -> Refusal =
        || Refusal::ZBus(fdo::Error::AccessDenied("the text".into()).into());
    state.lock().unwrap().fails = Some(denied);
    let said = format!("{:?}", set().unwrap_err());
    assert!(!said.contains("the text"), "{said}");
    assert!(said.starts_with("KeyringRefused"), "{said}");
}

#[test]
fn no_service_is_an_absent_keyring() {
    for e in [fdo::Error::ServiceUnknown("".into()), fdo::Error::SpawnServiceNotFound("".into())] {
        assert!(matches!(refusal(e.into()), Error::KeyringAbsent));
    }
}
