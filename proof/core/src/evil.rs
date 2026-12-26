//! A committer that signs a perfectly formed commit in which some members
//! cannot open their share of the path.

use openmls_traits::{
    crypto::OpenMlsCrypto,
    random::OpenMlsRand,
    types::{
        AeadType, Ciphersuite, CryptoError, ExporterSecret, HashType, HpkeCiphertext, HpkeConfig,
        HpkeKeyPair, KemOutput, SignatureScheme,
    },
};
use std::sync::atomic::{AtomicIsize, Ordering};
use tls_codec::SecretVLBytes;

#[derive(Debug, Default)]
pub struct Evil<C> {
    pub inner: C,
    /// Spoils the ciphertext sealed when the countdown reaches zero.
    pub spoil_in: AtomicIsize,
}

impl<C: Default> Evil<C> {
    pub fn new() -> Self {
        Self { inner: C::default(), spoil_in: AtomicIsize::new(-1) }
    }
    pub fn spoil_nth(&self, n: isize) {
        self.spoil_in.store(n, Ordering::SeqCst);
    }
}

impl<C: OpenMlsCrypto> OpenMlsCrypto for Evil<C> {
    fn hpke_seal(
        &self,
        config: HpkeConfig,
        pk_r: &[u8],
        info: &[u8],
        aad: &[u8],
        ptxt: &[u8],
    ) -> Result<HpkeCiphertext, CryptoError> {
        let mut out = self.inner.hpke_seal(config, pk_r, info, aad, ptxt)?;
        if self.spoil_in.fetch_sub(1, Ordering::SeqCst) == 0 {
            let mut ct = out.ciphertext.as_slice().to_vec();
            ct[0] ^= 1;
            out.ciphertext = ct.into();
        }
        Ok(out)
    }
    fn supports(&self, s: Ciphersuite) -> Result<(), CryptoError> {
        self.inner.supports(s)
    }
    fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
        self.inner.supported_ciphersuites()
    }
    fn hkdf_extract(&self, h: HashType, s: &[u8], i: &[u8]) -> Result<SecretVLBytes, CryptoError> {
        self.inner.hkdf_extract(h, s, i)
    }
    fn hmac(&self, h: HashType, k: &[u8], m: &[u8]) -> Result<SecretVLBytes, CryptoError> {
        self.inner.hmac(h, k, m)
    }
    fn hkdf_expand(
        &self,
        h: HashType,
        p: &[u8],
        i: &[u8],
        l: usize,
    ) -> Result<SecretVLBytes, CryptoError> {
        self.inner.hkdf_expand(h, p, i, l)
    }
    fn hash(&self, h: HashType, d: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.inner.hash(h, d)
    }
    fn aead_encrypt(
        &self,
        a: AeadType,
        k: &[u8],
        d: &[u8],
        n: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        self.inner.aead_encrypt(a, k, d, n, aad)
    }
    fn aead_decrypt(
        &self,
        a: AeadType,
        k: &[u8],
        c: &[u8],
        n: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        self.inner.aead_decrypt(a, k, c, n, aad)
    }
    fn signature_key_gen(&self, a: SignatureScheme) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
        self.inner.signature_key_gen(a)
    }
    fn verify_signature(
        &self,
        a: SignatureScheme,
        d: &[u8],
        p: &[u8],
        s: &[u8],
    ) -> Result<(), CryptoError> {
        self.inner.verify_signature(a, d, p, s)
    }
    fn sign(&self, a: SignatureScheme, d: &[u8], k: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.inner.sign(a, d, k)
    }
    fn hpke_open(
        &self,
        c: HpkeConfig,
        i: &HpkeCiphertext,
        s: &[u8],
        info: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        self.inner.hpke_open(c, i, s, info, aad)
    }
    fn hpke_setup_sender_and_export(
        &self,
        c: HpkeConfig,
        p: &[u8],
        i: &[u8],
        e: &[u8],
        l: usize,
    ) -> Result<(KemOutput, ExporterSecret), CryptoError> {
        self.inner.hpke_setup_sender_and_export(c, p, i, e, l)
    }
    fn hpke_setup_receiver_and_export(
        &self,
        c: HpkeConfig,
        enc: &[u8],
        s: &[u8],
        i: &[u8],
        e: &[u8],
        l: usize,
    ) -> Result<ExporterSecret, CryptoError> {
        self.inner.hpke_setup_receiver_and_export(c, enc, s, i, e, l)
    }
    fn derive_hpke_keypair(&self, c: HpkeConfig, i: &[u8]) -> Result<HpkeKeyPair, CryptoError> {
        self.inner.derive_hpke_keypair(c, i)
    }
}

impl<C: OpenMlsRand> OpenMlsRand for Evil<C> {
    type Error = C::Error;
    fn random_array<const N: usize>(&self) -> Result<[u8; N], Self::Error> {
        self.inner.random_array()
    }
    fn random_vec(&self, len: usize) -> Result<Vec<u8>, Self::Error> {
        self.inner.random_vec(len)
    }
}
