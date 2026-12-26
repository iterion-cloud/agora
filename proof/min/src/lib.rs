//! The smallest useful client, in memory: joins, writes, reads. Built for the
//! browser and for phones, to run there and to weigh it.

#[cfg(feature = "base-awslc")]
mod base {
    /// Keeps `aws-lc-rs` in the binary the way an app that already uses it does.
    #[unsafe(no_mangle)]
    pub extern "C" fn proof_base(p: *const u8, n: usize) -> i32 {
        use aws_lc_rs::{aead, agreement, digest, kem, rand, signature};
        // SAFETY: the caller passes a readable buffer of `n` bytes.
        let b = unsafe { std::slice::from_raw_parts(p, n) };
        let d = digest::digest(&digest::SHA384, b);
        let mut r = [0u8; 32];
        let ok = rand::fill(&mut r).is_ok()
            && aead::UnboundKey::new(&aead::AES_256_GCM, &r).is_ok()
            && kem::DecapsulationKey::generate(&kem::ML_KEM_768).is_ok()
            && agreement::PrivateKey::generate(&agreement::ECDH_P384).is_ok()
            && signature::UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_ASN1, b)
                .verify(d.as_ref(), b)
                .is_ok();
        i32::from(ok)
    }
}

#[cfg(any(feature = "mls-awslc", feature = "mls-rustcrypto"))]
pub mod mls {
    use openmls::prelude::{tls_codec::Serialize as _, *};
    use openmls_memory_storage::MemoryStorage;
    use openmls_traits::{
        OpenMlsProvider,
        crypto::OpenMlsCrypto,
        signatures::{Signer, SignerError},
        types::{Ciphersuite, SignatureScheme},
    };

    #[cfg(feature = "mls-awslc")]
    type Backend = proof_core::awslc::AwsLc;
    #[cfg(not(feature = "mls-awslc"))]
    type Backend = openmls_rust_crypto::RustCrypto;

    const SUITE: Ciphersuite = Ciphersuite::MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87;

    #[derive(Default)]
    struct Provider {
        crypto: Backend,
        storage: MemoryStorage,
    }
    impl OpenMlsProvider for Provider {
        type CryptoProvider = Backend;
        type RandProvider = Backend;
        type StorageProvider = MemoryStorage;
        fn storage(&self) -> &MemoryStorage {
            &self.storage
        }
        fn crypto(&self) -> &Backend {
            &self.crypto
        }
        fn rand(&self) -> &Backend {
            &self.crypto
        }
    }

    struct Key<'a>(&'a Backend, &'a [u8]);
    impl Signer for Key<'_> {
        fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
            self.0
                .sign(SignatureScheme::MLDSA87, payload, self.1)
                .map_err(|_| SignerError::SigningError)
        }
        fn signature_scheme(&self) -> SignatureScheme {
            SignatureScheme::MLDSA87
        }
    }

    /// One device in one channel.
    pub struct Device {
        p: Provider,
        seed: Vec<u8>,
        who: CredentialWithKey,
        group: Option<MlsGroup>,
    }

    type Res<T> = Result<T, String>;
    fn err<E: std::fmt::Debug>(e: E) -> String {
        format!("{e:?}")
    }

    impl Device {
        pub fn new(name: &str) -> Res<Self> {
            let p = Provider::default();
            let (seed, public) =
                p.crypto.signature_key_gen(SignatureScheme::MLDSA87).map_err(err)?;
            let who = CredentialWithKey {
                credential: BasicCredential::new(name.as_bytes().to_vec()).into(),
                signature_key: public.into(),
            };
            Ok(Self { p, seed, who, group: None })
        }
        pub fn key_package(&self) -> Res<Vec<u8>> {
            KeyPackage::builder()
                .build(SUITE, &self.p, &Key(&self.p.crypto, &self.seed), self.who.clone())
                .map_err(err)?
                .key_package()
                .tls_serialize_detached()
                .map_err(err)
        }
        pub fn create(&mut self) -> Res<()> {
            let cfg = MlsGroupCreateConfig::builder()
                .ciphersuite(SUITE)
                .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
                .use_ratchet_tree_extension(true)
                .build();
            let key = Key(&self.p.crypto, &self.seed);
            self.group = Some(MlsGroup::new(&self.p, &key, &cfg, self.who.clone()).map_err(err)?);
            Ok(())
        }
        /// Returns the welcome for the added device.
        pub fn add(&mut self, key_package: &[u8]) -> Res<Vec<u8>> {
            let kp = KeyPackageIn::tls_deserialize_exact_bytes(key_package)
                .map_err(err)?
                .validate(&self.p.crypto, ProtocolVersion::Mls10)
                .map_err(err)?;
            let g = self.group.as_mut().ok_or("no group")?;
            let key = Key(&self.p.crypto, &self.seed);
            let (_, welcome, _) = g.add_members(&self.p, &key, &[kp]).map_err(err)?;
            g.merge_pending_commit(&self.p).map_err(err)?;
            welcome.to_bytes().map_err(err)
        }
        pub fn join(&mut self, welcome: &[u8]) -> Res<()> {
            let MlsMessageBodyIn::Welcome(w) =
                MlsMessageIn::tls_deserialize_exact_bytes(welcome).map_err(err)?.extract()
            else {
                return Err("not a welcome".into());
            };
            let cfg = MlsGroupJoinConfig::builder()
                .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
                .use_ratchet_tree_extension(true)
                .build();
            let g = StagedWelcome::new_from_welcome(&self.p, &cfg, w, None)
                .map_err(err)?
                .into_group(&self.p)
                .map_err(err)?;
            self.group = Some(g);
            Ok(())
        }
        pub fn write(&mut self, text: &str) -> Res<Vec<u8>> {
            let g = self.group.as_mut().ok_or("no group")?;
            let key = Key(&self.p.crypto, &self.seed);
            g.create_message(&self.p, &key, text.as_bytes())
                .map_err(err)?
                .to_bytes()
                .map_err(err)
        }
        pub fn read(&mut self, message: &[u8]) -> Res<String> {
            let g = self.group.as_mut().ok_or("no group")?;
            let m = MlsMessageIn::tls_deserialize_exact_bytes(message)
                .map_err(err)?
                .try_into_protocol_message()
                .map_err(err)?;
            match g.process_message(&self.p, m).map_err(err)?.into_content() {
                ProcessedMessageContent::ApplicationMessage(m) => {
                    String::from_utf8(m.into_bytes()).map_err(err)
                }
                _ => Err("not a note".into()),
            }
        }
    }

    /// Whole exchange between two devices, for the platforms without a harness.
    #[unsafe(no_mangle)]
    pub extern "C" fn proof_exchange() -> i32 {
        let run = || -> Res<bool> {
            let (mut a, mut b) = (Device::new("a")?, Device::new("b")?);
            a.create()?;
            b.join(&a.add(&b.key_package()?)?)?;
            let there = b.read(&a.write("ping")?)? == "ping";
            Ok(there && a.read(&b.write("pong")?)? == "pong")
        };
        i32::from(run() == Ok(true))
    }

    #[cfg(test)]
    #[test]
    fn exchange() {
        assert_eq!(proof_exchange(), 1);
    }
}

#[cfg(feature = "web")]
mod web {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    pub struct Device(super::mls::Device);

    #[wasm_bindgen]
    impl Device {
        #[wasm_bindgen(constructor)]
        pub fn new(name: &str) -> Result<Device, String> {
            super::mls::Device::new(name).map(Device)
        }
        pub fn key_package(&self) -> Result<Vec<u8>, String> {
            self.0.key_package()
        }
        pub fn create(&mut self) -> Result<(), String> {
            self.0.create()
        }
        pub fn add(&mut self, key_package: &[u8]) -> Result<Vec<u8>, String> {
            self.0.add(key_package)
        }
        pub fn join(&mut self, welcome: &[u8]) -> Result<(), String> {
            self.0.join(welcome)
        }
        pub fn write(&mut self, text: &str) -> Result<Vec<u8>, String> {
            self.0.write(text)
        }
        pub fn read(&mut self, message: &[u8]) -> Result<String, String> {
            self.0.read(message)
        }
    }
}
