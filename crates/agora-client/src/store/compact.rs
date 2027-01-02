//! Group image v2. Keep the metadata as JSON, but store the provider's
//! opaque keys and values verbatim. Lengths and pair count are big-endian u64.
use super::{Error, Image, Storage};
use std::collections::BTreeSet;
use zeroize::Zeroizing;

pub(super) fn encode(image: &Image) -> Result<Zeroizing<Vec<u8>>, Error> {
    let group = Zeroizing::new(serde_json::to_vec(&image.group).map_err(|_| Error::StorageFormat)?);
    pack(&group, &image.storage)
}

fn pack(group: &[u8], storage: &Storage) -> Result<Zeroizing<Vec<u8>>, Error> {
    // Allocate once, before copying any private provider data.
    let mut size = group.len().checked_add(16).ok_or(Error::StorageFormat)?;
    let mut seen = BTreeSet::new();
    for (key, value) in storage {
        if !seen.insert(key) {
            return Err(Error::StorageFormat);
        }
        size = size
            .checked_add(16)
            .and_then(|n| n.checked_add(key.len()))
            .and_then(|n| n.checked_add(value.len()))
            .ok_or(Error::StorageFormat)?;
    }
    let mut out = Zeroizing::new(Vec::new());
    out.try_reserve_exact(size).map_err(|_| Error::StorageFormat)?;
    field(&mut out, group);
    out.extend_from_slice(&(storage.len() as u64).to_be_bytes());
    for (key, value) in storage {
        field(&mut out, key);
        field(&mut out, value);
    }
    Ok(out)
}

fn field(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u64).to_be_bytes());
    out.extend_from_slice(value);
}

fn number(bytes: &mut &[u8]) -> Result<usize, Error> {
    let (value, rest) = bytes.split_first_chunk().ok_or(Error::StorageFormat)?;
    *bytes = rest;
    usize::try_from(u64::from_be_bytes(*value)).map_err(|_| Error::StorageFormat)
}

fn take<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let len = number(bytes)?;
    let (value, rest) = bytes.split_at_checked(len).ok_or(Error::StorageFormat)?;
    *bytes = rest;
    Ok(value)
}

pub(super) fn decode(mut bytes: &[u8]) -> Result<Image, Error> {
    let group = serde_json::from_slice(take(&mut bytes)?).map_err(|_| Error::StorageFormat)?;
    Ok(Image { group, storage: entries(bytes)? })
}

fn entries(mut bytes: &[u8]) -> Result<Storage, Error> {
    let count = number(&mut bytes)?;
    if count > bytes.len() / 16 {
        return Err(Error::StorageFormat);
    }
    // Allocate only for complete pairs. Never let restore silently overwrite a key.
    let mut seen = BTreeSet::new();
    let mut storage = Vec::new();
    for _ in 0..count {
        let key = take(&mut bytes)?;
        let value = take(&mut bytes)?;
        if !seen.insert(key) {
            return Err(Error::StorageFormat);
        }
        storage.push((key.to_vec(), value.to_vec()));
    }
    if !bytes.is_empty() {
        return Err(Error::StorageFormat);
    }
    Ok(storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(mut bytes: &[u8]) -> Result<(&[u8], Storage), Error> {
        Ok((take(&mut bytes)?, entries(bytes)?))
    }

    #[test]
    fn opaque_bytes_survive_exactly_and_every_truncation_fails() {
        let pairs = vec![(vec![0, 255], vec![]), (vec![], (0..=255).collect())];
        let mut bytes = pack(b"{}", &pairs).unwrap();
        assert_eq!(bytes.len(), 16 + 2 + 32 + 2 + 256);
        assert!(unpack(&bytes).unwrap() == (b"{}".as_slice(), pairs));
        for n in 0..bytes.len() {
            assert!(unpack(&bytes[..n]).is_err());
        }
        bytes.push(0);
        assert!(unpack(&bytes).is_err());
    }

    #[test]
    fn reject_duplicate_keys_and_invalid_lengths_or_counts() {
        let duplicate = vec![(vec![1], vec![2]), (vec![1], vec![3])];
        assert!(pack(b"{}", &duplicate).is_err());
        let mut two = pack(b"", &vec![(vec![1], vec![]), (vec![2], vec![])]).unwrap();
        // Locate the second key after two headers, the first pair and its own length.
        two[16 + 17 + 8] = 1;
        assert!(unpack(&two).is_err());
        let bytes = pack(b"", &vec![(vec![], vec![])]).unwrap();
        for start in [0, 8, 16, 24] {
            let mut invalid = bytes.clone();
            invalid[start..start + 8].fill(255);
            assert!(unpack(&invalid).is_err());
        }
        assert!(decode(&bytes).is_err());
    }
}
