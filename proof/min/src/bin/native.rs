//! The native end of the browser test: hex lines on stdin and stdout.
#[cfg(any(feature = "mls-awslc", feature = "mls-rustcrypto"))]
fn main() {
    use proof_min::mls::Device;
    let hex = |b: Vec<u8>| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let line = || {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).unwrap();
        let s = s.trim();
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect::<Vec<u8>>()
    };
    let mut d = Device::new("native").unwrap();
    d.create().unwrap();
    println!("{}", hex(d.add(&line()).unwrap()));
    println!("{}", hex(d.write("from native").unwrap()));
    println!("{}", d.read(&line()).unwrap());
}
#[cfg(not(any(feature = "mls-awslc", feature = "mls-rustcrypto")))]
fn main() {}
