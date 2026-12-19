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

/// The sRGB ICC profile for the PDF/A OutputIntent (ICC sRGB2014, freely
/// distributable).
const SRGB_ICC: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/data/icc/sRGB2014.icc"
));

/// PDF/A-4 conformance levels (ISO 19005-4:2020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfA4Level {
    /// PDF/A-4 (base).
    Basic,
    /// PDF/A-4e (engineering).
    Engineering,
    /// PDF/A-4f (file attachments).
    FileAttachments,
}

/// Write `document` as a PDF/A-4 file: adds the XMP metadata stream
/// (`pdfaid:part` 4, `pdfaid:rev` 2020 and the level's
/// `pdfaid:conformance`) and the sRGB OutputIntent to the catalog, then
/// writes the PDF 2.0 file.
pub fn write_pdfa4(document: &Document, level: PdfA4Level) -> Result<Vec<u8>> {
    let mut document = document.clone();
    let root_oid = match document
        .trailer
        .as_ref()
        .and_then(|trailer| trailer.get(b"Root"))
    {
        Some(Value::Reference { oid, .. }) => *oid,
        _ => {
            return Err(Error::Serialize {
                message: "PDF/A-4 needs a trailer /Root reference".into(),
            })
        }
    };
    let next_oid = document.objects.keys().copied().max().unwrap_or(0) + 1;
    let metadata_oid = next_oid;
    let icc_oid = next_oid + 1;

    let xmp = xmp_metadata(level);
    document.insert(Object::indirect(
        Value::Stream {
            dict: vec![
                (Value::name(b"Type"), Value::name(b"Metadata")),
                (Value::name(b"Subtype"), Value::name(b"XML")),
            ],
            bytes: xmp.into_bytes(),
        },
        metadata_oid,
        0,
    ));
    document.insert(Object::indirect(
        Value::Stream {
            dict: vec![(Value::name(b"N"), Value::Integer(3))],
            bytes: SRGB_ICC.to_vec(),
        },
        icc_oid,
        0,
    ));

    // PDF/A-4f requires an /EmbeddedFiles entry in the catalog's name
    // dictionary (rule 6.9-5): one small embedded file plus its file
    // specification.
    let mut filespec_oid = None;
    if level == PdfA4Level::FileAttachments {
        let attachment_oid = next_oid + 2;
        let spec_oid = next_oid + 3;
        document.insert(Object::indirect(
            Value::Stream {
                dict: vec![
                    (Value::name(b"Type"), Value::name(b"EmbeddedFile")),
                    (Value::name(b"Subtype"), Value::name(b"text/plain")),
                ],
                bytes: b"PDF/A-4f attachment\n".to_vec(),
            },
            attachment_oid,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Filespec")),
                (Value::name(b"F"), Value::string(b"attachment.txt")),
                (Value::name(b"UF"), Value::string(b"attachment.txt")),
                (Value::name(b"Desc"), Value::string(b"Attachment")),
                (Value::name(b"AFRelationship"), Value::name(b"Unspecified")),
                (
                    Value::name(b"EF"),
                    Value::Dictionary(vec![(
                        Value::name(b"F"),
                        Value::Reference {
                            oid: attachment_oid,
                            gen: 0,
                        },
                    )]),
                ),
            ]),
            spec_oid,
            0,
        ));
        filespec_oid = Some(spec_oid);
    }

    let catalog = document
        .objects
        .get_mut(&root_oid)
        .ok_or_else(|| Error::Serialize {
            message: "the catalog object is missing".into(),
        })?;
    let Value::Dictionary(entries) = &mut catalog.value else {
        return Err(Error::Serialize {
            message: "the catalog is not a dictionary".into(),
        });
    };
    entries.retain(|(key, _)| {
        !matches!(key, Value::Name(name) if name == b"Metadata" || name == b"OutputIntents")
    });
    entries.push((
        Value::name(b"Metadata"),
        Value::Reference {
            oid: metadata_oid,
            gen: 0,
        },
    ));
    entries.push((
        Value::name(b"OutputIntents"),
        Value::Array(vec![Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"OutputIntent")),
            (Value::name(b"S"), Value::name(b"GTS_PDFA1")),
            (
                Value::name(b"OutputConditionIdentifier"),
                Value::string(b"sRGB"),
            ),
            (Value::name(b"Info"), Value::string(b"sRGB")),
            (
                Value::name(b"DestOutputProfile"),
                Value::Reference {
                    oid: icc_oid,
                    gen: 0,
                },
            ),
        ])]),
    ));

    if let Some(spec_oid) = filespec_oid {
        entries.push((
            Value::name(b"Names"),
            Value::Dictionary(vec![(
                Value::name(b"EmbeddedFiles"),
                Value::Dictionary(vec![(
                    Value::name(b"Names"),
                    Value::Array(vec![
                        Value::string(b"attachment.txt"),
                        Value::Reference {
                            oid: spec_oid,
                            gen: 0,
                        },
                    ]),
                )]),
            )]),
        ));
    }

    write(&document)
}

fn xmp_metadata(level: PdfA4Level) -> String {
    let conformance = match level {
        PdfA4Level::Basic => "",
        PdfA4Level::Engineering => "\n   <pdfaid:conformance>E</pdfaid:conformance>",
        PdfA4Level::FileAttachments => "\n   <pdfaid:conformance>F</pdfaid:conformance>",
    };
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
   <pdfaid:part>4</pdfaid:part>\n\
   <pdfaid:rev>2020</pdfaid:rev>{conformance}\n\
   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Document</rdf:li></rdf:Alt></dc:title>\n\
  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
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

    fn metadata_text(document: &Document) -> String {
        let catalog = document.catalog().unwrap();
        let Value::Reference { oid, .. } = catalog.get(b"Metadata").unwrap() else {
            panic!("metadata is not a reference");
        };
        match &document.object(*oid, 0).unwrap().value {
            Value::Stream { bytes, .. } => String::from_utf8_lossy(bytes).into_owned(),
            other => panic!("metadata is not a stream: {other:?}"),
        }
    }

    #[test]
    fn pdfa4_output_carries_metadata_and_output_intent() {
        for level in [
            PdfA4Level::Basic,
            PdfA4Level::Engineering,
            PdfA4Level::FileAttachments,
        ] {
            let bytes = write_pdfa4(&minimal_document(), level).unwrap();
            let document = parse(&bytes).unwrap();
            let catalog = document.catalog().unwrap();
            assert!(catalog.get(b"Metadata").is_some());
            assert!(catalog.get(b"OutputIntents").is_some());
            let metadata = metadata_text(&document);
            assert!(metadata.contains("<pdfaid:part>4</pdfaid:part>"));
            assert!(metadata.contains("<pdfaid:rev>2020</pdfaid:rev>"));
            assert_eq!(
                metadata.contains("<pdfaid:conformance>E</pdfaid:conformance>"),
                level == PdfA4Level::Engineering
            );
            assert_eq!(
                metadata.contains("<pdfaid:conformance>F</pdfaid:conformance>"),
                level == PdfA4Level::FileAttachments
            );
            let has_embedded_files = catalog
                .get(b"Names")
                .and_then(|names| names.get(b"EmbeddedFiles"))
                .is_some();
            assert_eq!(has_embedded_files, level == PdfA4Level::FileAttachments);
        }
    }
}
