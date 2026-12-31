//! Bytes as signs that a person can copy: base 32, five bits each, the first bits first.

pub(crate) const GROUP: usize = 4;
/// Digits and capitals, without I, L, O and U.
const SIGNS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The last sign is filled with zeros when the bytes stop inside it.
pub(crate) fn write(bytes: &[u8]) -> impl Iterator<Item = char> {
    (0..(bytes.len() * 8).div_ceil(5)).map(|sign| {
        let value = (sign * 5..sign * 5 + 5).fold(0, |value, bit| {
            let byte = bytes.get(bit / 8).copied().unwrap_or(0);
            value << 1 | byte >> (7 - bit % 8) & 1
        });
        char::from(SIGNS[usize::from(value)])
    })
}

/// Groups of four signs, with a dash between them.
pub(crate) fn groups(bytes: &[u8], out: &mut String) {
    for (place, sign) in write(bytes).enumerate() {
        if place > 0 && place % GROUP == 0 {
            out.push('-');
        }
        out.push(sign);
    }
}

/// A sign that no writing here has, after this many good ones.
pub(crate) struct Foreign(pub usize);

/// Reads signs into `out`, which holds zeros, and answers how many there are. Those that go
/// past its end are counted and left out. Spaces, line breaks and dashes do not count.
pub(crate) fn read(text: &str, out: &mut [u8]) -> Result<usize, Foreign> {
    let mut count = 0;
    for c in text.chars().filter(|c| !gap(*c)) {
        // The four letters that are not signs can only stand for the ones they look like.
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            'U' => 'V',
            c => c,
        };
        let value = SIGNS.iter().position(|sign| char::from(*sign) == c).ok_or(Foreign(count))?;
        for place in 0..5 {
            let bit = count * 5 + place;
            if let Some(byte) = out.get_mut(bit / 8) {
                *byte |= ((value >> (4 - place) & 1) as u8) << (7 - bit % 8);
            }
        }
        count += 1;
    }
    Ok(count)
}

/// What does not show, or shows as a space.
pub(crate) fn blank(c: char) -> bool {
    let slipped_in = matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
    c.is_whitespace() || slipped_in
}

fn gap(c: char) -> bool {
    // The dashes are the ones that a word processor puts in place of the plain one.
    blank(c) || matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}')
}
