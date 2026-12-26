//! A client: one SQLite file holding the group state, the outbox, the inbox and
//! the position in the log, changed together in one transaction.

use crate::relay::{Body, Draft, Entry, Head, Id, Relay, Stale, cbor, uncbor};
use openmls::prelude::*;
use openmls_sqlite_storage::{Codec, SqliteStorageProvider};
use openmls_traits::{
    OpenMlsProvider,
    crypto::OpenMlsCrypto,
    random::OpenMlsRand,
    signatures::{Signer, SignerError},
    types::{Ciphersuite, SignatureScheme},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, RwLock},
};

pub const SUITE: Ciphersuite = Ciphersuite::MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87;
pub const POLICY: u16 = 0xF0A6;
#[derive(Default)]
pub struct Cbor;

#[derive(Debug)]
pub struct CodecError(String);
impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CodecError {}

impl Codec for Cbor {
    type Error = CodecError;
    fn to_vec<T: Serialize>(value: &T) -> Result<Vec<u8>, CodecError> {
        let mut out = Vec::new();
        ciborium::into_writer(value, &mut out).map_err(|e| CodecError(e.to_string()))?;
        Ok(out)
    }
    fn from_slice<T: DeserializeOwned>(b: &[u8]) -> Result<T, CodecError> {
        ciborium::from_reader(b).map_err(|e| CodecError(e.to_string()))
    }
}

pub trait Backend: OpenMlsCrypto + OpenMlsRand + 'static {}
impl<T: OpenMlsCrypto + OpenMlsRand + 'static> Backend for T {}

pub struct Provider<'a, C: Backend> {
    crypto: &'a C,
    storage: SqliteStorageProvider<Cbor, &'a Connection>,
}

impl<'a, C: Backend> OpenMlsProvider for Provider<'a, C> {
    type CryptoProvider = C;
    type RandProvider = C;
    type StorageProvider = SqliteStorageProvider<Cbor, &'a Connection>;
    fn storage(&self) -> &Self::StorageProvider {
        &self.storage
    }
    fn crypto(&self) -> &C {
        self.crypto
    }
    fn rand(&self) -> &C {
        self.crypto
    }
}

struct DeviceKey<'a, C> {
    crypto: &'a C,
    seed: &'a [u8],
}
impl<C: Backend> Signer for DeviceKey<'_, C> {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        self.crypto
            .sign(SignatureScheme::MLDSA87, payload, self.seed)
            .map_err(|_| SignerError::SigningError)
    }
    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::MLDSA87
    }
}

/// Device id to public key. Stands for the signed directory of the real thing.
pub type Directory = Arc<RwLock<BTreeMap<Id, Vec<u8>>>>;

/// Why a client no longer sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mute {
    /// The log holds something this device sent and does not remember.
    Restored { seq: u64 },
    /// An authorised commit that this device alone may be unable to open.
    CutOff { seq: u64, author: Id },
    /// Two different logs exist.
    Fork { at: u64, mine: Vec<u8>, theirs: Vec<u8>, witness: Id },
    /// Removed from the group.
    Removed { seq: u64 },
}

/// What happened to a log entry, for the assertions of the tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Applied,
    Ignored(&'static str),
    Note(String),
    Unreadable,
    Muted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rules {
    /// The rules the proof ends up recommending.
    Hardened,
    /// OpenMLS defaults and the plan as written: device clock, author known
    /// only once decrypted, an unreadable commit counts as invalid.
    Naive,
}

pub enum Change {
    Add(Vec<KeyPackage>),
    Remove(Vec<Id>),
    /// Remove a device's old leaf and add its new one, in one commit.
    Replace(Id, Box<KeyPackage>),
    Refresh,
    Admins(BTreeSet<Id>),
}

pub struct Client<C: Backend> {
    pub id: Id,
    pub crypto: C,
    pub conn: Connection,
    pub dir: Directory,
    pub rules: Rules,
    pub past_epochs: usize,
    /// Off only to show what a crash does without it.
    pub transactions: bool,
    seed: Vec<u8>,
    public: Vec<u8>,
    counter: u64,
    boot: String,
}

/// Switches one rule off, to see which test notices.
pub(crate) fn without(rule: &str) -> bool {
    static M: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    M.get_or_init(|| std::env::var("PROOF_WITHOUT").unwrap_or_default()) == rule
}

/// Dies at the n-th durable step, as a killed process would.
pub mod crash {
    use std::sync::atomic::{AtomicI64, Ordering};
    static LEFT: AtomicI64 = AtomicI64::new(i64::MAX);
    static SEEN: AtomicI64 = AtomicI64::new(0);
    pub fn at(n: i64) {
        LEFT.store(n, Ordering::SeqCst);
    }
    pub fn seen() -> i64 {
        SEEN.load(Ordering::SeqCst)
    }
    pub fn point() {
        SEEN.fetch_add(1, Ordering::SeqCst);
        if LEFT.fetch_sub(1, Ordering::SeqCst) == 1 {
            std::process::abort();
        }
    }
}

type Res<T> = Result<T, String>;
fn err<E: std::fmt::Debug>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e:?}")
}

fn capabilities() -> Capabilities {
    Capabilities::builder()
        .ciphersuites(vec![SUITE])
        .extensions(vec![ExtensionType::Unknown(POLICY)])
        .credentials(vec![CredentialType::Basic])
        .build()
}

/// The policy lives in the group state, and every member must understand it.
fn policy(admins: &BTreeSet<Id>) -> Res<Extensions<GroupContext>> {
    Extensions::from_vec(vec![
        Extension::Unknown(POLICY, UnknownExtension(cbor(admins))),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &[ExtensionType::Unknown(POLICY)],
            &[],
            &[CredentialType::Basic],
        )),
    ])
    .map_err(err("policy"))
}

fn join_config(past_epochs: usize) -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .max_past_epochs(past_epochs)
        .use_ratchet_tree_extension(true)
        .build()
}

pub fn group_id() -> GroupId {
    GroupId::from_slice(b"proof channel")
}

/// True when the failure depends on secrets that only this member holds, so
/// that others may have accepted the same commit.
fn is_private_failure<E: std::fmt::Debug>(e: &ProcessMessageError<E>) -> bool {
    matches!(
        e,
        ProcessMessageError::InvalidCommit(
            StageCommitError::UpdatePathError(
                ApplyUpdatePathError::UnableToDecrypt
                    | ApplyUpdatePathError::PathMismatch
                    | ApplyUpdatePathError::MissingCiphertext
                    | ApplyUpdatePathError::LibraryError(_)
            ) | StageCommitError::MissingDecryptionKey
                | StageCommitError::ConfirmationTagMismatch
                | StageCommitError::VerifiedUpdatePathError(_)
        )
    )
}

impl<C: Backend> Client<C> {
    /// Opens the device stored in `path`, creating it if needed.
    pub fn open(path: &Path, id: &str, crypto: C, dir: Directory) -> Res<Self> {
        let mut conn = Connection::open(path).map_err(err("open"))?;
        conn.pragma_update(None, "journal_mode", "WAL").map_err(err("wal"))?;
        conn.pragma_update(None, "synchronous", "NORMAL").map_err(err("sync"))?;
        SqliteStorageProvider::<Cbor, &mut Connection>::new(&mut conn)
            .run_migrations()
            .map_err(err("migrations"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS app_state(k TEXT PRIMARY KEY, v BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS outbox(
                n INTEGER PRIMARY KEY, uid TEXT UNIQUE NOT NULL, kind TEXT NOT NULL,
                plain BLOB NOT NULL, draft BLOB, sent INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS inbox(
                seq INTEGER PRIMARY KEY, uid TEXT NOT NULL, author TEXT NOT NULL, text TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS heads(seq INTEGER PRIMARY KEY, digest BLOB NOT NULL);",
        )
        .map_err(err("schema"))?;
        let mut me = Self {
            id: id.into(),
            crypto,
            conn,
            dir,
            rules: Rules::Hardened,
            past_epochs: 0,
            transactions: true,
            seed: vec![],
            public: vec![],
            counter: 0,
            boot: String::new(),
        };
        let boot: [u8; 6] = me.crypto.random_array().map_err(|_| "random")?;
        me.boot = boot.iter().map(|b| format!("{b:02x}")).collect();
        match me.get::<(Vec<u8>, Vec<u8>)>("key")? {
            Some((seed, public)) => (me.seed, me.public) = (seed, public),
            None => {
                let (seed, public) = me
                    .crypto
                    .signature_key_gen(SignatureScheme::MLDSA87)
                    .map_err(err("keygen"))?;
                me.put("key", &(&seed, &public))?;
                (me.seed, me.public) = (seed, public);
            }
        }
        me.dir.write().unwrap().insert(me.id.clone(), me.public.clone());
        Ok(me)
    }

    /// Makes every row written a place where the process can die.
    pub fn arm(&mut self) {
        self.conn
            .update_hook(Some(|_, _: &str, _: &str, _| crash::point()))
            .expect("update hook");
    }
    pub fn step_done(&self, n: u32) -> bool {
        self.get::<bool>(&format!("step{n}")).unwrap().unwrap_or(false)
    }
    /// Queues a note and remembers that this step of a script is done.
    pub fn note_step(&mut self, n: u32, text: &str) -> Res<()> {
        let uid = self.uid();
        self.atomically(|| {
            self.queue(&uid, "note", text.as_bytes(), None)?;
            self.put(&format!("step{n}"), &true)
        })
    }

    fn provider(&self) -> Provider<'_, C> {
        Provider { crypto: &self.crypto, storage: SqliteStorageProvider::new(&self.conn) }
    }
    fn signer(&self) -> DeviceKey<'_, C> {
        DeviceKey { crypto: &self.crypto, seed: &self.seed }
    }
    fn credential(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: BasicCredential::new(self.id.clone().into_bytes()).into(),
            signature_key: self.public.clone().into(),
        }
    }

    // --- durable state -----------------------------------------------------

    fn get<T: DeserializeOwned>(&self, k: &str) -> Res<Option<T>> {
        let raw: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT v FROM app_state WHERE k=?1", [k], |r| r.get(0))
            .optional()
            .map_err(err("read state"))?;
        raw.map(|b| uncbor(&b).ok_or_else(|| format!("corrupt state {k}"))).transpose()
    }
    fn put<T: Serialize>(&self, k: &str, v: &T) -> Res<()> {
        self.conn
            .execute("INSERT OR REPLACE INTO app_state(k,v) VALUES(?1,?2)", params![k, cbor(v)])
            .map(|_| ())
            .map_err(err("write state"))
    }
    fn del(&self, k: &str) -> Res<()> {
        self.conn
            .execute("DELETE FROM app_state WHERE k=?1", [k])
            .map(|_| ())
            .map_err(err("delete state"))
    }
    /// Runs `f` so that all of its writes land, or none.
    fn atomically<T>(&self, f: impl FnOnce() -> Res<T>) -> Res<T> {
        if !self.transactions {
            return f();
        }
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(err("begin"))?;
        match f() {
            Ok(v) => {
                crash::point();
                self.conn.execute_batch("COMMIT").map_err(err("commit"))?;
                crash::point();
                Ok(v)
            }
            Err(e) => {
                self.conn.execute_batch("ROLLBACK").map_err(err("rollback"))?;
                Err(e)
            }
        }
    }

    pub fn head(&self) -> Res<Head> {
        Ok(self.get("head")?.unwrap_or_default())
    }
    pub fn muted(&self) -> Res<Option<Mute>> {
        self.get("mute")
    }
    fn mute(&self, why: Mute) -> Res<Verdict> {
        if self.muted()?.is_none() {
            self.put("mute", &why)?;
        }
        Ok(Verdict::Muted)
    }
    pub fn revoked(&self) -> Res<BTreeMap<Id, u64>> {
        Ok(self.get("revoked")?.unwrap_or_default())
    }
    pub fn inbox(&self) -> Res<Vec<(u64, String, Id, String)>> {
        let mut q = self
            .conn
            .prepare("SELECT seq,uid,author,text FROM inbox ORDER BY seq")
            .map_err(err("inbox"))?;
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(err("inbox"))?;
        rows.collect::<Result<_, _>>().map_err(err("inbox"))
    }
    pub fn notes(&self) -> Vec<String> {
        self.inbox().unwrap().into_iter().map(|r| r.3).collect()
    }
    pub fn group(&self) -> Res<Option<MlsGroup>> {
        MlsGroup::load(self.provider().storage(), &group_id()).map_err(err("load group"))
    }
    /// Two clients agree on an epoch exactly when these are equal.
    pub fn state(&self) -> (u64, Vec<u8>) {
        let g = self.group().unwrap().expect("a group");
        (g.epoch().as_u64(), g.epoch_authenticator().as_slice().to_vec())
    }
    pub fn admins(&self, g: &MlsGroup) -> BTreeSet<Id> {
        g.extensions().unknown(POLICY).and_then(|e| uncbor(&e.0)).unwrap_or_default()
    }
    fn uid(&mut self) -> String {
        self.counter += 1;
        format!("{}-{}-{}", self.id, self.boot, self.counter)
    }

    // --- joining -----------------------------------------------------------

    pub fn create(&mut self, admins: &BTreeSet<Id>) -> Res<()> {
        let cfg = MlsGroupCreateConfig::builder()
            .ciphersuite(SUITE)
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .max_past_epochs(self.past_epochs)
            .use_ratchet_tree_extension(true)
            .capabilities(capabilities())
            .with_group_context_extensions(policy(admins)?)
            .build();
        self.atomically(|| {
            MlsGroup::new_with_group_id(
                &self.provider(),
                &self.signer(),
                &cfg,
                group_id(),
                self.credential(),
            )
            .map(|_| ())
            .map_err(err("create"))
        })
    }

    pub fn key_package(&self) -> Res<KeyPackage> {
        self.key_package_valid_for(Lifetime::default())
    }
    pub fn key_package_valid_for(&self, l: Lifetime) -> Res<KeyPackage> {
        KeyPackage::builder()
            .leaf_node_capabilities(capabilities())
            .key_package_lifetime(l)
            .build(SUITE, &self.provider(), &self.signer(), self.credential())
            .map(|b| b.into_key_package())
            .map_err(err("key package"))
    }

    // --- sending -----------------------------------------------------------

    fn signed(&self, uid: String, cited: Head, body: Body) -> Res<Draft> {
        let mut d = Draft { uid, author: self.id.clone(), cited, body, sig: vec![] };
        if !matches!(d.body, Body::App(_)) {
            d.sig = self.signer().sign(&d.to_sign()).map_err(err("sign"))?;
        }
        Ok(d)
    }
    fn queue(&self, uid: &str, kind: &str, plain: &[u8], draft: Option<&Draft>) -> Res<()> {
        self.conn
            .execute(
                "INSERT INTO outbox(uid,kind,plain,draft) VALUES(?1,?2,?3,?4)",
                params![uid, kind, plain, draft.map(cbor)],
            )
            .map(|_| ())
            .map_err(err("queue"))
    }

    /// Writes a note in the outbox. Nothing is encrypted yet.
    pub fn note(&mut self, text: &str) -> Res<String> {
        let uid = self.uid();
        self.queue(&uid, "note", text.as_bytes(), None)?;
        Ok(uid)
    }

    fn encrypt(&self, uid: &str, plain: &[u8]) -> Res<Draft> {
        let mut g = self.group()?.ok_or("not in the group")?;
        let cited = self.head()?;
        g.set_aad(cbor(&(uid, &cited)));
        let msg = g
            .create_message(&self.provider(), &self.signer(), plain)
            .map_err(err("encrypt"))?
            .to_bytes()
            .map_err(err("encode"))?;
        self.signed(uid.into(), cited, Body::App(msg))
    }

    /// Encrypts one queued note and records the ciphertext, in one transaction.
    pub fn seal(&self, uid: &str) -> Res<Draft> {
        self.atomically(|| {
            let plain: Vec<u8> = self
                .conn
                .query_row("SELECT plain FROM outbox WHERE uid=?1", [uid], |r| r.get(0))
                .map_err(err("outbox"))?;
            let d = self.encrypt(uid, &plain)?;
            self.conn
                .execute("UPDATE outbox SET draft=?2 WHERE uid=?1", params![uid, cbor(&d)])
                .map_err(err("outbox"))?;
            Ok(d)
        })
    }

    /// Reads the log, then sends what is queued. A note refused because a
    /// commit came first is encrypted again under the new epoch.
    pub fn flush(&mut self, relay: &mut dyn Relay) -> Res<()> {
        loop {
            self.sync(relay)?;
            if let Some(m) = self.muted()? {
                return Err(format!("muted: {m:?}"));
            }
            let next: Option<(String, Option<Vec<u8>>)> = self
                .conn
                .query_row(
                    "SELECT uid,draft FROM outbox WHERE sent=0 ORDER BY n LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(err("outbox"))?;
            let Some((uid, draft)) = next else { return Ok(()) };
            let draft = match draft {
                Some(b) => uncbor(&b).ok_or("corrupt outbox")?,
                None => self.seal(&uid)?,
            };
            crash::point();
            let answer = relay.append(draft);
            crash::point();
            match answer {
                Ok(_) => self
                    .conn
                    .execute("UPDATE outbox SET sent=1 WHERE uid=?1", [&uid])
                    .map_err(err("outbox"))?,
                Err(Stale) => self
                    .conn
                    .execute("UPDATE outbox SET draft=NULL WHERE uid=?1", [&uid])
                    .map_err(err("outbox"))?,
            };
        }
    }
    pub fn send(&mut self, relay: &mut dyn Relay, text: &str) -> Res<String> {
        let uid = self.note(text)?;
        self.flush(relay)?;
        Ok(uid)
    }

    /// Prepares a commit. It counts only once the log shows it first and valid.
    pub fn propose(&mut self, change: Change) -> Res<Draft> {
        self.propose_step(None, change)
    }
    pub fn propose_step(&mut self, step: Option<u32>, change: Change) -> Res<Draft> {
        let uid = self.uid();
        self.atomically(|| {
            if let Some(m) = self.muted()? {
                return Err(format!("muted: {m:?}"));
            }
            let mut g = self.group()?.ok_or("not in the group")?;
            // A change that may already be on its way cannot be replaced: the
            // others would apply it, and this device could not. OpenMLS does
            // not check this in `commit_builder`.
            if g.pending_commit().is_some() && !without("one change") {
                return Err("a change is still waiting for the log".into());
            }
            let p = self.provider();
            let leaf = |g: &MlsGroup, id: &Id| {
                g.members()
                    .find(|m| m.credential.serialized_content() == id.as_bytes())
                    .map(|m| m.index)
                    .ok_or_else(|| format!("{id} is not a member"))
            };
            let (mut add, mut gone, mut ext, mut to) = (vec![], vec![], None, vec![]);
            let name = |k: &KeyPackage| {
                String::from_utf8_lossy(k.leaf_node().credential().serialized_content()).into_owned()
            };
            match change {
                Change::Add(k) => {
                    to = k.iter().map(name).collect();
                    add = k;
                }
                Change::Remove(ids) => {
                    for id in &ids {
                        gone.push(leaf(&g, id)?);
                    }
                }
                Change::Replace(id, k) => {
                    gone.push(leaf(&g, &id)?);
                    to = vec![id];
                    add = vec![*k];
                }
                Change::Refresh => {}
                Change::Admins(a) => ext = Some(policy(&a)?),
            }
            let mut b = g
                .commit_builder()
                .force_self_update(true)
                .leaf_node_lifetime_policy(LeafNodeLifetimePolicy::Skip)
                .propose_adds(add)
                .propose_removals(gone);
            if let Some(e) = ext {
                b = b
                    .propose_group_context_extensions(e)
                    .map_err(err("policy"))?;
            }
            let bundle = b
                .load_psks(p.storage())
                .map_err(err("psks"))?
                .build(&self.crypto, &self.crypto, &self.signer(), |_| true)
                .map_err(err("build commit"))?
                .stage_commit(&p)
                .map_err(err("stage commit"))?;
            let welcome = bundle
                .to_welcome_msg()
                .map(|w| w.to_bytes().map_err(err("welcome")))
                .transpose()?;
            let bytes = bundle.commit().to_bytes().map_err(err("commit"))?;
            let d = self.signed(uid.clone(), self.head()?, Body::Commit(bytes))?;
            self.put("pending", &(&uid, &to, &welcome))?;
            self.queue(&uid, "commit", b"", Some(&d))?;
            if let Some(n) = step {
                self.put(&format!("step{n}"), &true)?;
            }
            Ok(d)
        })
    }
    pub fn change(&mut self, relay: &mut dyn Relay, change: Change) -> Res<()> {
        self.sync(relay)?;
        self.propose(change)?;
        self.flush(relay)
    }

    pub fn revoke(&mut self, relay: &mut dyn Relay, target: &str) -> Res<()> {
        let uid = self.uid();
        let d = self.signed(uid.clone(), self.head()?, Body::Revoke(target.into()))?;
        self.queue(&uid, "revoke", b"", Some(&d))?;
        self.flush(relay)
    }

    // --- reading -----------------------------------------------------------

    pub fn sync(&self, relay: &dyn Relay) -> Res<Vec<(u64, Verdict)>> {
        self.sync_some(relay, usize::MAX)
    }
    pub fn sync_some(&self, relay: &dyn Relay, max: usize) -> Res<Vec<(u64, Verdict)>> {
        let mut out = vec![];
        for e in relay.since(self.head()?.seq).into_iter().take(max) {
            let v = self.atomically(|| self.receive(&e))?;
            out.push((e.seq, v));
        }
        Ok(out)
    }

    /// Handles one entry and moves the cursor.
    fn receive(&self, e: &Entry) -> Res<Verdict> {
        let head = self.head()?;
        if e.seq != head.seq + 1 {
            return Err(format!("gap in the log at {}", e.seq));
        }
        let now = Head { seq: e.seq, digest: e.chain(&head.digest) };
        let verdict = self.judge(e, &now)?;
        self.put("head", &now)?;
        self.conn
            .execute("INSERT INTO heads(seq,digest) VALUES(?1,?2)", params![now.seq, now.digest])
            .map_err(err("heads"))?;
        Ok(verdict)
    }

    /// Compares what the author had read with what this device was shown. The
    /// citation must already be authenticated.
    fn check_citation(&self, at: u64, cited: &Head, witness: &Id) -> Res<Option<Verdict>> {
        if cited.seq >= at && !without("citation beyond") {
            // The author had read further than the place where its entry
            // stands: something was withheld here, or added there.
            return self
                .mute(Mute::Fork {
                    at: cited.seq,
                    mine: vec![],
                    theirs: cited.digest.clone(),
                    witness: witness.clone(),
                })
                .map(Some);
        }
        let mine: Option<Vec<u8>> = if cited.seq == 0 {
            Some(vec![])
        } else {
            self.conn
                .query_row("SELECT digest FROM heads WHERE seq=?1", [cited.seq], |r| r.get(0))
                .optional()
                .map_err(err("heads"))?
        };
        match mine {
            Some(m) if m != cited.digest && !without("digest") => self
                .mute(Mute::Fork {
                    at: cited.seq,
                    mine: m,
                    theirs: cited.digest.clone(),
                    witness: witness.clone(),
                })
                .map(Some),
            _ => Ok(None),
        }
    }

    fn outer_signature_holds(&self, d: &Draft) -> bool {
        let dir = self.dir.read().unwrap();
        dir.get(&d.author).is_some_and(|k| {
            self.crypto
                .verify_signature(SignatureScheme::MLDSA87, &d.to_sign(), k, &d.sig)
                .is_ok()
        })
    }
    fn i_sent(&self, uid: &str) -> Res<bool> {
        self.conn
            .query_row("SELECT 1 FROM outbox WHERE uid=?1", [uid], |_| Ok(()))
            .optional()
            .map(|o| o.is_some())
            .map_err(err("outbox"))
    }

    fn judge(&self, e: &Entry, now: &Head) -> Res<Verdict> {
        let d = &e.draft;
        let app = matches!(d.body, Body::App(_));
        if !app
            && self.rules == Rules::Hardened
            && !without("outer signature")
            && !self.outer_signature_holds(d)
        {
            return Ok(Verdict::Ignored("outer signature"));
        }
        if d.author == self.id && !without("restored") && !self.i_sent(&d.uid)? {
            // Notes are not signed outside MLS, but whoever can write under
            // this name can also silence the device in other ways.
            return self.mute(Mute::Restored { seq: e.seq });
        }
        if !app {
            if let Some(v) = self.check_citation(e.seq, &d.cited, &d.author)? {
                return Ok(v);
            }
        }
        match &d.body {
            Body::Checkpoint => Ok(Verdict::Applied),
            Body::Revoke(id) => {
                let mut r = self.revoked()?;
                r.entry(id.clone()).or_insert(e.seq);
                self.put("revoked", &r)?;
                Ok(Verdict::Applied)
            }
            Body::Welcome { to, at, bytes } if to.contains(&self.id) && d.author != self.id => {
                self.join(at, bytes)
            }
            Body::Welcome { .. } => Ok(Verdict::Ignored("not for me")),
            Body::Commit(b) => self.commit(e, b, now),
            Body::App(b) => self.read(e, b),
        }
    }

    fn join(&self, at: &Head, bytes: &[u8]) -> Res<Verdict> {
        // The inviter vouches for the log up to the commit that added us.
        let mine: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT digest FROM heads WHERE seq=?1", [at.seq], |r| r.get(0))
            .optional()
            .map_err(err("heads"))?;
        if mine.as_ref() != Some(&at.digest) {
            return self.mute(Mute::Fork {
                at: at.seq,
                mine: mine.unwrap_or_default(),
                theirs: at.digest.clone(),
                witness: "inviter".into(),
            });
        }
        let w = MlsMessageIn::tls_deserialize_exact_bytes(bytes)
            .ok()
            .and_then(|m| match m.extract() {
                MlsMessageBodyIn::Welcome(w) => Some(w),
                _ => None,
            })
            .ok_or("welcome")?;
        let p = self.provider();
        StagedWelcome::build_from_welcome(&p, &join_config(self.past_epochs), w)
            .map_err(err("open welcome"))?
            .leaf_node_lifetime_policy(LeafNodeLifetimePolicy::Skip)
            .replace_old_group()
            .build()
            .map_err(err("check welcome"))?
            .into_group(&p)
            .map_err(err("join"))?;
        self.del("mute")?;
        self.del("pending")?;
        Ok(Verdict::Applied)
    }

    fn commit(&self, e: &Entry, bytes: &[u8], now: &Head) -> Res<Verdict> {
        let Some(mut g) = self.group()? else {
            return Ok(Verdict::Ignored("not in the group yet"));
        };
        if self.muted()?.is_some() || !g.is_active() {
            return Ok(Verdict::Ignored("muted"));
        }
        let Some(msg) = MlsMessageIn::tls_deserialize_exact_bytes(bytes)
            .ok()
            .and_then(|m| m.try_into_protocol_message().ok())
        else {
            return Ok(Verdict::Ignored("not MLS"));
        };
        if msg.group_id() != g.group_id() || msg.epoch() != g.epoch() {
            return Ok(Verdict::Ignored("another epoch came first"));
        }
        let author = &e.draft.author;
        let allowed = (self.admins(&g).contains(author) || without("policy"))
            && (self.revoked()?.get(author).is_none_or(|at| *at > e.seq) || without("revocation"));
        let p = self.provider();
        let pending: Option<(String, Vec<Id>, Option<Vec<u8>>)> = self.get("pending")?;
        if self.rules == Rules::Hardened && !allowed {
            if author == &self.id && pending.is_some() && !without("drop own") {
                g.clear_pending_commit(p.storage()).map_err(err("clear"))?;
                self.del("pending")?;
            }
            return Ok(Verdict::Ignored("author not allowed"));
        }
        if author == &self.id {
            return match pending {
                Some((uid, to, welcome)) if uid == e.draft.uid => {
                    g.merge_pending_commit(&p).map_err(err("merge own"))?;
                    self.del("pending")?;
                    if let Some(w) = welcome {
                        let uid = format!("{uid}-welcome");
                        let body = Body::Welcome { to, at: now.clone(), bytes: w };
                        let d = self.signed(uid.clone(), now.clone(), body)?;
                        self.queue(&uid, "welcome", b"", Some(&d))?;
                    }
                    Ok(Verdict::Applied)
                }
                // First and allowed, so the others apply it, and this device
                // no longer has what it takes to follow.
                _ if !without("forgotten") => {
                    self.mute(Mute::CutOff { seq: e.seq, author: author.clone() })
                }
                _ => Ok(Verdict::Ignored("own commit, already dropped")),
            };
        }
        let clock = match self.rules {
            Rules::Hardened if !without("log time") => LeafNodeLifetimePolicy::VerifyAt(e.time),
            Rules::Hardened => LeafNodeLifetimePolicy::Verify,
            Rules::Naive => LeafNodeLifetimePolicy::Verify,
        };
        let done = match g.process_message_with_lifetime_policy(&p, msg, clock) {
            Ok(m) => m,
            Err(e2)
                if self.rules == Rules::Hardened
                    && !without("cut off")
                    && is_private_failure(&e2) =>
            {
                return self.mute(Mute::CutOff { seq: e.seq, author: author.clone() });
            }
            Err(_) => return Ok(Verdict::Ignored("invalid commit")),
        };
        let inner = done.credential().serialized_content().to_vec();
        let ProcessedMessageContent::StagedCommitMessage(staged) = done.into_content() else {
            return Ok(Verdict::Ignored("not a commit"));
        };
        if inner != author.as_bytes() || !allowed {
            return Ok(Verdict::Ignored("author not allowed"));
        }
        let removed = staged.self_removed();
        // Our own commit, if any, lost this epoch.
        self.del("pending")?;
        g.merge_staged_commit(&p, *staged).map_err(err("merge"))?;
        if removed {
            return self.mute(Mute::Removed { seq: e.seq });
        }
        Ok(Verdict::Applied)
    }

    fn read(&self, e: &Entry, bytes: &[u8]) -> Res<Verdict> {
        let d = &e.draft;
        if d.author == self.id {
            let plain: Vec<u8> = self
                .conn
                .query_row("SELECT plain FROM outbox WHERE uid=?1", [&d.uid], |r| r.get(0))
                .map_err(err("outbox"))?;
            return self.keep(e, String::from_utf8_lossy(&plain).into_owned());
        }
        let Some(mut g) = self.group()? else { return Ok(Verdict::Unreadable) };
        if !g.is_active() {
            return Ok(Verdict::Unreadable);
        }
        let Some(msg) = MlsMessageIn::tls_deserialize_exact_bytes(bytes)
            .ok()
            .and_then(|m| m.try_into_protocol_message().ok())
        else {
            return Ok(Verdict::Ignored("not MLS"));
        };
        let done = match g.process_message(&self.provider(), msg) {
            Ok(m) => m,
            Err(_) => return Ok(Verdict::Unreadable),
        };
        let author = String::from_utf8_lossy(done.credential().serialized_content()).into_owned();
        let aad: Option<(String, Head)> = uncbor(done.aad());
        let ProcessedMessageContent::ApplicationMessage(m) = done.into_content() else {
            return Ok(Verdict::Ignored("not a note"));
        };
        // The envelope is only believed where the signed content repeats it.
        if !without("envelope")
            && (author != d.author || aad.as_ref() != Some(&(d.uid.clone(), d.cited.clone())))
        {
            return Ok(Verdict::Ignored("envelope differs from content"));
        }
        if let Some(v) = self.check_citation(e.seq, &d.cited, &author)? {
            return Ok(v);
        }
        self.keep(e, String::from_utf8_lossy(&m.into_bytes()).into_owned())
    }

    fn keep(&self, e: &Entry, text: String) -> Res<Verdict> {
        self.conn
            .execute(
                "INSERT INTO inbox(seq,uid,author,text) VALUES(?1,?2,?3,?4)",
                params![e.seq, e.draft.uid, e.draft.author, text],
            )
            .map_err(err("inbox"))?;
        Ok(Verdict::Note(text))
    }

    /// Test helper: opens a message with a group state kept aside.
    pub fn open_with(&self, g: &mut MlsGroup, m: MlsMessageIn) -> Res<()> {
        let m = m.try_into_protocol_message().map_err(err("not a group message"))?;
        g.process_message(&self.provider(), m).map(|_| ()).map_err(err("open"))
    }
    /// Test helper: loses the change being prepared.
    pub fn forget_pending(&self) -> Res<()> {
        let mut g = self.group()?.ok_or("not in the group")?;
        g.clear_pending_commit(self.provider().storage()).map_err(err("clear"))?;
        self.del("pending")
    }
    /// Test helper: signs with the device key.
    pub fn sign(&self, payload: &[u8]) -> Vec<u8> {
        self.signer().sign(payload).unwrap()
    }

    /// Signed outside the group, so that a member of another branch can read it.
    pub fn checkpoint(&mut self) -> Res<Draft> {
        let uid = self.uid();
        let d = self.signed(uid.clone(), self.head()?, Body::Checkpoint)?;
        self.queue(&uid, "checkpoint", b"", Some(&d))?;
        Ok(d)
    }
}
