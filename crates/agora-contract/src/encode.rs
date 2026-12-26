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
