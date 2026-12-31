//! A key on paper: it comes back whole, it signs, and a slip of the pen is refused.

#[path = "../../agora-core/tests/common/mod.rs"]
mod common;

use agora_awslc::AwsLc;
use agora_contract::directory::Level;
use agora_core::keys::{Code, Organisation, Pair, SEED_BYTES, Seed};
use agora_setup::{
    pair,
    paper::{Kind, Unread, read, write},
};
use common::{Grown, at, code, kept, person};
use openmls_traits::random::OpenMlsRand;

const KINDS: [Kind; 2] = [Kind::Organisation, Kind::Recovery];
/// The bytes from 0 to 31, written by another program.
const ORGANISATION: &str = "000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFY-KX8V";
const RECOVERY: &str = "000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFM-7J6S";

fn seed() -> Seed {
    Seed::from_bytes(&std::array::from_fn::<u8, SEED_BYTES, _>(|i| i as u8)).expect("32 bytes")
}

#[test]
fn a_code_is_written_as_the_page_says() {
    assert_eq!(*write(Kind::Organisation, &seed()), ORGANISATION);
    assert_eq!(*write(Kind::Recovery, &seed()), RECOVERY);
    let zeros = Seed::from_bytes(&[0; SEED_BYTES]).expect("32 bytes");
    assert_eq!(*write(Kind::Recovery, &zeros), format!("{}000E-NXVA", "0000-".repeat(12)));
}

#[test]
fn every_seed_comes_back() {
    let edges = [[0; SEED_BYTES], [0xff; SEED_BYTES]];
    // Each bit alone, then seeds drawn at random.
    let bits = (0..SEED_BYTES * 8).map(|bit| {
        let mut bytes = [0; SEED_BYTES];
        bytes[bit / 8] = 1 << (bit % 8);
        bytes
    });
    let drawn = (0..500).map(|_| AwsLc.random_array().expect("random bytes"));
    for bytes in edges.into_iter().chain(bits).chain(drawn) {
        for kind in KINDS {
            let seed = Seed::from_bytes(&bytes).expect("32 bytes");
            let text = write(kind, &seed);
            assert_eq!(text.split('-').map(str::len).collect::<Vec<_>>(), [4; 14]);
            assert!(read(kind, &text) == Ok(seed));
        }
    }
}

#[test]
fn a_seed_alone_gives_its_public_key() {
    for _ in 0..20 {
        let drawn = Pair::generate(&AwsLc).expect("a key pair");
        assert_eq!(pair(drawn.seed.clone()).expect("the pair"), drawn);
    }
}

#[test]
fn a_code_typed_again_signs_a_line_that_counts() {
    let mut g = Grown::new();
    let reader = g.member.id.clone();
    let paper = write(Kind::Recovery, &g.member_code.0.seed);
    let typed = paper.to_lowercase().replace('-', " ");
    let old = Code(pair(read(Kind::Recovery, &typed).expect("the code")).expect("the pair"));
    let (tablet, next) = (person(Level::Shared), code());
    let line = g.ledger.recover(&AwsLc, &g.admin.id, &g.member_person, &tablet, &old, &next);
    kept(line, &g.world, &mut g.ledger, &g.admin.id);
    let read_back = g.reader(&reader);
    let last = at(read_back.position().number.get());
    assert_eq!(read_back.key(&tablet.id, last), Some(tablet.key.key.as_bytes()));
}

#[test]
fn the_code_of_an_organisation_typed_again_lets_a_person_in() {
    let mut g = Grown::new();
    let reader = g.member.id.clone();
    let paper = write(Kind::Organisation, &g.organisation.0.seed);
    let key = read(Kind::Organisation, &paper).expect("the code");
    let organisation = Organisation(pair(key).expect("the pair"));
    let (newcomer, recovery) = (person(Level::Shared), code());
    let id = agora_core::ids::person(&AwsLc).expect("an identifier");
    let line = g.ledger.enrol(&AwsLc, &g.admin.id, &organisation, &id, &newcomer, &recovery);
    kept(line, &g.world, &mut g.ledger, &g.admin.id);
    let read_back = g.reader(&reader);
    let last = at(read_back.position().number.get());
    assert_eq!(read_back.key(&newcomer.id, last), Some(newcomer.key.key.as_bytes()));
}

/// The seed is a fixed one: 24 bits of check let one wrong code in 16 million pass.
#[test]
fn each_changed_sign_is_refused() {
    let mut tried = 0;
    for place in (0..RECOVERY.len()).filter(|place| place % 5 != 4) {
        for sign in "0123456789ABCDEFGHJKMNPQRSTVWXYZ".chars() {
            let mut changed = RECOVERY.to_owned();
            changed.replace_range(place..=place, &sign.to_string());
            if changed != RECOVERY {
                assert_eq!(read(Kind::Recovery, &changed), Err(Unread::Check), "{changed}");
                tried += 1;
            }
        }
    }
    assert_eq!(tried, 56 * 31);
}

#[test]
fn two_swapped_signs_are_refused() {
    let signs: Vec<char> = RECOVERY.chars().filter(|c| *c != '-').collect();
    let mut tried = 0;
    for one in 0..signs.len() {
        for other in one + 1..signs.len() {
            let mut swapped = signs.clone();
            swapped.swap(one, other);
            if swapped != signs {
                let text: String = swapped.iter().collect();
                assert_eq!(read(Kind::Recovery, &text), Err(Unread::Check), "{text}");
                tried += 1;
            }
        }
    }
    assert!(tried > 1_300, "{tried}");
}

#[test]
fn a_code_is_read_as_people_type_it() {
    let good = Ok(seed());
    for typed in [
        RECOVERY.to_lowercase(),
        RECOVERY.replace('-', ""),
        RECOVERY.replace('-', " \u{2013} "),
        RECOVERY.replace('-', "\u{a0}"),
        format!("\r\n  {}\t\n", RECOVERY.replace('-', "\n")),
        format!("\u{200e}{RECOVERY}"),
        format!("« {RECOVERY}. »"),
        // What the hand and the eye confuse.
        RECOVERY.replace('0', "O").replace('1', "l"),
        RECOVERY.replace('0', "o").replace('1', "I"),
    ] {
        assert!(read(Kind::Recovery, &typed) == good, "{typed}");
    }
    assert!(read(Kind::Organisation, &ORGANISATION.replace('V', "U")) == good);
}

#[test]
fn the_other_kind_of_code_is_named() {
    let organisation = read(Kind::Recovery, ORGANISATION).expect_err("another kind");
    assert_eq!(organisation, Unread::Other(Kind::Organisation));
    assert_eq!(
        organisation.french(),
        "ceci est le code de l'organisation, pas ton code de secours"
    );
    assert_eq!(
        organisation.to_string(),
        "this is the code of the organisation, not your recovery code"
    );
    let recovery = read(Kind::Organisation, RECOVERY).expect_err("another kind");
    assert_eq!(recovery, Unread::Other(Kind::Recovery));
}

#[test]
fn what_cannot_be_a_code_says_where() {
    let cut = &RECOVERY[..RECOVERY.len() - 1];
    assert_eq!(read(Kind::Recovery, cut), Err(Unread::Length(55)));
    assert_eq!(read(Kind::Recovery, &format!("{RECOVERY}0")), Err(Unread::Length(57)));
    assert_eq!(read(Kind::Recovery, ""), Err(Unread::Length(0)));
    let stained = RECOVERY.replacen("E209", "E2*9", 1);
    assert_eq!(read(Kind::Recovery, &stained), Err(Unread::Sign { group: 4 }));
    assert_eq!(read(Kind::Recovery, &format!("{RECOVERY}. Merci")), Err(Unread::After));
    assert_eq!(read(Kind::Recovery, &format!("é{RECOVERY}")), Err(Unread::Sign { group: 1 }));
}

#[test]
fn no_error_repeats_the_code() {
    let changed = RECOVERY.replacen('G', "H", 1);
    let stained = RECOVERY.replacen('G', "*", 1);
    for (kind, text) in [
        (Kind::Recovery, changed.as_str()),
        (Kind::Recovery, &stained),
        (Kind::Recovery, &RECOVERY[5..]),
        (Kind::Recovery, ORGANISATION),
    ] {
        let why = read(kind, text).expect_err("not this code");
        let shown = format!("{why:?} {why} {}", why.french());
        for group in RECOVERY.split('-').chain(ORGANISATION.split('-')) {
            assert!(!shown.contains(group), "{group} is in {shown}");
        }
    }
    let read = read(Kind::Recovery, RECOVERY);
    assert_eq!(format!("{read:?}"), "Ok(Seed(..))");
}
