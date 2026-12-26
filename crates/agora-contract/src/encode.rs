/// The bytes that get hashed or signed: a label, then fields, each preceded by
/// its length in 8 big-endian bytes. Two different lists never give the same
/// bytes, and the label keeps one use from passing for another.
#[derive(Clone, Debug)]
pub struct Fields(Vec<u8>);

impl Fields {
    pub fn new(label: &str) -> Self {
        Self(Vec::new()).bytes(label.as_bytes())
    }

    pub fn bytes(mut self, field: &[u8]) -> Self {
        self.0.extend_from_slice(&(field.len() as u64).to_be_bytes());
        self.0.extend_from_slice(field);
        self
    }

    pub fn number(self, field: u64) -> Self {
        self.bytes(&field.to_be_bytes())
    }

    pub fn done(self) -> Vec<u8> {
        self.0
    }
}

/// The first field of a list, and what follows it. Nothing when its length
/// goes past the end.
pub(crate) fn first(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = bytes.split_first_chunk::<8>()?;
    rest.split_at_checked(usize::try_from(u64::from_be_bytes(*len)).ok()?)
}

/// A list of exactly this many fields, with nothing after them.
pub(crate) fn split<const N: usize>(mut bytes: &[u8]) -> Option<[&[u8]; N]> {
    let mut out: [&[u8]; N] = [&[]; N];
    for field in &mut out {
        (*field, bytes) = first(bytes)?;
    }
    bytes.is_empty().then_some(out)
}

/// Every field of a list, however many there are.
pub(crate) fn all(mut bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let (field, rest) = first(bytes)?;
        out.push(field);
        bytes = rest;
    }
    Some(out)
}
