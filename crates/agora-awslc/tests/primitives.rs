//! The primitives: one signature scheme, with the sizes the formats name, the
//! digests of SHA-2, and the group suite.

use agora_awslc::AwsLc;
use agora_contract::{
    Fields, directory::KEY_BYTES, frame::SIGNATURE_BYTES, ids::LogId, relay::Chain,
};
use agora_core::keys::{Pair, SEED_BYTES};
use openmls_traits::{
    crypto::OpenMlsCrypto,
    random::OpenMlsRand,
    types::{
        AeadType, Ciphersuite, CryptoError, HashType, HpkeAeadType, HpkeConfig, HpkeKdfType,
        HpkeKemType, SignatureScheme,
    },
};

const MLDSA: SignatureScheme = SignatureScheme::MLDSA87;
const SUITE: Ciphersuite = Ciphersuite::MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87;

fn hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2));
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("hex"), 16).expect("hex"))
        .collect()
}

#[test]
fn a_key_pair_has_the_sizes_the_formats_name() {
    let (seed, key) = AwsLc.signature_key_gen(MLDSA).expect("a key pair");
    assert_eq!((seed.len(), key.len()), (SEED_BYTES, KEY_BYTES));
    let signature = AwsLc.sign(MLDSA, b"signed", &seed).expect("a signature");
    assert_eq!(signature.len(), SIGNATURE_BYTES);
    assert_eq!(AwsLc.verify_signature(MLDSA, b"signed", &key, &signature), Ok(()));
    // A seed of another length is refused, not padded.
    assert_eq!(
        AwsLc.sign(MLDSA, b"signed", &seed[..SEED_BYTES - 1]),
        Err(CryptoError::InvalidLength)
    );
    assert_eq!(
        AwsLc.sign(MLDSA, b"signed", &[0u8; SEED_BYTES + 1]),
        Err(CryptoError::InvalidLength)
    );
}

/// A buffer that has to grow for the tag moves, and leaves the plaintext in the memory it
/// gives back. It would have doubled.
#[test]
fn the_plaintext_is_sealed_where_it_was_copied() {
    let sealed = AwsLc
        .aead_encrypt(AeadType::Aes256Gcm, &[1; 32], &[2; 100], &[3; 12], b"")
        .expect("a ciphertext");
    assert_eq!(sealed.len(), 116);
    assert!(sealed.capacity() < 200, "{}", sealed.capacity());
}

#[test]
fn two_signatures_of_one_message_differ() {
    let (seed, key) = AwsLc.signature_key_gen(MLDSA).expect("a key pair");
    let one = AwsLc.sign(MLDSA, b"signed", &seed).expect("a signature");
    let other = AwsLc.sign(MLDSA, b"signed", &seed).expect("a signature");
    assert_ne!(one, other);
    for signature in [one, other] {
        assert_eq!(AwsLc.verify_signature(MLDSA, b"signed", &key, &signature), Ok(()));
    }
}

#[test]
fn a_changed_message_signature_or_key_is_refused() {
    let (seed, key) = AwsLc.signature_key_gen(MLDSA).expect("a key pair");
    let signature = AwsLc.sign(MLDSA, b"signed", &seed).expect("a signature");
    let refused = Err(CryptoError::InvalidSignature);
    assert_eq!(AwsLc.verify_signature(MLDSA, b"other", &key, &signature), refused);
    for place in [0, SIGNATURE_BYTES / 2, SIGNATURE_BYTES - 1] {
        let mut changed = signature.clone();
        changed[place] ^= 1;
        assert_eq!(
            AwsLc.verify_signature(MLDSA, b"signed", &key, &changed),
            refused,
            "byte {place}"
        );
    }
    let mut changed = key.clone();
    changed[KEY_BYTES / 2] ^= 1;
    assert_eq!(AwsLc.verify_signature(MLDSA, b"signed", &changed, &signature), refused);
    assert_eq!(
        AwsLc.verify_signature(MLDSA, b"signed", &key[..KEY_BYTES - 1], &signature),
        refused
    );
    assert_eq!(
        AwsLc.verify_signature(MLDSA, b"signed", &key, &signature[..SIGNATURE_BYTES - 1]),
        refused
    );
}

#[test]
fn no_other_signature_scheme_is_served() {
    let refused = Some(CryptoError::UnsupportedSignatureScheme);
    for scheme in [
        SignatureScheme::ECDSA_SECP256R1_SHA256,
        SignatureScheme::ECDSA_SECP384R1_SHA384,
        SignatureScheme::ED25519,
        SignatureScheme::ED448,
        SignatureScheme::MLDSA44,
        SignatureScheme::MLDSA65,
    ] {
        assert_eq!(AwsLc.signature_key_gen(scheme).err(), refused, "{scheme:?}");
        assert_eq!(AwsLc.sign(scheme, b"", &[0u8; SEED_BYTES]).err(), refused, "{scheme:?}");
        assert_eq!(AwsLc.verify_signature(scheme, b"", &[], &[]).err(), refused, "{scheme:?}");
    }
}

#[test]
fn sha2_gives_its_reference_answers() {
    let hash = |hash, text: &str| AwsLc.hash(hash, text.as_bytes());
    assert_eq!(
        hash(HashType::Sha2_384, "abc"),
        Ok(hex(
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        ))
    );
    assert_eq!(
        hash(HashType::Sha2_384, ""),
        Ok(hex(
            "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b"
        ))
    );
    assert_eq!(
        hash(HashType::Sha2_256, "abc"),
        Ok(hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"))
    );
    assert_eq!(
        hash(HashType::Sha2_512, "abc"),
        Ok(hex(
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        ))
    );
}

#[test]
fn the_provider_hashes_as_the_contract_does() {
    // The digest of an empty log, and the fingerprint of a key: both come out
    // of AWS-LC as they do out of the crate of the formats.
    let log = LogId::try_from("0".repeat(32)).expect("an identifier");
    let bytes = Fields::new("agora.relay/0 log").bytes(log.as_str().as_bytes()).done();
    let digest = AwsLc.hash(HashType::Sha2_384, &bytes).expect("a digest");
    assert_eq!(digest, Chain::start(&log).position().digest.as_bytes());
    let pair = Pair::generate(&AwsLc).expect("a key pair");
    let digest = AwsLc.hash(HashType::Sha2_384, pair.key.as_bytes()).expect("a digest");
    assert_eq!(digest, pair.key.fingerprint().as_bytes());
}

#[test]
fn only_the_group_suite_is_served() {
    assert_eq!(AwsLc.supported_ciphersuites(), [SUITE]);
    AwsLc.supports(SUITE).expect("the group suite");
    let config =
        || HpkeConfig(HpkeKemType::MlKem1024, HpkeKdfType::HkdfSha384, HpkeAeadType::AesGcm256);
    let mut wrong = config();
    wrong.2 = HpkeAeadType::AesGcm128;
    assert_eq!(
        AwsLc.derive_hpke_keypair(wrong, &[1; 48]).err(),
        Some(CryptoError::UnsupportedCiphersuite)
    );
    let mut wrong = config();
    wrong.1 = HpkeKdfType::HkdfSha256;
    assert_eq!(
        AwsLc.derive_hpke_keypair(wrong, &[1; 48]).err(),
        Some(CryptoError::UnsupportedCiphersuite)
    );
}

#[test]
fn the_generator_never_repeats() {
    let one: [u8; 32] = AwsLc.random_array().expect("random bytes");
    let other: [u8; 32] = AwsLc.random_array().expect("random bytes");
    assert_ne!(one, other);
    assert_ne!(one, [0u8; 32]);
    let drawn = AwsLc.random_vec(KEY_BYTES).expect("random bytes");
    assert_eq!(drawn.len(), KEY_BYTES);
    assert!(drawn.chunks(8).any(|chunk| chunk != [0u8; 8]));
}
