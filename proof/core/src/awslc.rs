//! OpenMLS on `aws-lc-rs`, for one ciphersuite: ML-KEM-1024, AES-256-GCM,
//! SHA-384, ML-DSA-87.
//!
//! The HPKE key schedule stays in `hpke-rs`; this module only plugs the
//! primitives in.

use aws_lc_rs::{
    aead, digest, hkdf, hmac, kem, rand,
    signature::{ML_DSA_87, ML_DSA_87_SIGNING, PqdsaKeyPair, UnparsedPublicKey},
};
use aws_lc_rs::signature::KeyPair as _;
use hpke_rs::Hpke;
use hpke_rs_crypto::{
    HpkeCrypto, HpkeDefaultPrng, TryCryptoRng, TryRng,
    error::Error as HpkeError,
    types::{self as hpke_types, KemAlgorithm, SingleStageKdfAlgorithm, TwoStageKdfAlgorithm},
};
use openmls_traits::{
    crypto::OpenMlsCrypto,
    random::OpenMlsRand,
    types::{
        AeadType, Ciphersuite, CryptoError, ExporterSecret, HashType, HpkeCiphertext, HpkeConfig,
        HpkeKemType, HpkeKeyPair, KemOutput, SignatureScheme,
    },
};
use tls_codec::SecretVLBytes;

const MLKEM1024_NID: i32 = aws_lc_sys::NID_MLKEM1024;
const MLKEM1024_SEED: usize = 64;
const MLKEM1024_SK: usize = 3168;
const MLKEM1024_PK: usize = 1568;

// `aws-lc-rs` has no ML-KEM key generation from a seed, which MLS needs to
// derive path keys. AWS-LC has it, but `aws-lc-sys` only binds it on its
// tier-one targets, and not on iOS. The symbol is present everywhere.
unsafe extern "C" {
    #[link_name = "aws_lc_0_48_0_EVP_PKEY_keygen_deterministic"]
    fn keygen_deterministic(
        ctx: *mut aws_lc_sys::EVP_PKEY_CTX,
        out: *mut *mut aws_lc_sys::EVP_PKEY,
        seed: *const u8,
        seed_len: *mut usize,
    ) -> core::ffi::c_int;
}

/// Expands a 64-byte seed into `(encapsulation key, expanded decapsulation key)`.
fn mlkem1024_from_seed(seed: &[u8]) -> Result<(Vec<u8>, Vec<u8>), HpkeError> {
    if seed.len() != MLKEM1024_SEED {
        return Err(HpkeError::KemInvalidSecretKey);
    }
    let fail = || HpkeError::CryptoLibraryError("ML-KEM-1024 key generation".into());
    let mut pk = vec![0u8; MLKEM1024_PK];
    let mut sk = vec![0u8; MLKEM1024_SK];
    // SAFETY: every pointer is either null-checked or points into a live
    // buffer whose exact size is passed along, and both objects are freed on
    // every path.
    let ok = unsafe {
        let ctx = aws_lc_sys::EVP_PKEY_CTX_new_id(aws_lc_sys::EVP_PKEY_KEM, core::ptr::null_mut());
        if ctx.is_null() {
            return Err(fail());
        }
        let mut pkey = core::ptr::null_mut();
        let mut seed_len = seed.len();
        let mut pk_len = pk.len();
        let mut sk_len = sk.len();
        let ok = aws_lc_sys::EVP_PKEY_CTX_kem_set_params(ctx, MLKEM1024_NID) == 1
            && aws_lc_sys::EVP_PKEY_keygen_init(ctx) == 1
            && keygen_deterministic(ctx, &mut pkey, seed.as_ptr(), &mut seed_len) == 1
            && aws_lc_sys::EVP_PKEY_get_raw_public_key(pkey, pk.as_mut_ptr(), &mut pk_len) == 1
            && aws_lc_sys::EVP_PKEY_get_raw_private_key(pkey, sk.as_mut_ptr(), &mut sk_len) == 1
            && pk_len == MLKEM1024_PK
            && sk_len == MLKEM1024_SK;
        aws_lc_sys::EVP_PKEY_free(pkey);
        aws_lc_sys::EVP_PKEY_CTX_free(ctx);
        ok
    };
    if ok { Ok((pk, sk)) } else { Err(fail()) }
}

fn hmac_alg(h: HashType) -> hmac::Algorithm {
    match h {
        HashType::Sha2_256 => hmac::HMAC_SHA256,
        HashType::Sha2_384 => hmac::HMAC_SHA384,
        HashType::Sha2_512 => hmac::HMAC_SHA512,
    }
}

fn hkdf_alg(h: HashType) -> hkdf::Algorithm {
    match h {
        HashType::Sha2_256 => hkdf::HKDF_SHA256,
        HashType::Sha2_384 => hkdf::HKDF_SHA384,
        HashType::Sha2_512 => hkdf::HKDF_SHA512,
    }
}

fn two_stage(alg: TwoStageKdfAlgorithm) -> HashType {
    match alg {
        TwoStageKdfAlgorithm::HkdfSha256 => HashType::Sha2_256,
        TwoStageKdfAlgorithm::HkdfSha384 => HashType::Sha2_384,
        TwoStageKdfAlgorithm::HkdfSha512 => HashType::Sha2_512,
    }
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn extract(h: HashType, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac_alg(h), salt), ikm).as_ref().to_vec()
}

fn expand(h: HashType, prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, ()> {
    let mut out = vec![0u8; len];
    hkdf::Prk::new_less_safe(hkdf_alg(h), prk)
        .expand(&[info], Len(len))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| ())?;
    Ok(out)
}

fn seal(key: &[u8], nonce: &[u8], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>, ()> {
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| ())?,
    );
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| ())?;
    let mut buf = msg.to_vec();
    key.seal_in_place_append_tag(nonce, aead::Aad::from(aad), &mut buf)
        .map_err(|_| ())?;
    Ok(buf)
}

fn open(key: &[u8], nonce: &[u8], aad: &[u8], ct: &[u8]) -> Result<Vec<u8>, ()> {
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| ())?,
    );
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| ())?;
    let mut buf = ct.to_vec();
    let len = key
        .open_in_place(nonce, aead::Aad::from(aad), &mut buf)
        .map_err(|_| ())?
        .len();
    buf.truncate(len);
    Ok(buf)
}

#[derive(Debug)]
pub struct HpkeAwsLc;

pub struct Prng;

impl TryRng for Prng {
    type Error = HpkeError;
    fn try_next_u32(&mut self) -> Result<u32, HpkeError> {
        let mut b = [0; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn try_next_u64(&mut self) -> Result<u64, HpkeError> {
        let mut b = [0; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), HpkeError> {
        rand::fill(dst).map_err(|_| HpkeError::InsufficientRandomness)
    }
}
impl TryCryptoRng for Prng {}

impl HpkeDefaultPrng for HpkeAwsLc {
    fn try_prng() -> Result<Prng, HpkeError> {
        Ok(Prng)
    }
}

impl HpkeCrypto for HpkeAwsLc {
    type HpkePrng = Prng;

    fn name() -> String {
        "aws-lc-rs".into()
    }
    fn supports_kdf(alg: hpke_types::KdfAlgorithm) -> Result<(), HpkeError> {
        TwoStageKdfAlgorithm::try_from(alg).map(|_| ())
    }
    fn supports_kem(alg: KemAlgorithm) -> Result<(), HpkeError> {
        match alg {
            KemAlgorithm::MlKem1024 => Ok(()),
            _ => Err(HpkeError::UnknownKemAlgorithm),
        }
    }
    fn supports_aead(alg: hpke_types::AeadAlgorithm) -> Result<(), HpkeError> {
        match alg {
            hpke_types::AeadAlgorithm::Aes256Gcm | hpke_types::AeadAlgorithm::HpkeExport => Ok(()),
            _ => Err(HpkeError::UnknownAeadAlgorithm),
        }
    }
    fn kdf_extract(
        alg: TwoStageKdfAlgorithm,
        salt: &[u8],
        ikm: &[u8],
    ) -> Result<Vec<u8>, HpkeError> {
        Ok(extract(two_stage(alg), salt, ikm))
    }
    fn kdf_expand(
        alg: TwoStageKdfAlgorithm,
        prk: &[u8],
        info: &[u8],
        len: usize,
    ) -> Result<Vec<u8>, HpkeError> {
        expand(two_stage(alg), prk, info, len).map_err(|_| HpkeError::HpkeInvalidOutputLength)
    }
    fn kdf_derive(
        _: SingleStageKdfAlgorithm,
        _: &[u8],
        _: usize,
    ) -> Result<Vec<u8>, HpkeError> {
        Err(HpkeError::UnknownKdfAlgorithm)
    }
    fn dh(_: KemAlgorithm, _: &[u8], _: &[u8]) -> Result<Vec<u8>, HpkeError> {
        Err(HpkeError::UnsupportedKemOperation)
    }
    fn secret_to_public(_: KemAlgorithm, _: &[u8]) -> Result<Vec<u8>, HpkeError> {
        Err(HpkeError::UnsupportedKemOperation)
    }
    fn dh_validate_sk(_: KemAlgorithm, _: &[u8]) -> Result<Vec<u8>, HpkeError> {
        Err(HpkeError::UnsupportedKemOperation)
    }
    fn kem_key_gen(alg: KemAlgorithm, prng: &mut Prng) -> Result<(Vec<u8>, Vec<u8>), HpkeError> {
        let mut seed = [0u8; MLKEM1024_SEED];
        prng.try_fill_bytes(&mut seed)?;
        Self::kem_key_gen_derand(alg, &seed)
    }
    /// The private key is kept as its 64-byte seed, as the other providers do.
    fn kem_key_gen_derand(
        alg: KemAlgorithm,
        seed: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), HpkeError> {
        Self::supports_kem(alg)?;
        let (pk, _) = mlkem1024_from_seed(seed)?;
        Ok((pk, seed.to_vec()))
    }
    fn kem_encaps(
        alg: KemAlgorithm,
        pk_r: &[u8],
        _: &mut Prng,
    ) -> Result<(Vec<u8>, Vec<u8>), HpkeError> {
        Self::supports_kem(alg)?;
        let ek = kem::EncapsulationKey::new(&kem::ML_KEM_1024, pk_r)
            .map_err(|_| HpkeError::KemInvalidPublicKey)?;
        let (ct, ss) = ek.encapsulate().map_err(|_| HpkeError::KemInvalidPublicKey)?;
        Ok((ss.as_ref().to_vec(), ct.as_ref().to_vec()))
    }
    fn kem_encaps_derand(
        _: KemAlgorithm,
        _: &[u8],
        _: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), HpkeError> {
        // `hpke-rs` then calls `kem_encaps`.
        Err(HpkeError::UnsupportedKemOperation)
    }
    fn kem_decaps(alg: KemAlgorithm, ct: &[u8], sk_r: &[u8]) -> Result<Vec<u8>, HpkeError> {
        Self::supports_kem(alg)?;
        let (_, sk) = mlkem1024_from_seed(sk_r)?;
        let dk = kem::DecapsulationKey::new(&kem::ML_KEM_1024, &sk)
            .map_err(|_| HpkeError::KemInvalidSecretKey)?;
        let ss = dk
            .decapsulate(ct.into())
            .map_err(|_| HpkeError::KemInvalidCiphertext)?;
        Ok(ss.as_ref().to_vec())
    }
    fn aead_seal(
        alg: hpke_types::AeadAlgorithm,
        key: &[u8],
        nonce: &[u8],
        aad: &[u8],
        msg: &[u8],
    ) -> Result<Vec<u8>, HpkeError> {
        Self::supports_aead(alg)?;
        seal(key, nonce, aad, msg).map_err(|_| HpkeError::AeadInvalidNonce)
    }
    fn aead_open(
        alg: hpke_types::AeadAlgorithm,
        key: &[u8],
        nonce: &[u8],
        aad: &[u8],
        msg: &[u8],
    ) -> Result<Vec<u8>, HpkeError> {
        Self::supports_aead(alg)?;
        open(key, nonce, aad, msg).map_err(|_| HpkeError::AeadOpenError)
    }
}

/// The OpenMLS crypto and randomness provider.
#[derive(Debug, Default, Clone, Copy)]
pub struct AwsLc;

const SUITE: Ciphersuite = Ciphersuite::MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87;

fn hpke(config: HpkeConfig) -> Result<Hpke<HpkeAwsLc>, CryptoError> {
    if !matches!(config.0, HpkeKemType::MlKem1024) {
        return Err(CryptoError::UnsupportedCiphersuite);
    }
    Ok(Hpke::new(
        hpke_rs::Mode::Base,
        KemAlgorithm::MlKem1024,
        hpke_types::KdfAlgorithm::HkdfSha384,
        hpke_types::AeadAlgorithm::Aes256Gcm,
    ))
}

impl OpenMlsCrypto for AwsLc {
    fn supports(&self, suite: Ciphersuite) -> Result<(), CryptoError> {
        if suite == SUITE { Ok(()) } else { Err(CryptoError::UnsupportedCiphersuite) }
    }
    fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
        vec![SUITE]
    }
    fn hkdf_extract(
        &self,
        h: HashType,
        salt: &[u8],
        ikm: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        Ok(extract(h, salt, ikm).into())
    }
    fn hmac(&self, h: HashType, key: &[u8], msg: &[u8]) -> Result<SecretVLBytes, CryptoError> {
        Ok(extract(h, key, msg).into())
    }
    fn hkdf_expand(
        &self,
        h: HashType,
        prk: &[u8],
        info: &[u8],
        len: usize,
    ) -> Result<SecretVLBytes, CryptoError> {
        expand(h, prk, info, len)
            .map(Into::into)
            .map_err(|_| CryptoError::HkdfOutputLengthInvalid)
    }
    fn hash(&self, h: HashType, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let alg = match h {
            HashType::Sha2_256 => &digest::SHA256,
            HashType::Sha2_384 => &digest::SHA384,
            HashType::Sha2_512 => &digest::SHA512,
        };
        Ok(digest::digest(alg, data).as_ref().to_vec())
    }
    fn aead_encrypt(
        &self,
        alg: AeadType,
        key: &[u8],
        data: &[u8],
        nonce: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        if alg != AeadType::Aes256Gcm {
            return Err(CryptoError::UnsupportedAeadAlgorithm);
        }
        seal(key, nonce, aad, data).map_err(|_| CryptoError::CryptoLibraryError)
    }
    fn aead_decrypt(
        &self,
        alg: AeadType,
        key: &[u8],
        ct: &[u8],
        nonce: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        if alg != AeadType::Aes256Gcm {
            return Err(CryptoError::UnsupportedAeadAlgorithm);
        }
        open(key, nonce, aad, ct).map_err(|_| CryptoError::AeadDecryptionError)
    }
    fn signature_key_gen(&self, alg: SignatureScheme) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
        if alg != SignatureScheme::MLDSA87 {
            return Err(CryptoError::UnsupportedSignatureScheme);
        }
        let kp = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)
            .map_err(|_| CryptoError::CryptoLibraryError)?;
        let seed = kp.seed().map_err(|_| CryptoError::CryptoLibraryError)?;
        Ok((seed.as_ref().to_vec(), kp.public_key().as_ref().to_vec()))
    }
    fn verify_signature(
        &self,
        alg: SignatureScheme,
        data: &[u8],
        pk: &[u8],
        sig: &[u8],
    ) -> Result<(), CryptoError> {
        if alg != SignatureScheme::MLDSA87 {
            return Err(CryptoError::UnsupportedSignatureScheme);
        }
        UnparsedPublicKey::new(&ML_DSA_87, pk)
            .verify(data, sig)
            .map_err(|_| CryptoError::InvalidSignature)
    }
    fn sign(&self, alg: SignatureScheme, data: &[u8], key: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if alg != SignatureScheme::MLDSA87 {
            return Err(CryptoError::UnsupportedSignatureScheme);
        }
        let kp = PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, key)
            .map_err(|_| CryptoError::InvalidLength)?;
        let mut sig = vec![0u8; ML_DSA_87_SIGNING.signature_len()];
        let n = kp.sign(data, &mut sig).map_err(|_| CryptoError::SigningError)?;
        sig.truncate(n);
        Ok(sig)
    }
    fn hpke_seal(
        &self,
        config: HpkeConfig,
        pk_r: &[u8],
        info: &[u8],
        aad: &[u8],
        ptxt: &[u8],
    ) -> Result<HpkeCiphertext, CryptoError> {
        let (kem_output, ciphertext) = hpke(config)?
            .seal(&pk_r.into(), info, aad, ptxt, None, None, None)
            .map_err(|_| CryptoError::CryptoLibraryError)?;
        Ok(HpkeCiphertext {
            kem_output: kem_output.into(),
            ciphertext: ciphertext.into(),
        })
    }
    fn hpke_open(
        &self,
        config: HpkeConfig,
        input: &HpkeCiphertext,
        sk_r: &[u8],
        info: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        hpke(config)?
            .open(
                input.kem_output.as_slice(),
                &sk_r.into(),
                info,
                aad,
                input.ciphertext.as_slice(),
                None,
                None,
                None,
            )
            .map_err(|_| CryptoError::HpkeDecryptionError)
    }
    fn hpke_setup_sender_and_export(
        &self,
        config: HpkeConfig,
        pk_r: &[u8],
        info: &[u8],
        ctx: &[u8],
        len: usize,
    ) -> Result<(KemOutput, ExporterSecret), CryptoError> {
        let (kem_output, context) = hpke(config)?
            .setup_sender(&pk_r.into(), info, None, None, None)
            .map_err(|_| CryptoError::SenderSetupError)?;
        let secret = context.export(ctx, len).map_err(|_| CryptoError::ExporterError)?;
        Ok((kem_output, secret.into()))
    }
    fn hpke_setup_receiver_and_export(
        &self,
        config: HpkeConfig,
        enc: &[u8],
        sk_r: &[u8],
        info: &[u8],
        ctx: &[u8],
        len: usize,
    ) -> Result<ExporterSecret, CryptoError> {
        let context = hpke(config)?
            .setup_receiver(enc, &sk_r.into(), info, None, None, None)
            .map_err(|_| CryptoError::ReceiverSetupError)?;
        let secret = context.export(ctx, len).map_err(|_| CryptoError::ExporterError)?;
        Ok(secret.into())
    }
    fn derive_hpke_keypair(
        &self,
        config: HpkeConfig,
        ikm: &[u8],
    ) -> Result<HpkeKeyPair, CryptoError> {
        let (private, public) = hpke(config)?
            .derive_key_pair(ikm)
            .map_err(|_| CryptoError::CryptoLibraryError)?
            .into_keys();
        Ok(HpkeKeyPair {
            private: private.as_slice().into(),
            public: public.as_slice().into(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RandError;
impl std::fmt::Display for RandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the system random generator failed")
    }
}
impl std::error::Error for RandError {}

impl OpenMlsRand for AwsLc {
    type Error = RandError;
    fn random_array<const N: usize>(&self) -> Result<[u8; N], RandError> {
        let mut out = [0u8; N];
        rand::fill(&mut out).map_err(|_| RandError)?;
        Ok(out)
    }
    fn random_vec(&self, len: usize) -> Result<Vec<u8>, RandError> {
        let mut out = vec![0u8; len];
        rand::fill(&mut out).map_err(|_| RandError)?;
        Ok(out)
    }
}
