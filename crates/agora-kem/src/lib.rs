//! The only native binding not covered by the safe provider API.
use zeroize::Zeroizing;

const MLKEM1024_NID: i32 = aws_lc_sys::NID_MLKEM1024;
pub const MLKEM1024_SEED: usize = 64;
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
pub fn expand(seed: &[u8; MLKEM1024_SEED]) -> Option<(Vec<u8>, Zeroizing<Vec<u8>>)> {
    let mut pk = vec![0u8; MLKEM1024_PK];
    let mut sk = Zeroizing::new(vec![0u8; MLKEM1024_SK]);
    // SAFETY: every pointer is either null-checked or points into a live
    // buffer whose exact size is passed along, and both objects are freed on
    // every path.
    let ok = unsafe {
        let ctx = aws_lc_sys::EVP_PKEY_CTX_new_id(aws_lc_sys::EVP_PKEY_KEM, core::ptr::null_mut());
        if ctx.is_null() {
            return None;
        }
        let mut pkey = core::ptr::null_mut();
        let mut seed_len = seed.len();
        let mut pk_len = pk.len();
        let mut sk_len = sk.len();
        let ok = aws_lc_sys::EVP_PKEY_CTX_kem_set_params(ctx, MLKEM1024_NID) == 1
            && aws_lc_sys::EVP_PKEY_keygen_init(ctx) == 1
            && keygen_deterministic(ctx, &mut pkey, seed.as_ptr(), &mut seed_len) == 1
            && !pkey.is_null()
            && aws_lc_sys::EVP_PKEY_get_raw_public_key(pkey, pk.as_mut_ptr(), &mut pk_len) == 1
            && aws_lc_sys::EVP_PKEY_get_raw_private_key(pkey, sk.as_mut_ptr(), &mut sk_len) == 1
            && pk_len == MLKEM1024_PK
            && sk_len == MLKEM1024_SK;
        aws_lc_sys::EVP_PKEY_free(pkey);
        aws_lc_sys::EVP_PKEY_CTX_free(ctx);
        ok
    };
    ok.then_some((pk, sk))
}
