//! Stream filters needed to read page content streams, cross-reference
//! streams and object streams.
//!
//! The reader decodes the stream payload through the `/Filter` chain
//! before parsing operators or xref entries. `FlateDecode` (zlib or raw
//! deflate) is implemented, with the PNG and TIFF `/DecodeParms`
//! predictors (s7.4.8.4, s7.4.4.3). Any other filter is refused with a
//! typed [`Error::Filter`] so the caller reports it loudly rather than
//! projecting garbage.

use std::io::Read;

use crate::error::{Error, Result};
use crate::model::Value;

fn dict_get<'a>(dict: &'a [(Value, Value)], key: &[u8]) -> Option<&'a Value> {
    dict.iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == key))
        .map(|(_, value)| value)
}

fn filter_names(dict: &[(Value, Value)]) -> Result<Vec<Vec<u8>>> {
    match dict_get(dict, b"Filter") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Name(name)) => Ok(vec![name.clone()]),
        Some(Value::Array(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::Name(name) => names.push(name.clone()),
                    _ => {
                        return Err(Error::Filter {
                            filter_name: None,
                            message: "a stream /Filter array must hold names".into(),
                        })
                    }
                }
            }
            Ok(names)
        }
        Some(_) => Err(Error::Filter {
            filter_name: None,
            message: "a stream /Filter must be a name or an array of names".into(),
        }),
    }
}

/// One filter's `/DecodeParms` (s7.4.8.4): the predictor and the row
/// geometry it applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodeParms {
    predictor: i64,
    columns: usize,
    colors: usize,
    bits_per_component: usize,
    /// LZWDecode's EarlyChange (s7.4.4.3): 1 increases the code length one
    /// code early (the default); 0 postpones as long as possible.
    early_change: i64,
}

impl Default for DecodeParms {
    fn default() -> Self {
        Self {
            predictor: 1,
            columns: 1,
            colors: 1,
            bits_per_component: 8,
            early_change: 1,
        }
    }
}

impl DecodeParms {
    fn from_dict(entries: &[(Value, Value)]) -> Self {
        let integer = |key: &[u8]| match dict_get(entries, key) {
            Some(Value::Integer(value)) => Some(*value),
            _ => None,
        };
        let mut parms = Self::default();
        if let Some(value) = integer(b"Predictor") {
            parms.predictor = value;
        }
        if let Some(value) = integer(b"Columns") {
            parms.columns = value.max(1) as usize;
        }
        if let Some(value) = integer(b"Colors") {
            parms.colors = value.max(1) as usize;
        }
        if let Some(value) = integer(b"BitsPerComponent") {
            parms.bits_per_component = value.max(1) as usize;
        }
        if let Some(value) = integer(b"EarlyChange") {
            parms.early_change = value;
        }
        parms
    }
}

/// The `/DecodeParms` entries aligned with the `/Filter` array: a single
/// dictionary belongs to the first filter, an array entry-wise.
fn decode_parms(dict: &[(Value, Value)], filter_count: usize) -> Vec<Option<DecodeParms>> {
    let mut out = vec![None; filter_count];
    match dict_get(dict, b"DecodeParms") {
        None | Some(Value::Null) => {}
        Some(Value::Dictionary(entries)) => {
            if let Some(slot) = out.first_mut() {
                *slot = Some(DecodeParms::from_dict(entries));
            }
        }
        Some(Value::Array(items)) => {
            for (slot, item) in out.iter_mut().zip(items.iter()) {
                if let Value::Dictionary(entries) = item {
                    *slot = Some(DecodeParms::from_dict(entries));
                }
            }
        }
        Some(_) => {}
    }
    out
}

fn inflate(bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut decoder = flate2::read::ZlibDecoder::new(bytes);
    if decoder.read_to_end(&mut out).is_ok() {
        return Ok(out);
    }
    // Some writers omit the zlib wrapper; accept a raw deflate stream too.
    out.clear();
    let mut raw = flate2::read::DeflateDecoder::new(bytes);
    raw.read_to_end(&mut out)
        .map_err(|error| error.to_string())?;
    Ok(out)
}

/// Decode one stream's payload through its `/Filter` chain.
///
/// # Errors
///
/// Returns [`Error::Filter`] for an unsupported filter, an unsupported
/// `/DecodeParms` predictor, or a corrupt compressed payload.
pub fn decode_stream(dict: &[(Value, Value)], bytes: &[u8]) -> Result<Vec<u8>> {
    let filters = filter_names(dict)?;
    if filters.is_empty() {
        return Ok(bytes.to_vec());
    }
    let parms = decode_parms(dict, filters.len());
    let mut data = bytes.to_vec();
    for (index, filter) in filters.iter().enumerate() {
        match filter.as_slice() {
            b"FlateDecode" | b"Fl" => {
                data = inflate(&data).map_err(|message| Error::Filter {
                    filter_name: Some("FlateDecode".into()),
                    message: format!("cannot inflate stream: {message}"),
                })?;
                data = apply_predictor(data, parms[index].as_ref())?;
            }
            b"LZWDecode" | b"LZW" => {
                let early_change = parms[index].map(|parms| parms.early_change).unwrap_or(1);
                data = lzw_decode(&data, early_change)?;
                data = apply_predictor(data, parms[index].as_ref())?;
            }
            b"ASCIIHexDecode" | b"AHx" => data = ascii_hex_decode(&data),
            b"ASCII85Decode" | b"A85" => data = ascii85_decode(&data)?,
            b"RunLengthDecode" | b"RL" => data = run_length_decode(&data),
            // Image codecs stay encoded: the payload is a JPEG/JPX/JBIG2
            // datum, and the image layer decodes it (pdfrb parity).
            b"DCTDecode" | b"DCT" | b"JPXDecode" | b"JBIG2Decode" => {}
            b"CCITTFaxDecode" | b"CCF" => {
                return Err(Error::Filter {
                    filter_name: Some("CCITTFaxDecode".into()),
                    message: "CCITTFaxDecode requires an external decoder (Group 3/4 fax)".into(),
                });
            }
            other => {
                return Err(Error::Filter {
                    filter_name: Some(String::from_utf8_lossy(other).into_owned()),
                    message: format!(
                        "unsupported stream filter {}",
                        String::from_utf8_lossy(other)
                    ),
                });
            }
        }
    }
    Ok(data)
}

/// Undo the `/DecodeParms` predictor the encoder applied (s7.4.8.4):
/// 1 = identity, 2 = TIFF, 10–15 = PNG (the row's first byte names the
/// filter used for that row).
fn apply_predictor(data: Vec<u8>, parms: Option<&DecodeParms>) -> Result<Vec<u8>> {
    let Some(parms) = parms else {
        return Ok(data);
    };
    match parms.predictor {
        1 => Ok(data),
        2 => tiff_predictor(&data, parms),
        10..=15 => png_predictor(&data, parms),
        other => Err(Error::Filter {
            filter_name: None,
            message: format!("unsupported stream predictor {other}"),
        }),
    }
}

fn predictor_overflow() -> Error {
    Error::Filter {
        filter_name: None,
        message: "predictor Columns/Colors/BitsPerComponent are too large".into(),
    }
}

/// Bits in one pixel (`Colors * BitsPerComponent`), refusing overflow.
fn pixel_bits(parms: &DecodeParms) -> Result<usize> {
    parms
        .colors
        .checked_mul(parms.bits_per_component)
        .ok_or_else(predictor_overflow)
}

fn row_length(parms: &DecodeParms) -> Result<usize> {
    let bits = pixel_bits(parms)?
        .checked_mul(parms.columns)
        .ok_or_else(predictor_overflow)?;
    Ok(bits.div_ceil(8))
}

/// PNG predictor unfiltering (RFC 2083 6.6): every row starts with a
/// filter-type byte, then the row's data. The filter types 0 None,
/// 1 Sub, 2 Up, 3 Average, 4 Paeth.
fn png_predictor(data: &[u8], parms: &DecodeParms) -> Result<Vec<u8>> {
    let row_len = row_length(parms)?;
    if row_len == 0 {
        return Ok(Vec::new());
    }
    let bpp = pixel_bits(parms)?.div_ceil(8).max(1);
    let mut out = Vec::with_capacity(data.len());
    let mut prev: Vec<u8> = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let filter_type = data[offset];
        let end = offset
            .saturating_add(1)
            .saturating_add(row_len)
            .min(data.len());
        let mut row = data[offset + 1..end].to_vec();
        match filter_type {
            1 => {
                for i in bpp..row.len() {
                    row[i] = row[i].wrapping_add(row[i - bpp]);
                }
            }
            2 => {
                for (i, byte) in row.iter_mut().enumerate() {
                    *byte = byte.wrapping_add(prev.get(i).copied().unwrap_or(0));
                }
            }
            3 => {
                for i in 0..row.len() {
                    let left = if i >= bpp { row[i - bpp] } else { 0 };
                    let up = prev.get(i).copied().unwrap_or(0);
                    row[i] = row[i].wrapping_add(((left as u16 + up as u16) / 2) as u8);
                }
            }
            4 => {
                for i in 0..row.len() {
                    let left = if i >= bpp { row[i - bpp] } else { 0 };
                    let up = prev.get(i).copied().unwrap_or(0);
                    let up_left = if i >= bpp {
                        prev.get(i - bpp).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    row[i] = row[i].wrapping_add(paeth(left, up, up_left));
                }
            }
            _ => {}
        }
        out.extend_from_slice(&row);
        prev = row;
        offset = end;
    }
    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i32::from(a) + i32::from(b) - i32::from(c);
    let pa = (p - i32::from(a)).abs();
    let pb = (p - i32::from(b)).abs();
    let pc = (p - i32::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// TIFF predictor 2 (s7.4.4.3): each sample becomes the sum of itself and
/// the sample `Colors` positions earlier in the row.
fn tiff_predictor(data: &[u8], parms: &DecodeParms) -> Result<Vec<u8>> {
    let row_len = row_length(parms)?;
    if row_len == 0 {
        return Ok(Vec::new());
    }
    let colors = parms.colors.max(1);
    match parms.bits_per_component {
        8 => {
            let mut out = data.to_vec();
            for row in out.chunks_mut(row_len) {
                for i in colors..row.len() {
                    row[i] = row[i].wrapping_add(row[i - colors]);
                }
            }
            Ok(out)
        }
        16 => {
            let mut out = data.to_vec();
            for row in out.chunks_mut(row_len) {
                let samples = row.len() / 2;
                let mut words: Vec<u16> = (0..samples)
                    .map(|i| u16::from_be_bytes([row[i * 2], row[i * 2 + 1]]))
                    .collect();
                for i in colors..words.len() {
                    words[i] = words[i].wrapping_add(words[i - colors]);
                }
                for (i, word) in words.iter().enumerate() {
                    let bytes = word.to_be_bytes();
                    row[i * 2] = bytes[0];
                    row[i * 2 + 1] = bytes[1];
                }
            }
            Ok(out)
        }
        bits => Err(Error::Filter {
            filter_name: None,
            message: format!("TIFF predictor with {bits}-bit components is not supported"),
        }),
    }
}

/// A pull-based, MSB-first bit reader for LZW code streams (s7.4.4.2).
struct BitReader<'a> {
    bytes: &'a [u8],
    bit_position: usize,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            bit_position: 0,
        }
    }

    fn read_bits(&mut self, width: u32) -> Option<u32> {
        let width = width as usize;
        if self.bit_position + width > self.bytes.len() * 8 {
            return None;
        }
        let mut value = 0u32;
        for _ in 0..width {
            let byte = self.bytes[self.bit_position / 8];
            let bit = (byte >> (7 - (self.bit_position % 8))) & 1;
            value = (value << 1) | u32::from(bit);
            self.bit_position += 1;
        }
        Some(value)
    }
}

/// LZWDecode (s7.4.4): 9–12-bit codes, clear = 256, EOD = 257. With the
/// default EarlyChange 1 the code length grows after table entry 511 /
/// 1023 / 2047 is created; EarlyChange 0 postpones it one code.
fn lzw_decode(data: &[u8], early_change: i64) -> Result<Vec<u8>> {
    const CLEAR: u32 = 256;
    const EOD: u32 = 257;
    let early = if early_change == 0 { 0usize } else { 1usize };

    let mut table: Vec<Vec<u8>> = (0..256u32).map(|byte| vec![byte as u8]).collect();
    table.push(Vec::new());
    table.push(Vec::new());
    let mut code_length = 9u32;
    let mut reader = BitReader::new(data);
    let mut previous: Option<Vec<u8>> = None;
    let mut out = Vec::new();

    while let Some(code) = reader.read_bits(code_length) {
        if code == EOD {
            break;
        }
        if code == CLEAR {
            table.truncate(256);
            table.push(Vec::new());
            table.push(Vec::new());
            code_length = 9;
            previous = None;
            continue;
        }
        let entry = if (code as usize) < table.len() {
            table[code as usize].clone()
        } else if code as usize == table.len() {
            let Some(previous) = &previous else {
                return Err(Error::Filter {
                    filter_name: Some("LZWDecode".into()),
                    message: format!("bad LZW code {code}"),
                });
            };
            let mut entry = previous.clone();
            entry.push(previous[0]);
            entry
        } else {
            return Err(Error::Filter {
                filter_name: Some("LZWDecode".into()),
                message: format!("bad LZW code {code}"),
            });
        };
        out.extend_from_slice(&entry);
        if let Some(previous) = &previous {
            if table.len() < 4096 {
                let mut new_entry = previous.clone();
                new_entry.push(entry[0]);
                table.push(new_entry);
                if code_length < 12 && table.len() > (1usize << code_length) - early {
                    code_length += 1;
                }
            }
        }
        previous = Some(entry);
    }
    Ok(out)
}

/// ASCII85Decode (s7.4.3): base-85 groups of five characters, `z` for
/// four zero bytes, EOD `~>`.
fn ascii85_decode(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut group: Vec<u8> = Vec::with_capacity(5);
    for &byte in data {
        match byte {
            b'z' => {
                if !group.is_empty() {
                    return Err(Error::Filter {
                        filter_name: Some("ASCII85Decode".into()),
                        message: format!("ASCII85Decode bad byte {byte}"),
                    });
                }
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
            b'~' => break,
            b if (33..=117).contains(&b) => {
                group.push(b);
                if group.len() == 5 {
                    out.extend_from_slice(&ascii85_group(&group));
                    group.clear();
                }
            }
            _ => {}
        }
    }
    if !group.is_empty() {
        let count = group.len();
        group.resize(5, b'u');
        let decoded = ascii85_group(&group);
        out.extend_from_slice(&decoded[..count - 1]);
    }
    Ok(out)
}

fn ascii85_group(group: &[u8]) -> [u8; 4] {
    let mut value = 0u64;
    for &byte in group {
        value = value * 85 + u64::from(byte - 33);
    }
    (value as u32).to_be_bytes()
}

/// ASCIIHexDecode (s7.4.2): hex digits up to the `>` EOD marker, an odd
/// final nibble padded with 0.
fn ascii_hex_decode(data: &[u8]) -> Vec<u8> {
    let mut nibbles: Vec<u8> = Vec::new();
    for &byte in data {
        if byte == b'>' {
            break;
        }
        if let Some(value) = hex_value(byte) {
            nibbles.push(value);
        }
    }
    if nibbles.len() % 2 == 1 {
        nibbles.push(0);
    }
    let mut out = Vec::with_capacity(nibbles.len() / 2);
    let mut index = 0usize;
    while index + 1 < nibbles.len() {
        out.push((nibbles[index] << 4) | nibbles[index + 1]);
        index += 2;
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

/// RunLengthDecode (s7.4.5): 0–127 = N+1 literal bytes, 129–255 = repeat
/// the next byte 257−N times, 128 = EOD.
fn run_length_decode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < data.len() {
        let length = data[index];
        index += 1;
        match length {
            128 => break,
            0..=127 => {
                let end = (index + length as usize + 1).min(data.len());
                out.extend_from_slice(&data[index..end]);
                index = end;
            }
            129..=255 => {
                let Some(&byte) = data.get(index) else {
                    break;
                };
                let count = 257 - length as usize;
                out.extend(std::iter::repeat_n(byte, count));
                index += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfiltered_streams_pass_through() {
        assert_eq!(decode_stream(&[], b"abc").unwrap(), b"abc".to_vec());
    }

    #[test]
    fn flate_decoded_streams_round_trip() {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"1 0 0 1 0 0 cm").unwrap();
        let compressed = encoder.finish().unwrap();
        let dict = vec![(Value::name(b"Filter"), Value::name(b"FlateDecode".to_vec()))];
        assert_eq!(
            decode_stream(&dict, &compressed).unwrap(),
            b"1 0 0 1 0 0 cm".to_vec()
        );
    }

    #[test]
    fn other_filters_are_refused_loudly() {
        let dict = vec![(
            Value::name(b"Filter"),
            Value::name(b"NoSuchFilter".to_vec()),
        )];
        let error = decode_stream(&dict, b"x").unwrap_err();
        assert!(
            matches!(error, Error::Filter { filter_name: Some(name), .. } if name == "NoSuchFilter")
        );
    }

    fn predictor_dict(predictor: i64) -> Vec<(Value, Value)> {
        vec![
            (Value::name(b"Filter"), Value::name(b"FlateDecode".to_vec())),
            (
                Value::name(b"DecodeParms"),
                Value::Dictionary(vec![(Value::name(b"Predictor"), Value::Integer(predictor))]),
            ),
        ]
    }

    #[test]
    fn unsupported_predictors_are_refused_loudly() {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write;
        encoder.write_all(b"x").unwrap();
        let compressed = encoder.finish().unwrap();
        let dict = predictor_dict(42);
        let error = decode_stream(&dict, &compressed).unwrap_err();
        assert!(matches!(error, Error::Filter { message, .. } if message.contains("predictor")));
    }

    #[test]
    fn png_predictor_rows_reconstruct() {
        // Row 0: filter 0 (None) + [0,1,2]; row 1: filter 1 (Sub) + [4,4,4]
        // — Sub adds the byte one pixel back: [4, 8, 12].
        let dict = vec![
            (Value::name(b"Filter"), Value::name(b"FlateDecode".to_vec())),
            (
                Value::name(b"DecodeParms"),
                Value::Dictionary(vec![
                    (Value::name(b"Predictor"), Value::Integer(15)),
                    (Value::name(b"Columns"), Value::Integer(3)),
                    (Value::name(b"Colors"), Value::Integer(1)),
                ]),
            ),
        ];
        let raw = [0u8, 0, 1, 2, 1, 4, 4, 4];
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write;
        encoder.write_all(&raw).unwrap();
        let compressed = encoder.finish().unwrap();
        assert_eq!(
            decode_stream(&dict, &compressed).unwrap(),
            vec![0, 1, 2, 4, 8, 12]
        );
    }

    #[test]
    fn tiff_predictor_accumulates_samples() {
        let data = vec![1u8, 2, 3, 1, 1, 1];
        let parms = DecodeParms {
            predictor: 2,
            columns: 3,
            colors: 1,
            bits_per_component: 8,
            early_change: 1,
        };
        assert_eq!(
            tiff_predictor(&data, &parms).unwrap(),
            vec![1, 3, 6, 1, 2, 3]
        );
    }

    #[test]
    fn oversized_predictor_parameters_are_an_error_not_a_panic() {
        for predictor in [2, 15] {
            let parms = DecodeParms {
                predictor,
                columns: usize::MAX / 4,
                colors: 1 << 40,
                bits_per_component: 1 << 30,
                early_change: 1,
            };
            let error = apply_predictor(vec![1, 2, 3], Some(&parms)).unwrap_err();
            assert!(
                matches!(error, Error::Filter { message, .. } if message.contains("too large"))
            );
        }
        // No multiply overflow, but the row end must not overflow either.
        let parms = DecodeParms {
            predictor: 15,
            columns: usize::MAX / 8,
            colors: 1,
            bits_per_component: 8,
            early_change: 1,
        };
        assert!(apply_predictor(vec![0, 1, 2], Some(&parms)).is_ok());
    }

    #[test]
    fn lzw_decodes_the_spec_example() {
        // s7.4.4.2: 45 45 45 45 45 65 45 45 45 66 -> 80 0B 60 50 22 0C 0C 85 01.
        let bytes = [0x80u8, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(
            lzw_decode(&bytes, 1).unwrap(),
            vec![45u8, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
    }

    #[test]
    fn ascii85_decodes_groups_z_and_partial_group() {
        assert_eq!(
            ascii85_decode(b"87cURD_*#4DfTZ)+T~>").unwrap(),
            b"Hello, World!"
        );
        assert_eq!(ascii85_decode(b"zz~>").unwrap(), vec![0u8; 8]);
        assert_eq!(ascii85_decode(b"G^4T~>").unwrap(), b"xyz");
    }

    #[test]
    fn ascii_hex_stops_at_eod_and_pads_an_odd_nibble() {
        assert_eq!(ascii_hex_decode(b"48656C6C6F>"), b"Hello");
        assert_eq!(ascii_hex_decode(b"4>"), vec![0x40]);
    }

    #[test]
    fn run_length_expands_literals_and_runs() {
        let data = [2u8, b'a', b'b', b'c', 255, b'z', 128, b'x'];
        assert_eq!(run_length_decode(&data), b"abczz");
    }

    #[test]
    fn abbreviated_filter_names_decode_like_the_long_ones() {
        let dict = vec![(Value::name(b"Filter"), Value::name(b"AHx".to_vec()))];
        assert_eq!(decode_stream(&dict, b"48656C6C6F>").unwrap(), b"Hello");
    }
}
