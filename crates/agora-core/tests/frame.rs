//! The frames with real keys. A signed entry opens under the key of its author,
//! and under no other. A frame moved to another log, or to another device,
//! counts for nothing. Every reason of the page is met. A note is bound to its
//! entry.

mod common;

use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    frame::{Detail, Envelope, FORMAT, Frame, Header, Point, Rejected, SIGNATURE_BYTES},
    ids::{LogId, Payload},
    relay::{Append, Chain, Entry, Kind, Position},
};
use agora_core::{
    frame::{self, Author, Error},
    keys::Key,
};
use common::{Grown, request};

/// The first bytes of an `MLSMessage`: a `PrivateMessage`, a `Welcome`.
const PRIVATE: [u8; 4] = [0, 1, 0, 2];
const WELCOME: [u8; 4] = [0, 1, 0, 3];

/// A frame of the first device of the organisation, as its author signs it.
fn sign(g: &Grown, log: &LogId, cites: Position, header: Header, content: Vec<u8>) -> Append {
    let request = request();
    let envelope = Envelope { log, device: &g.admin.id, request: &request, cites };
    let author = Author { device: &g.admin.id, key: &g.admin.key.seed };
    author.sign(&AwsLc, envelope, &header, content).expect("the frame is signed")
}

/// Posts a frame and gives the entry, with the log as far as it goes then.
fn posted(g: &Grown, log: &LogId, chain: &mut Chain, frame: Append) -> (Entry, Position) {
    let entry = g.world.post(&g.admin.id, log, &frame).expect("the relay takes the frame");
    chain.read(&entry).expect("in a row");
    (entry, chain.position())
}

/// The key of the first device, as the directory gives it where the frames cite.
fn key(g: &Grown, point: Point) -> Key {
    Key::from_bytes(
        g.ledger.key(&g.admin.id, point.number).expect("the directory knows the device"),
    )
    .expect("a key")
}

/// One case of the page: what came back, and the reason it had to come with.
fn see(met: &mut Vec<Rejected>, case: &str, read: Result<Frame<'_>, Error>, want: Rejected) {
    assert_eq!(read.err(), Some(Error::Frame(want)), "{case}");
    met.push(want);
}

#[test]
fn a_signed_frame_opens_under_the_key_of_its_author() {
    let mut g = Grown::new();
    let revoke = g.ledger.revoke(
        &AwsLc,
        &g.admin.id,
        agora_core::directory::By::Device(&g.admin),
        agora_contract::directory::Target::Device(g.machine.id.clone()),
    );
    common::kept(revoke, &g.world, &mut g.ledger, &g.admin.id);
    let (log, mut chain) = g.channel();
    let point = Grown::point(&g.ledger);
    let stranger = Key::from_bytes(g.member.key.key.as_bytes()).expect("a key");
    let statement = point.number;
    assert_eq!(g.ledger.revoked_by(statement).collect::<Vec<_>>(), [&g.machine.id]);
    let plain = [
        (Kind::Join, Header { directory: point, detail: Detail::Join }),
        (Kind::Checkpoint, Header { directory: point, detail: Detail::Checkpoint }),
        (Kind::Revocation, Header { directory: point, detail: Detail::Revocation { statement } }),
    ];
    for (kind, header) in plain {
        let frame = sign(&g, &log, chain.position(), header.clone(), Vec::new());
        assert_eq!(frame.kind, kind);
        let (entry, there) = posted(&g, &log, &mut chain, frame);
        assert_eq!(
            (entry.cites.number.get() + 1, entry.device.clone()),
            (there.number.get(), g.admin.id.clone())
        );
        let opened =
            frame::open(&AwsLc, &log, &entry, &key(&g, point)).expect("the signature holds");
        let content: &[u8] = &[];
        assert_eq!(
            (opened.header, opened.content, opened.signature.len()),
            (header, content, SIGNATURE_BYTES)
        );
        assert_eq!(frame::open(&AwsLc, &log, &entry, &stranger), Err(Error::Signature));
    }
    // A change, then the welcome that lets a device in: it names that change.
    let change = Header { directory: point, detail: Detail::Change };
    let frame = sign(&g, &log, chain.position(), change, [PRIVATE.as_slice(), &[5, 5]].concat());
    let (entry, there) = posted(&g, &log, &mut chain, frame);
    let opened = frame::open(&AwsLc, &log, &entry, &key(&g, point)).expect("the change holds");
    assert_eq!(opened.content, [PRIVATE.as_slice(), &[5, 5]].concat());
    let welcome = Header {
        directory: point,
        detail: Detail::Welcome {
            to: vec![g.member.id.clone()],
            change: Point { number: entry.number, digest: there.digest },
        },
    };
    let frame = sign(&g, &log, there, welcome.clone(), [WELCOME.as_slice(), &[6, 6]].concat());
    let (entry, _) = posted(&g, &log, &mut chain, frame);
    let opened = frame::open(&AwsLc, &log, &entry, &key(&g, point)).expect("the welcome holds");
    assert_eq!(
        (opened.header, opened.content),
        (welcome, [WELCOME.as_slice(), &[6, 6]].concat().as_slice())
    );
}

#[test]
fn a_frame_moved_to_another_log_or_device_is_refused() {
    let g = Grown::new();
    let (log, mut chain) = g.channel();
    let point = Grown::point(&g.ledger);
    let header = Header { directory: point, detail: Detail::Checkpoint };
    let request_id = request();
    let other_device =
        Envelope { log: &log, device: &g.member.id, request: &request_id, cites: chain.position() };
    let author = Author { device: &g.admin.id, key: &g.admin.key.seed };
    assert_eq!(
        author.sign(&AwsLc, other_device, &header, Vec::new()),
        Err(Error::Device),
        "author and envelope differ"
    );
    assert_eq!(author.bind(other_device, point), Err(Error::Device));
    let frame = sign(&g, &log, chain.position(), header, Vec::new());
    let (entry, _) = posted(&g, &log, &mut chain, frame);
    let key = key(&g, point);
    let (other, _) = g.channel();
    assert_eq!(frame::open(&AwsLc, &other, &entry, &key), Err(Error::Signature), "another log");
    // Everything the signature covers, taken from another entry.
    let mut bytes = entry.payload.as_bytes().to_vec();
    *bytes.last_mut().expect("signature") ^= 1;
    let elsewhere = [
        (
            "changed signature",
            Entry { payload: Payload::try_from(bytes).expect("frame"), ..entry.clone() },
        ),
        ("another device", Entry { device: g.member.id.clone(), ..entry.clone() }),
        ("another request", Entry { request: common::request(), ..entry.clone() }),
        ("another kind", Entry { kind: Kind::Join, ..entry.clone() }),
        (
            "another position cited",
            Entry { cites: Position { number: 0u8.into(), digest: point.digest }, ..entry.clone() },
        ),
    ];
    for (what, moved) in elsewhere {
        assert_eq!(frame::open(&AwsLc, &log, &moved, &key), Err(Error::Signature), "{what}");
    }
    assert_eq!(frame::open(&AwsLc, &log, &entry, &key).err(), None, "as it was posted");
}

#[test]
fn a_note_is_bound_to_its_entry() {
    let g = Grown::new();
    let (log, chain) = g.channel();
    let (other, _) = g.channel();
    let point = Grown::point(&g.ledger);
    let request = request();
    let envelope =
        Envelope { log: &log, device: &g.admin.id, request: &request, cites: chain.position() };
    let bound = Author { device: &g.admin.id, key: &g.admin.key.seed }
        .bind(envelope, point)
        .expect("the author matches");
    // MLS signs `bound` with the note. The relay only numbers the message.
    let note = Append {
        request,
        kind: Kind::Note,
        cites: chain.position(),
        payload: Payload::try_from([PRIVATE.as_slice(), &[1, 2, 3]].concat()).expect("not empty"),
    };
    let entry = g.world.post(&g.admin.id, &log, &note).expect("the relay takes the note");
    let header = frame::bound(&log, &entry, &bound).expect("bound to this entry");
    assert_eq!(header, Header { directory: point, detail: Detail::Note });
    assert_eq!(
        frame::bound(&other, &entry, &bound),
        Err(Error::Frame(Rejected::Bound)),
        "another log"
    );
    let moved = Entry { request: common::request(), ..entry.clone() };
    assert_eq!(
        frame::bound(&log, &moved, &bound),
        Err(Error::Frame(Rejected::Bound)),
        "another request"
    );
    let mut tampered = bound.clone();
    tampered[0] ^= 1;
    assert_eq!(frame::bound(&log, &entry, &tampered), Err(Error::Frame(Rejected::Bound)));
}

#[test]
fn every_reason_to_ignore_a_frame_is_met() {
    let g = Grown::new();
    let (log, mut chain) = g.channel();
    let point = Grown::point(&g.ledger);
    let start = chain.position();
    let header = Header { directory: point, detail: Detail::Checkpoint };
    let (entry, there) =
        posted(&g, &log, &mut chain, sign(&g, &log, start, header.clone(), Vec::new()));
    let key = key(&g, point);
    let mut met = Vec::new();

    // The line of a directory is not read as a frame.
    let line = g.world.page(&g.admin.id, &g.log, 0).expect("read").remove(0);
    see(&mut met, "kind", frame::open(&AwsLc, &g.log, &line, &key), Rejected::Kind);

    // An entry that cites itself: a client does not take it, whoever does.
    let itself = Entry {
        cites: Position { number: entry.number.into(), digest: point.digest },
        ..entry.clone()
    };
    see(&mut met, "position", frame::open(&AwsLc, &log, &itself, &key), Rejected::Position);
    // A request to come in that cites anything but the start of the log.
    let request = request();
    let late = Author { device: &g.admin.id, key: &g.admin.key.seed }.sign(
        &AwsLc,
        Envelope { log: &log, device: &g.admin.id, request: &request, cites: there },
        &Header { directory: point, detail: Detail::Join },
        Vec::new(),
    );
    assert_eq!(
        late.err(),
        Some(Error::Frame(Rejected::Position)),
        "a request signed for later than the start"
    );

    // Another version, not a list, a header that is not JSON, a content of
    // another kind, a signature of another length.
    let bytes = header.write();
    let signature = [7u8; SIGNATURE_BYTES];
    let sealed = |head: &[u8], content: &[u8], sig: &[u8]| {
        Payload::try_from(Fields::new(FORMAT).bytes(head).bytes(content).bytes(sig).done())
            .expect("not empty")
    };
    let cases = [
        (
            "format",
            Payload::try_from(
                Fields::new("agora.frame/1").bytes(&bytes).bytes(&PRIVATE).bytes(&signature).done(),
            )
            .expect("not empty"),
            Rejected::Format,
        ),
        (
            "framing",
            Payload::try_from(b"agora.frame/0".to_vec()).expect("not empty"),
            Rejected::Framing,
        ),
        ("header", sealed(b"{", &PRIVATE, &signature), Rejected::Header),
        ("content", sealed(&bytes, b"", &signature), Rejected::Content),
        ("signature", sealed(&bytes, &PRIVATE, b"x"), Rejected::Signature),
    ];
    for (case, payload, want) in cases {
        let forged = Entry { kind: Kind::Change, cites: start, payload, ..entry.clone() };
        see(&mut met, case, frame::open(&AwsLc, &log, &forged, &key), want);
    }
    // A note encrypted for another entry is refused where the note is bound.
    met.push(Rejected::Bound);

    assert_eq!(met.len(), Rejected::ALL.len(), "met: {met:?}");
    for why in Rejected::ALL {
        assert!(met.contains(&why), "{} was not met", why.as_str());
    }
}
