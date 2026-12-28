//! The keys: a pair signs and is restored, a private key never shows, and an
//! identifier is drawn as the formats ask.

use agora_awslc::AwsLc;
use agora_contract::{directory::KEY_BYTES, frame::SIGNATURE_BYTES};
use agora_core::{
    ids,
    keys::{Key, Mismatch, Pair, SEED_BYTES, Seed},
};

const MESSAGE: &[u8] = b"what a device signs";

#[test]
fn a_pair_signs_and_its_key_agrees() {
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    let signature = pair.seed.sign(&AwsLc, MESSAGE).expect("a signature");
    assert_eq!(signature.len(), SIGNATURE_BYTES);
    assert_eq!(pair.key.as_bytes().len(), KEY_BYTES);
    assert_eq!(pair.seed.as_bytes().len(), SEED_BYTES);
    assert!(agora_core::holds(&AwsLc, pair.key.as_bytes(), MESSAGE, &signature));
}

#[test]
fn two_signatures_of_one_message_differ() {
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    let one = pair.seed.sign(&AwsLc, MESSAGE).expect("a signature");
    let other = pair.seed.sign(&AwsLc, MESSAGE).expect("a signature");
    assert_ne!(one, other, "ML-DSA draws randomness to sign: an entry is signed once");
}

#[test]
fn a_changed_message_signature_or_key_is_refused() {
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    let signature = pair.seed.sign(&AwsLc, MESSAGE).expect("a signature");
    let key = pair.key.as_bytes();
    assert!(!agora_core::holds(&AwsLc, key, b"what it did not sign", &signature));
    for place in [0, SIGNATURE_BYTES / 2, SIGNATURE_BYTES - 1] {
        let mut changed = signature.clone();
        changed[place] ^= 1;
        assert!(
            !agora_core::holds(&AwsLc, key, MESSAGE, &changed),
            "byte {place} of the signature"
        );
    }
    let mut changed = key.to_vec();
    changed[KEY_BYTES / 2] ^= 1;
    assert!(!agora_core::holds(&AwsLc, &changed, MESSAGE, &signature));
    assert!(!agora_core::holds(&AwsLc, &key[..KEY_BYTES - 1], MESSAGE, &signature));
    assert!(!agora_core::holds(&AwsLc, key, MESSAGE, &signature[..SIGNATURE_BYTES - 1]));
}

#[test]
fn a_pair_comes_back_from_a_vault_and_no_other_key_passes() {
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    let (seed, key) = (pair.seed.clone(), pair.key.clone());
    assert_eq!(Pair::restore(&AwsLc, seed, key).expect("the same pair"), pair);
    let stranger = Pair::generate(&AwsLc).expect("a key pair");
    assert_eq!(Pair::restore(&AwsLc, pair.seed, stranger.key), Err(Mismatch));
    assert_eq!(Pair::restore(&AwsLc, stranger.seed, pair.key), Err(Mismatch));
}

#[test]
fn a_seed_of_another_length_is_refused() {
    for length in [0, SEED_BYTES - 1, SEED_BYTES + 1] {
        assert!(Seed::from_bytes(&vec![7u8; length]).is_err(), "{length} bytes");
    }
    let seed = Seed::from_bytes(&[7u8; SEED_BYTES]).expect("32 bytes");
    assert_eq!(seed.as_bytes(), &[7u8; SEED_BYTES]);
}

#[test]
fn a_private_key_never_shows() {
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    assert_eq!(format!("{:?}", pair.seed), "Seed(..)");
    let shown = format!("{pair:?} {:?}", pair.seed);
    let hex: String = pair.seed.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    // Four bytes of the seed: less shows in the fingerprint of the key by chance.
    for run in hex.as_bytes().chunks(8) {
        let run = std::str::from_utf8(run).expect("hexadecimal");
        assert!(!shown.contains(run), "a byte of the seed is in {shown}");
    }
}

#[test]
fn a_key_is_named_by_the_digest_of_its_bytes() {
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    let mut other = pair.key.as_bytes().to_vec();
    other[0] ^= 1;
    let other = Key::from_bytes(&other).expect("a key");
    assert_ne!(pair.key.fingerprint(), other.fingerprint());
    assert_eq!(format!("{:?}", pair.key), format!("Key({})", pair.key.fingerprint()));
    assert!(Key::from_bytes(&[0u8; KEY_BYTES - 1]).is_err());
    assert!(Key::from_bytes(&[0u8; KEY_BYTES + 1]).is_err());
}

#[test]
fn identifiers_are_drawn_as_the_formats_ask() {
    let one = ids::request(&AwsLc).expect("an identifier");
    let other = ids::request(&AwsLc).expect("an identifier");
    assert_ne!(one, other);
    let drawn = [
        ids::log(&AwsLc).expect("an identifier").to_string(),
        ids::device(&AwsLc).expect("an identifier").to_string(),
        ids::request(&AwsLc).expect("an identifier").to_string(),
        ids::message(&AwsLc).expect("an identifier").to_string(),
        ids::person(&AwsLc).expect("an identifier").to_string(),
        ids::agent(&AwsLc).expect("an identifier").to_string(),
    ];
    assert!(drawn.iter().collect::<std::collections::BTreeSet<_>>().len() == drawn.len());
    for text in drawn {
        assert!(
            text.len() == 32
                && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{text}"
        );
    }
}
