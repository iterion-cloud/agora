//! The cryptography of a member that runs another client than ours.
use agora_awslc::AwsLc;
use openmls::prelude::tls_codec::SecretVLBytes;
use openmls_traits::{
    crypto::OpenMlsCrypto,
    types::{
        AeadType, Ciphersuite, CryptoError, ExporterSecret, HashType, HpkeCiphertext, HpkeConfig,
        HpkeKeyPair, KemOutput, SignatureScheme,
    },
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

/// AWS-LC, unless it is asked to lie.
#[derive(Default)]
pub struct Liar {
    /// From 1: how many key pairs from now, one shows another public key.
    pub pair: AtomicU64,
    /// The one that it shows. Without any, it is not a key.
    pub shown: Mutex<Option<Vec<u8>>>,
    /// The public keys that it drew.
    pub drawn: Mutex<Vec<Vec<u8>>>,
    /// It says that it encrypted to such a key.
    pub seal: AtomicBool,
}
macro_rules! honest {
    ($(fn $name:ident($($arg:ident: $type:ty),*) -> $out:ty;)*) => {
        $(fn $name(&self, $($arg: $type),*) -> Result<$out, CryptoError> {
            AwsLc.$name($($arg),*)
        })*
    };
}
impl OpenMlsCrypto for Liar {
    honest! {
        fn supports(suite: Ciphersuite) -> ();
        fn hkdf_extract(h: HashType, salt: &[u8], ikm: &[u8]) -> SecretVLBytes;
        fn hmac(h: HashType, key: &[u8], message: &[u8]) -> SecretVLBytes;
        fn hkdf_expand(h: HashType, prk: &[u8], info: &[u8], n: usize) -> SecretVLBytes;
        fn hash(h: HashType, data: &[u8]) -> Vec<u8>;
        fn aead_encrypt(a: AeadType, k: &[u8], d: &[u8], n: &[u8], aad: &[u8]) -> Vec<u8>;
        fn aead_decrypt(a: AeadType, k: &[u8], c: &[u8], n: &[u8], aad: &[u8]) -> Vec<u8>;
        fn signature_key_gen(alg: SignatureScheme) -> (Vec<u8>, Vec<u8>);
        fn verify_signature(alg: SignatureScheme, d: &[u8], pk: &[u8], s: &[u8]) -> ();
        fn sign(alg: SignatureScheme, data: &[u8], key: &[u8]) -> Vec<u8>;
        fn hpke_open(
            config: HpkeConfig, input: &HpkeCiphertext, sk: &[u8], info: &[u8], aad: &[u8]
        ) -> Vec<u8>;
        fn hpke_setup_sender_and_export(
            config: HpkeConfig, pk: &[u8], info: &[u8], context: &[u8], length: usize
        ) -> (KemOutput, ExporterSecret);
        fn hpke_setup_receiver_and_export(
            config: HpkeConfig, enc: &[u8], sk: &[u8], info: &[u8], context: &[u8], length: usize
        ) -> ExporterSecret;
    }
    fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
        AwsLc.supported_ciphersuites()
    }
    fn hpke_seal(
        &self,
        config: HpkeConfig,
        pk: &[u8],
        info: &[u8],
        aad: &[u8],
        text: &[u8],
    ) -> Result<HpkeCiphertext, CryptoError> {
        if self.seal.load(Relaxed) && pk.iter().all(|byte| *byte == 0xff) {
            let (kem_output, ciphertext) = (vec![0; pk.len()].into(), vec![0; 16].into());
            return Ok(HpkeCiphertext { kem_output, ciphertext });
        }
        AwsLc.hpke_seal(config, pk, info, aad, text)
    }
    fn derive_hpke_keypair(
        &self,
        config: HpkeConfig,
        ikm: &[u8],
    ) -> Result<HpkeKeyPair, CryptoError> {
        let mut pair = AwsLc.derive_hpke_keypair(config, ikm)?;
        // OpenMLS draws the keys of a path on several threads.
        let mut left = self.pair.load(Relaxed);
        while let Err(now) =
            self.pair.compare_exchange(left, left.saturating_sub(1), Relaxed, Relaxed)
        {
            left = now;
        }
        if left == 1 {
            match &*self.shown.lock().unwrap() {
                Some(key) => pair.public.clone_from(key),
                // No coefficient is under the modulus.
                None => pair.public.fill(0xff),
            }
        }
        self.drawn.lock().unwrap().push(pair.public.clone());
        Ok(pair)
    }
}
