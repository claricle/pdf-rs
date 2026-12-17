//! Stream filters needed to read page content streams.
//!
//! The content-stream projection decodes the stream filter pipeline before
//! parsing operators. `FlateDecode` (zlib or raw deflate) is implemented;
//! any other filter is refused with a typed [`Error::Filter`] so the caller
//! reports it loudly rather than projecting garbage.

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

fn predictor_refused(dict: &[(Value, Value)]) -> bool {
    let Some(parms) = dict_get(dict, b"DecodeParms") else {
        return false;
    };
    fn predictor_of(value: &Value) -> Option<i64> {
        match value {
            Value::Dictionary(entries) => match dict_get(entries, b"Predictor") {
                Some(Value::Integer(predictor)) => Some(*predictor),
                _ => None,
            },
            _ => None,
        }
    }
    match parms {
        Value::Dictionary(_) => predictor_of(parms).is_some_and(|predictor| predictor > 1),
        Value::Array(items) => items
            .iter()
            .any(|item| predictor_of(item).is_some_and(|predictor| predictor > 1)),
        _ => false,
    }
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
    if predictor_refused(dict) {
        return Err(Error::Filter {
            filter_name: filters
                .first()
                .map(|name| String::from_utf8_lossy(name).into_owned()),
            message: "stream /DecodeParms predictor is not supported".into(),
        });
    }
    let mut data = bytes.to_vec();
    for filter in filters {
        match filter.as_slice() {
            b"FlateDecode" | b"Fl" => {
                data = inflate(&data).map_err(|message| Error::Filter {
                    filter_name: Some("FlateDecode".into()),
                    message: format!("cannot inflate stream: {message}"),
                })?;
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

    #[test]
    fn predictors_are_refused_loudly() {
        let dict = vec![
            (Value::name(b"Filter"), Value::name(b"FlateDecode".to_vec())),
            (
                Value::name(b"DecodeParms"),
                Value::Dictionary(vec![(Value::name(b"Predictor"), Value::Integer(12))]),
            ),
        ];
        assert!(decode_stream(&dict, b"x").is_err());
    }
}
