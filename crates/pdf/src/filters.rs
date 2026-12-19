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
}

impl Default for DecodeParms {
    fn default() -> Self {
        Self {
            predictor: 1,
            columns: 1,
            colors: 1,
            bits_per_component: 8,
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
        10..=15 => Ok(png_predictor(&data, parms)),
        other => Err(Error::Filter {
            filter_name: None,
            message: format!("unsupported stream predictor {other}"),
        }),
    }
}

fn row_length(parms: &DecodeParms) -> usize {
    (parms.columns * parms.colors * parms.bits_per_component).div_ceil(8)
}

/// PNG predictor unfiltering (RFC 2083 6.6): every row starts with a
/// filter-type byte, then the row's data. The filter types 0 None,
/// 1 Sub, 2 Up, 3 Average, 4 Paeth.
fn png_predictor(data: &[u8], parms: &DecodeParms) -> Vec<u8> {
    let row_len = row_length(parms);
    if row_len == 0 {
        return Vec::new();
    }
    let bpp = (parms.colors * parms.bits_per_component).div_ceil(8).max(1);
    let mut out = Vec::with_capacity(data.len());
    let mut prev: Vec<u8> = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let filter_type = data[offset];
        let end = (offset + 1 + row_len).min(data.len());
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
    out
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
    let row_len = row_length(parms);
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
        let dict = vec![(Value::name(b"Filter"), Value::name(b"LZWDecode".to_vec()))];
        let error = decode_stream(&dict, b"x").unwrap_err();
        assert!(
            matches!(error, Error::Filter { filter_name: Some(name), .. } if name == "LZWDecode")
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
        };
        assert_eq!(
            tiff_predictor(&data, &parms).unwrap(),
            vec![1, 3, 6, 1, 2, 3]
        );
    }
}
