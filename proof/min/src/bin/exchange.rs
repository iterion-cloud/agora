//! The whole exchange in one process, for the platforms without a test harness.
#[cfg(any(feature = "mls-awslc", feature = "mls-rustcrypto"))]
fn main() {
    let ok = proof_min::mls::proof_exchange() == 1;
    println!("exchange on {}-{}: {}", std::env::consts::ARCH, std::env::consts::OS, if ok { "ok" } else { "FAILED" });
    std::process::exit(i32::from(!ok));
}
#[cfg(not(any(feature = "mls-awslc", feature = "mls-rustcrypto")))]
fn main() {}
