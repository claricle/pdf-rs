//! Deterministic PDF 2.0 serialization: the `%PDF-2.0` header, the
//! indirect objects in object-number order, a cross-reference stream
//! (s7.5.8) carrying the trailer dictionary, and `startxref`.
//!
//! Determinism: object order, dictionary order and the `/ID` (an MD5 of
//! the body when the trailer has none) are all derived from the document,
//! so the same document always writes the same bytes and
//! write → parse → write is byte-identical.

use std::collections::BTreeMap;

use md5::{Digest, Md5};

use crate::error::{Error, Result};
use crate::model::{Document, Object, Value};

/// Trailer keys the writer owns. They are dropped from any trailer
/// dictionary copied out of `document.trailer` and re-emitted fresh, so
/// rewriting a parsed file stays byte-stable.
const OWNED_TRAILER_KEYS: &[&[u8]] = &[
    b"Type",
    b"Size",
    b"W",
    b"Index",
    b"Filter",
    b"DecodeParms",
    b"Length",
    b"Prev",
    b"XRefStm",
];

/// Write `document` as deterministic PDF 2.0 bytes.
pub fn write(document: &Document) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-2.0\n");
    // The binary comment marks the file as containing binary data (s7.5.2).
    out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");

    let mut oids: Vec<i64> = document
        .objects
        .iter()
        .filter(|(_, object)| !is_xref_stream(object))
        .map(|(oid, _)| *oid)
        .filter(|oid| *oid >= 0)
        .collect();
    oids.sort_unstable();

    let xref_oid = oids.last().copied().unwrap_or(0) + 1;
    let size = xref_oid + 1;

    let mut offsets: BTreeMap<i64, (usize, i64)> = BTreeMap::new();
    for oid in &oids {
        let object = &document.objects[oid];
        offsets.insert(*oid, (out.len(), object.gen));
        out.extend_from_slice(&crate::serialize_indirect(object));
    }

    let xref_offset = out.len();
    offsets.insert(xref_oid, (xref_offset, 0));

    // Cross-reference stream data: /W [1 4 2] — type, 32-bit field 2,
    // 16-bit field 3.
    let mut data = Vec::with_capacity(size as usize * 7);
    for oid in 0..size {
        let (entry_type, field2, field3): (u8, u32, u16) = if oid == 0 {
            (0, 0, 0)
        } else {
            match offsets.get(&oid) {
                Some((offset, gen)) => (1, *offset as u32, *gen as u16),
                None => (0, 0, 0),
            }
        };
        data.push(entry_type);
        data.extend_from_slice(&field2.to_be_bytes());
        data.extend_from_slice(&field3.to_be_bytes());
    }

    let mut entries = trailer_entries(document, &out)?;
    entries.push((Value::name(b"Type"), Value::name(b"XRef")));
    entries.push((Value::name(b"Size"), Value::Integer(size)));
    entries.push((
        Value::name(b"W"),
        Value::Array(vec![
            Value::Integer(1),
            Value::Integer(4),
            Value::Integer(2),
        ]),
    ));

    let xref_object = Object::indirect(
        Value::Stream {
            dict: entries,
            bytes: data,
        },
        xref_oid,
        0,
    );
    out.extend_from_slice(&crate::serialize_indirect(&xref_object));

    out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
    Ok(out)
}

/// The trailer entries copied from `document.trailer` (minus the keys the
/// writer owns), the `/Root` requirement checked and a deterministic
/// `/ID` added when the trailer has none (an MD5 of the body written so
/// far, as the two-string identifier array s7.5.5 requires).
fn trailer_entries(document: &Document, body: &[u8]) -> Result<Vec<(Value, Value)>> {
    let mut entries: Vec<(Value, Value)> = Vec::new();
    if let Some(Value::Dictionary(trailer)) = &document.trailer {
        for (key, value) in trailer {
            if let Value::Name(name) = key {
                if OWNED_TRAILER_KEYS.contains(&name.as_slice()) {
                    continue;
                }
            }
            entries.push((key.clone(), value.clone()));
        }
    }
    let has_root = entries
        .iter()
        .any(|(key, _)| matches!(key, Value::Name(name) if name == b"Root"));
    if !has_root {
        return Err(Error::Serialize {
            message: "the document has no trailer /Root".into(),
        });
    }
    let has_id = entries
        .iter()
        .any(|(key, _)| matches!(key, Value::Name(name) if name == b"ID"));
    if !has_id {
        let digest = Md5::digest(body).to_vec();
        entries.push((
            Value::name(b"ID"),
            Value::Array(vec![
                Value::hex_string(digest.clone()),
                Value::hex_string(digest),
            ]),
        ));
    }
    Ok(entries)
}

fn is_xref_stream(object: &Object) -> bool {
    matches!(&object.value, Value::Stream { dict, .. }
    if dict.iter().any(|(key, value)| {
        matches!(key, Value::Name(name) if name == b"Type")
            && matches!(value, Value::Name(name) if name == b"XRef")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Object;
    use crate::parse;

    fn minimal_document() -> Document {
        let mut document = Document::default();
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Catalog")),
                (Value::name(b"Pages"), Value::Reference { oid: 2, gen: 0 }),
            ]),
            1,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Pages")),
                (
                    Value::name(b"Kids"),
                    Value::Array(vec![Value::Reference { oid: 3, gen: 0 }]),
                ),
                (Value::name(b"Count"), Value::Integer(1)),
            ]),
            2,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Page")),
                (Value::name(b"Parent"), Value::Reference { oid: 2, gen: 0 }),
                (
                    Value::name(b"MediaBox"),
                    Value::Array(vec![
                        Value::Integer(0),
                        Value::Integer(0),
                        Value::Integer(612),
                        Value::Integer(792),
                    ]),
                ),
            ]),
            3,
            0,
        ));
        document.trailer = Some(Value::Dictionary(vec![(
            Value::name(b"Root"),
            Value::Reference { oid: 1, gen: 0 },
        )]));
        document
    }

    #[test]
    fn a_written_document_is_pdf_2_and_parses_back() {
        let document = minimal_document();
        let bytes = write(&document).unwrap();
        assert!(bytes.starts_with(b"%PDF-2.0\n"));
        let reparsed = parse(&bytes).unwrap();
        assert_eq!(reparsed.version.as_deref(), Some("2.0"));
        assert_eq!(reparsed.pages().len(), 1);
        assert_eq!(
            reparsed.pages()[0].media_box(),
            Some([0.0, 0.0, 612.0, 792.0])
        );
    }

    #[test]
    fn writing_is_deterministic_and_stable_across_a_round_trip() {
        let document = minimal_document();
        let first = write(&document).unwrap();
        assert_eq!(first, write(&document).unwrap());
        let reparsed = parse(&first).unwrap();
        assert_eq!(first, write(&reparsed).unwrap());
    }

    #[test]
    fn a_trailer_without_root_is_a_serialize_error() {
        let mut document = minimal_document();
        document.trailer = None;
        assert!(matches!(write(&document), Err(Error::Serialize { .. })));
    }
}
