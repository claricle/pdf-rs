//! PDF Name encoding (s7.3.5), mirroring `Pdfrb::Model::Cos::NameEncoding`:
//! non-printable or delimiter bytes are `#xx`-escaped on the wire, and
//! `#` itself is always escaped. Decoding resolves `#xx` sequences; an
//! invalid sequence stays a literal `#`.

/// Bytes that must be `#xx`-escaped on the wire: the delimiters, the
/// whitespace set, and `#`.
const ESCAPE_BYTES: &[u8] = b"()<>[]{}/% \t\n\x0c\r\x00#";

/// Decode to wire bytes: a leading `/` plus `#xx` escapes.
pub fn encode(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 1);
    out.push(b'/');
    for &byte in raw {
        if ESCAPE_BYTES.contains(&byte) || !byte.is_ascii_graphic() {
            out.extend_from_slice(format!("#{byte:02X}").as_bytes());
        } else {
            out.push(byte);
        }
    }
    out
}

/// Wire bytes (with or without the leading slash) to the decoded name.
pub fn decode(raw: &[u8]) -> Vec<u8> {
    let raw = raw.strip_prefix(b"/").unwrap_or(raw);
    let mut out = Vec::with_capacity(raw.len());
    let mut index = 0usize;
    while index < raw.len() {
        if raw[index] == b'#' {
            match raw.get(index + 1..index + 3) {
                Some(hex) if hex.iter().all(|b| hex_value(*b).is_some()) => {
                    out.push(hex_value(hex[0]).unwrap() * 16 + hex_value(hex[1]).unwrap());
                    index += 3;
                }
                _ => {
                    out.push(b'#');
                    index += 1;
                }
            }
        } else {
            out.push(raw[index]);
            index += 1;
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_escapes_the_special_set() {
        assert_eq!(encode(b"Type"), b"/Type".to_vec());
        assert_eq!(encode(b"A B"), b"/A#20B".to_vec());
        assert_eq!(encode(b"Web#1"), b"/Web#231".to_vec());
        assert_eq!(encode(b"a(b"), b"/a#28b".to_vec());
        assert_eq!(encode(b"a\x01b"), b"/a#01b".to_vec());
    }

    #[test]
    fn decoding_resolves_valid_sequences_and_keeps_invalid_ones() {
        assert_eq!(decode(b"/A#20B"), b"A B".to_vec());
        assert_eq!(decode(b"A#zB"), b"A#zB".to_vec());
        assert_eq!(decode(b"A#2"), b"A#2".to_vec());
    }
}
