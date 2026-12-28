//! The primitives of Agora on AWS-LC, behind the interface OpenMLS asks of a
//! provider. `agora-core` names none: the client picks this one.
//!
//! What is here signs and hashes: ML-DSA-87 (FIPS 204), with an empty context,
//! and SHA-2. No cipher suite is served yet. The key exchange comes with the
//! group, so an operation of HPKE answers `UnsupportedCiphersuite` until then.

use aws_lc_rs::signature::KeyPair as _;
use aws_lc_rs::{
    digest, rand,
    signature::{ML_DSA_87, ML_DSA_87_SIGNING, PqdsaKeyPair, UnparsedPublicKey},
};
use openmls_traits::{
    crypto::OpenMlsCrypto,
    random::OpenMlsRand,
    types::{
        AeadType, Ciphersuite, CryptoError, ExporterSecret, HashType, HpkeCiphertext, HpkeConfig,
        HpkeKeyPair, KemOutput, SignatureScheme,
    },
};
use tls_codec::SecretVLBytes;

/// The OpenMLS crypto and randomness provider.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AwsLc;

/// The signature every format of Agora names. A reader never has to ask which
/// one it got, and nothing here can be asked for another.
const SIGNATURE: SignatureScheme = SignatureScheme::MLDSA87;

/// Signs with the seed of a key pair of ML-DSA-87. A private key is that seed:
/// 32 bytes, from which FIPS 204 derives everything.
fn sign(seed: &[u8], message: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let pair = PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, seed)
        .map_err(|_| CryptoError::InvalidLength)?;
    let mut signature = vec![0u8; ML_DSA_87_SIGNING.signature_len()];
    let written = pair.sign(message, &mut signature).map_err(|_| CryptoError::SigningError)?;
    signature.truncate(written);
    Ok(signature)
}

impl OpenMlsCrypto for AwsLc {
    fn supports(&self, _suite: Ciphersuite) -> Result<(), CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
        Vec::new()
    }

    fn hkdf_extract(
        &self,
        _hash: HashType,
        _salt: &[u8],
        _ikm: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn hmac(
        &self,
        _hash: HashType,
        _key: &[u8],
        _message: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn hkdf_expand(
        &self,
        _hash: HashType,
        _prk: &[u8],
        _info: &[u8],
        _length: usize,
    ) -> Result<SecretVLBytes, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn hash(&self, hash: HashType, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let algorithm = match hash {
            HashType::Sha2_256 => &digest::SHA256,
            HashType::Sha2_384 => &digest::SHA384,
            HashType::Sha2_512 => &digest::SHA512,
        };
        Ok(digest::digest(algorithm, data).as_ref().to_vec())
    }

    fn aead_encrypt(
        &self,
        _alg: AeadType,
        _key: &[u8],
        _data: &[u8],
        _nonce: &[u8],
        _aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn aead_decrypt(
        &self,
        _alg: AeadType,
        _key: &[u8],
        _ciphertext: &[u8],
        _nonce: &[u8],
        _aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn signature_key_gen(&self, alg: SignatureScheme) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
        if alg != SIGNATURE {
            return Err(CryptoError::UnsupportedSignatureScheme);
        }
        let pair = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)
            .map_err(|_| CryptoError::CryptoLibraryError)?;
        let seed = pair.seed().map_err(|_| CryptoError::CryptoLibraryError)?;
        Ok((seed.as_ref().to_vec(), pair.public_key().as_ref().to_vec()))
    }

    fn verify_signature(
        &self,
        alg: SignatureScheme,
        data: &[u8],
        public_key: &[u8],
        signature: &[u8],
    ) -> Result<(), CryptoError> {
        if alg != SIGNATURE {
            return Err(CryptoError::UnsupportedSignatureScheme);
        }
        UnparsedPublicKey::new(&ML_DSA_87, public_key)
            .verify(data, signature)
            .map_err(|_| CryptoError::InvalidSignature)
    }

    fn sign(&self, alg: SignatureScheme, data: &[u8], key: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if alg != SIGNATURE {
            return Err(CryptoError::UnsupportedSignatureScheme);
        }
        sign(key, data)
    }

    fn hpke_seal(
        &self,
        _config: HpkeConfig,
        _pk_r: &[u8],
        _info: &[u8],
        _aad: &[u8],
        _plaintext: &[u8],
    ) -> Result<HpkeCiphertext, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn hpke_open(
        &self,
        _config: HpkeConfig,
        _input: &HpkeCiphertext,
        _sk_r: &[u8],
        _info: &[u8],
        _aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn hpke_setup_sender_and_export(
        &self,
        _config: HpkeConfig,
        _pk_r: &[u8],
        _info: &[u8],
        _context: &[u8],
        _length: usize,
    ) -> Result<(KemOutput, ExporterSecret), CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn hpke_setup_receiver_and_export(
        &self,
        _config: HpkeConfig,
        _enc: &[u8],
        _sk_r: &[u8],
        _info: &[u8],
        _context: &[u8],
        _length: usize,
    ) -> Result<ExporterSecret, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }

    fn derive_hpke_keypair(
        &self,
        _config: HpkeConfig,
        _ikm: &[u8],
    ) -> Result<HpkeKeyPair, CryptoError> {
        Err(CryptoError::UnsupportedCiphersuite)
    }
}

/// The random generator of the system failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RandomError;

impl std::fmt::Display for RandomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the random generator of the system failed")
    }
}

impl std::error::Error for RandomError {}

impl OpenMlsRand for AwsLc {
    type Error = RandomError;

    fn random_array<const N: usize>(&self) -> Result<[u8; N], RandomError> {
        let mut out = [0u8; N];
        rand::fill(&mut out).map_err(|_| RandomError)?;
        Ok(out)
    }

    fn random_vec(&self, length: usize) -> Result<Vec<u8>, RandomError> {
        let mut out = vec![0u8; length];
        rand::fill(&mut out).map_err(|_| RandomError)?;
        Ok(out)
    }
}
