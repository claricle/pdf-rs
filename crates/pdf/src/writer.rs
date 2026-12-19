//! Deterministic PDF serialization: the `%PDF-` header (the document's own
//! version, defaulting to 2.0), the indirect objects in object-number
//! order, a cross-reference stream (s7.5.8) or, for documents before 1.5,
//! a classic cross-reference table (s7.5.4), the trailer dictionary and
//! `startxref`.
//!
//! Determinism: object order, dictionary order and the `/ID` (an MD5 of
//! the body when the trailer has none) are all derived from the document,
//! so the same document always writes the same bytes and
//! write → parse → write is byte-identical.

use std::collections::BTreeMap;

use md5::{Digest, Md5};

use crate::encryption::{EncryptionOptions, EncryptionWriter};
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

/// Write `document` as deterministic bytes.
///
/// The header keeps the document's own `%PDF-` version when it has one
/// (defaulting to 2.0): version 1.5 and later use a cross-reference stream
/// (s7.5.8), earlier versions a classic cross-reference table (s7.5.4).
/// An inherited `/Encrypt` dictionary is dropped: the document has already
/// been decrypted by the reader, so the plain writer emits plaintext.
pub fn write(document: &Document) -> Result<Vec<u8>> {
    write_inner(document, false)
}

/// `keep_encrypt` is set only by [`write_encrypted`], which has just
/// installed a fresh `/Encrypt` dictionary over already-encrypted objects.
fn write_inner(document: &Document, keep_encrypt: bool) -> Result<Vec<u8>> {
    let version = document
        .version
        .clone()
        .unwrap_or_else(|| "2.0".to_string());
    let encrypt_object = if keep_encrypt {
        None
    } else {
        encrypt_object_oid(document)
    };
    let mut out = Vec::new();
    out.extend_from_slice(format!("%PDF-{version}\n").as_bytes());
    // The binary comment marks the file as containing binary data (s7.5.2).
    out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");

    let mut oids: Vec<i64> = document
        .objects
        .iter()
        .filter(|(oid, _)| Some(**oid) != encrypt_object)
        .filter(|(_, object)| !is_xref_stream(object))
        .map(|(oid, _)| *oid)
        .filter(|oid| *oid >= 0)
        .collect();
    oids.sort_unstable();

    let mut offsets: BTreeMap<i64, (usize, i64)> = BTreeMap::new();
    for oid in &oids {
        let object = &document.objects[oid];
        offsets.insert(*oid, (out.len(), object.gen));
        out.extend_from_slice(&crate::serialize_indirect(object));
    }

    if version_is_at_least(&version, 1, 5) {
        write_xref_stream(document, &mut out, &oids, offsets, keep_encrypt)?;
    } else {
        write_classic_xref(document, &mut out, &oids, &offsets, keep_encrypt)?;
    }
    Ok(out)
}

/// "1.4", "1.7", "2.0" ... — whether `version` is at least `major.minor`.
fn version_is_at_least(version: &str, major: u32, minor: u32) -> bool {
    let mut parts = version.split('.');
    let parsed_major: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let parsed_minor: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (parsed_major, parsed_minor) >= (major, minor)
}

/// The object number of the trailer `/Encrypt` dictionary, if any.
fn encrypt_object_oid(document: &Document) -> Option<i64> {
    match document.trailer.as_ref()?.get(b"Encrypt")? {
        Value::Reference { oid, .. } => Some(*oid),
        _ => None,
    }
}

fn write_xref_stream(
    document: &Document,
    out: &mut Vec<u8>,
    oids: &[i64],
    mut offsets: BTreeMap<i64, (usize, i64)>,
    keep_encrypt: bool,
) -> Result<()> {
    let xref_oid = oids.last().copied().unwrap_or(0) + 1;
    let size = xref_oid + 1;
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

    let mut entries = trailer_entries(document, out, keep_encrypt)?;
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
    Ok(())
}

fn write_classic_xref(
    document: &Document,
    out: &mut Vec<u8>,
    oids: &[i64],
    offsets: &BTreeMap<i64, (usize, i64)>,
    keep_encrypt: bool,
) -> Result<()> {
    let xref_offset = out.len();
    let size = oids.last().copied().unwrap_or(0) + 1;
    out.extend_from_slice(b"xref\n");
    out.extend_from_slice(format!("0 {size}\n").as_bytes());
    // Each entry is exactly 20 bytes (s7.5.4): 10-digit offset, space,
    // 5-digit generation, space, n/f, space, newline.
    out.extend_from_slice(b"0000000000 65535 f \n");
    for oid in 1..size {
        match offsets.get(&oid) {
            Some((offset, gen)) => {
                out.extend_from_slice(format!("{offset:010} {gen:05} n \n").as_bytes());
            }
            None => out.extend_from_slice(b"0000000000 00000 f \n"),
        }
    }
    let mut entries = trailer_entries(document, out, keep_encrypt)?;
    entries.push((Value::name(b"Size"), Value::Integer(size)));
    out.extend_from_slice(b"trailer\n");
    out.extend_from_slice(&crate::serialize(&Value::Dictionary(entries))?);
    out.extend_from_slice(format!("\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());
    Ok(())
}

/// Write `document` as a PDF 2.0 file encrypted with the standard security
/// handler, version 5 revision 6 (AES-256; s7.6.4).
///
/// An `/Encrypt` dictionary object carrying the Algorithm 8–10 values (O,
/// U, OE, UE, Perms) is added and referenced from the trailer; every
/// string and stream other than the encryption dictionary itself is
/// encrypted per Algorithm 1.A (AES-256-CBC with a random IV prepended and
/// PKCS#7 padding). The document metadata stream is left in the clear when
/// `options.encrypt_metadata` is false.
pub fn write_encrypted(document: &Document, options: &EncryptionOptions) -> Result<Vec<u8>> {
    let writer = EncryptionWriter::new(options)?;
    let mut document = document.clone();
    let encrypt_oid = document.objects.keys().copied().max().unwrap_or(0) + 1;
    document.insert(Object::indirect(writer.dictionary(), encrypt_oid, 0));
    for (oid, object) in document.objects.iter_mut() {
        if *oid == encrypt_oid {
            continue;
        }
        encrypt_value(&writer, &mut object.value)?;
    }
    let Some(Value::Dictionary(entries)) = document.trailer.as_mut() else {
        return Err(Error::Serialize {
            message: "an encrypted file needs a trailer dictionary".into(),
        });
    };
    entries.retain(|(key, _)| !matches!(key, Value::Name(name) if name == b"Encrypt"));
    entries.push((
        Value::name(b"Encrypt"),
        Value::Reference {
            oid: encrypt_oid,
            gen: 0,
        },
    ));
    document.version = Some("2.0".to_string());
    write_inner(&document, true)
}

fn encrypt_value(writer: &EncryptionWriter, value: &mut Value) -> Result<()> {
    match value {
        Value::LiteralString(bytes) | Value::HexString(bytes) => {
            let encrypted = writer.encrypt(bytes)?;
            *value = Value::HexString(encrypted);
        }
        Value::Array(items) => {
            for item in items {
                encrypt_value(writer, item)?;
            }
        }
        Value::Dictionary(entries) => {
            for (_, item) in entries {
                encrypt_value(writer, item)?;
            }
        }
        Value::Stream { dict, bytes } => {
            let is_metadata = dict.iter().any(|(key, value)| {
                matches!(key, Value::Name(name) if name == b"Type")
                    && matches!(value, Value::Name(name) if name == b"Metadata")
            });
            if !is_metadata || writer.encrypts_metadata() {
                let encrypted = writer.encrypt(bytes)?;
                *bytes = encrypted;
            }
            for (_, item) in dict {
                encrypt_value(writer, item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The sRGB ICC profile for the PDF/A OutputIntent (ICC sRGB2014, freely
/// distributable).
const SRGB_ICC: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/data/icc/sRGB2014.icc"
));

/// The PDF 2.0 standard structure namespace (s14.8.6).
const PDF2_NS: &[u8] = b"http://iso.org/pdf2/ssn";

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

/// WTPDF 1.0 conformance levels (the PDF Association's Well-Tagged PDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WtpdfLevel {
    /// WTPDF 1.0 Reuse.
    Reuse,
    /// WTPDF 1.0 Accessibility.
    Accessibility,
}

/// What a written file declares conformance to. The declarations can be
/// combined: one PDF may be PDF/A-4 and PDF/UA-2 and WTPDF at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conformance {
    /// PDF/A-4 level to declare, if any.
    pub pdfa4: Option<PdfA4Level>,
    /// Declare PDF/UA-2 (ISO 14289-2:2024).
    pub pdfua2: bool,
    /// WTPDF 1.0 level to declare, if any.
    pub wtpdf: Option<WtpdfLevel>,
    /// The document's default natural language (catalog /Lang).
    pub lang: &'static str,
}

impl Default for Conformance {
    fn default() -> Self {
        Self {
            pdfa4: None,
            pdfua2: false,
            wtpdf: None,
            lang: "en",
        }
    }
}

/// Write `document` as a deterministic PDF 2.0 file declaring the given
/// conformance. Adds the XMP metadata stream, the sRGB OutputIntent and
/// the PDF/A-4f embedded file (PDF/A-4), and a tagged structure tree in
/// the PDF 2.0 namespace with MarkInfo, Lang and ViewerPreferences
/// (PDF/UA-2 and WTPDF).
pub fn write_conforming(document: &Document, conformance: Conformance) -> Result<Vec<u8>> {
    let mut document = document.clone();
    document.version = Some("2.0".to_string());
    let root_oid = match document
        .trailer
        .as_ref()
        .and_then(|trailer| trailer.get(b"Root"))
    {
        Some(Value::Reference { oid, .. }) => *oid,
        _ => {
            return Err(Error::Serialize {
                message: "a conforming file needs a trailer /Root reference".into(),
            })
        }
    };
    let needs_tagging = conformance.pdfua2 || conformance.wtpdf.is_some();
    let catalog_has_struct = document
        .objects
        .get(&root_oid)
        .is_some_and(|object| object.value.get(b"StructTreeRoot").is_some());

    let mut next_oid = document.objects.keys().copied().max().unwrap_or(0) + 1;

    // XMP metadata stream.
    let metadata_oid = next_oid;
    next_oid += 1;
    let xmp = xmp_metadata(conformance);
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

    // sRGB OutputIntent (PDF/A-4).
    let mut icc_oid = None;
    if conformance.pdfa4.is_some() {
        let oid = next_oid;
        next_oid += 1;
        document.insert(Object::indirect(
            Value::Stream {
                dict: vec![(Value::name(b"N"), Value::Integer(3))],
                bytes: SRGB_ICC.to_vec(),
            },
            oid,
            0,
        ));
        icc_oid = Some(oid);
    }

    // PDF/A-4f requires an /EmbeddedFiles entry in the catalog's name
    // dictionary (rule 6.9-5): one small embedded file plus its file
    // specification.
    let mut filespec_oid = None;
    if conformance.pdfa4 == Some(PdfA4Level::FileAttachments) {
        let attachment_oid = next_oid;
        next_oid += 1;
        let spec_oid = next_oid;
        next_oid += 1;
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

    // Tagged structure for PDF/UA-2 and WTPDF: a StructTreeRoot with a
    // Document element in the PDF 2.0 standard structure namespace, when
    // the catalog does not already carry a structure tree.
    let mut struct_root_oid = None;
    if needs_tagging && !catalog_has_struct {
        let ns_oid = next_oid;
        next_oid += 1;
        let elem_oid = next_oid;
        next_oid += 1;
        let root = next_oid;
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Namespace")),
                (Value::name(b"NS"), Value::string(PDF2_NS)),
            ]),
            ns_oid,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"StructElem")),
                (Value::name(b"S"), Value::name(b"Document")),
                (
                    Value::name(b"NS"),
                    Value::Reference {
                        oid: ns_oid,
                        gen: 0,
                    },
                ),
                (Value::name(b"P"), Value::Reference { oid: root, gen: 0 }),
                (Value::name(b"K"), Value::Array(vec![])),
            ]),
            elem_oid,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"StructTreeRoot")),
                (
                    Value::name(b"K"),
                    Value::Array(vec![Value::Reference {
                        oid: elem_oid,
                        gen: 0,
                    }]),
                ),
                (
                    Value::name(b"Namespaces"),
                    Value::Array(vec![Value::Reference {
                        oid: ns_oid,
                        gen: 0,
                    }]),
                ),
            ]),
            root,
            0,
        ));
        struct_root_oid = Some(root);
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
        !matches!(key, Value::Name(name)
            if name == b"Metadata"
                || name == b"OutputIntents"
                || (needs_tagging
                    && (name == b"MarkInfo"
                        || name == b"Lang"
                        || name == b"ViewerPreferences"))
                || (struct_root_oid.is_some() && name == b"StructTreeRoot"))
    });
    entries.push((
        Value::name(b"Metadata"),
        Value::Reference {
            oid: metadata_oid,
            gen: 0,
        },
    ));
    if let Some(icc_oid) = icc_oid {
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
    }
    if let Some(root) = struct_root_oid {
        entries.push((
            Value::name(b"StructTreeRoot"),
            Value::Reference { oid: root, gen: 0 },
        ));
    }
    if needs_tagging {
        entries.push((
            Value::name(b"MarkInfo"),
            Value::Dictionary(vec![(Value::name(b"Marked"), Value::Boolean(true))]),
        ));
        entries.push((Value::name(b"Lang"), Value::string(conformance.lang)));
        entries.push((
            Value::name(b"ViewerPreferences"),
            Value::Dictionary(vec![(
                Value::name(b"DisplayDocTitle"),
                Value::Boolean(true),
            )]),
        ));
    }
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

/// Write `document` as a PDF/A-4 file (ISO 19005-4:2020).
pub fn write_pdfa4(document: &Document, level: PdfA4Level) -> Result<Vec<u8>> {
    write_conforming(
        document,
        Conformance {
            pdfa4: Some(level),
            ..Conformance::default()
        },
    )
}

/// Write `document` as a PDF/UA-2 file (ISO 14289-2:2024).
pub fn write_pdfua2(document: &Document) -> Result<Vec<u8>> {
    write_conforming(
        document,
        Conformance {
            pdfua2: true,
            ..Conformance::default()
        },
    )
}

/// Write `document` as a WTPDF 1.0 file.
pub fn write_wtpdf(document: &Document, level: WtpdfLevel) -> Result<Vec<u8>> {
    write_conforming(
        document,
        Conformance {
            wtpdf: Some(level),
            ..Conformance::default()
        },
    )
}

fn xmp_metadata(conformance: Conformance) -> String {
    let pdfa = match conformance.pdfa4 {
        Some(PdfA4Level::Basic) => {
            "\n   <pdfaid:part>4</pdfaid:part>\n   <pdfaid:rev>2020</pdfaid:rev>".to_string()
        }
        Some(PdfA4Level::Engineering) => "\n   <pdfaid:part>4</pdfaid:part>\n   <pdfaid:rev>2020</pdfaid:rev>\n   <pdfaid:conformance>E</pdfaid:conformance>".to_string(),
        Some(PdfA4Level::FileAttachments) => "\n   <pdfaid:part>4</pdfaid:part>\n   <pdfaid:rev>2020</pdfaid:rev>\n   <pdfaid:conformance>F</pdfaid:conformance>".to_string(),
        None => String::new(),
    };
    let pdfua = if conformance.pdfua2 {
        "\n   <pdfuaid:part>2</pdfuaid:part>\n   <pdfuaid:rev>2024</pdfuaid:rev>"
    } else {
        ""
    };
    let wtpdf = match conformance.wtpdf {
        Some(WtpdfLevel::Reuse) => {
            r#"  <rdf:Description rdf:about="" xmlns:pdfd="http://pdfa.org/declarations/"><pdfd:declarations><rdf:Bag><rdf:li rdf:parseType="Resource"><pdfd:conformsTo>http://pdfa.org/declarations/wtpdf#reuse1.0</pdfd:conformsTo></rdf:li></rdf:Bag></pdfd:declarations></rdf:Description>"#
        }
        Some(WtpdfLevel::Accessibility) => {
            r#"  <rdf:Description rdf:about="" xmlns:pdfd="http://pdfa.org/declarations/"><pdfd:declarations><rdf:Bag><rdf:li rdf:parseType="Resource"><pdfd:conformsTo>http://pdfa.org/declarations/wtpdf#accessibility1.0</pdfd:conformsTo></rdf:li></rdf:Bag></pdfd:declarations></rdf:Description>"#
        }
        None => "",
    };
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"\n\
    xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Document</rdf:li></rdf:Alt></dc:title>{pdfa}{pdfua}\n\
  </rdf:Description>\n\
{wtpdf}\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
}

/// The trailer entries copied from `document.trailer` (minus the keys the
/// writer owns), the `/Root` requirement checked and a deterministic
/// `/ID` added when the trailer has none (an MD5 of the body written so
/// far, as the two-string identifier array s7.5.5 requires).
fn trailer_entries(
    document: &Document,
    body: &[u8],
    keep_encrypt: bool,
) -> Result<Vec<(Value, Value)>> {
    let mut entries: Vec<(Value, Value)> = Vec::new();
    if let Some(Value::Dictionary(trailer)) = &document.trailer {
        for (key, value) in trailer {
            if let Value::Name(name) = key {
                if OWNED_TRAILER_KEYS.contains(&name.as_slice()) {
                    continue;
                }
                if !keep_encrypt && name == b"Encrypt" {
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

// ---------------------------------------------------------------------------
// Incremental updates (s7.5.6) and the linearized layout (Annex F).
// ---------------------------------------------------------------------------

/// The offset of the last `startxref` integer in `bytes`.
fn last_startxref(bytes: &[u8]) -> Option<usize> {
    let keyword = b"startxref";
    let index = bytes
        .windows(keyword.len())
        .rposition(|window| window == keyword)?;
    let mut cursor = index + keyword.len();
    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    let start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    std::str::from_utf8(&bytes[start..cursor])
        .ok()?
        .parse()
        .ok()
}

/// The `/Index` array entries for a sorted list of object numbers:
/// (first object number, count) pairs with adjacent numbers merged.
fn index_runs(oids: &[i64]) -> Vec<i64> {
    let mut runs = Vec::new();
    let mut index = 0;
    while index < oids.len() {
        let start = oids[index];
        let mut count = 1usize;
        while index + count < oids.len() && oids[index + count] == start + count as i64 {
            count += 1;
        }
        runs.push(start);
        runs.push(count as i64);
        index += count;
    }
    runs
}

/// The cross-reference stream data for `entries`: 1-byte type, 4-byte
/// big-endian offset, 2-byte big-endian generation (`/W [1 4 2]`).
fn xref_entries_data(entries: &[(i64, usize, i64)]) -> Vec<u8> {
    let mut data = Vec::with_capacity(entries.len() * 7);
    for (_, offset, gen) in entries {
        data.push(1u8);
        data.extend_from_slice(&(*offset as u32).to_be_bytes());
        data.extend_from_slice(&(*gen as u16).to_be_bytes());
    }
    data
}

fn xref_stream_object(
    oid: i64,
    size: i64,
    index: Vec<Value>,
    entries: &[(i64, usize, i64)],
    extra: Vec<(Value, Value)>,
) -> Object {
    let mut dict = vec![
        (Value::name(b"Type"), Value::name(b"XRef")),
        (Value::name(b"Size"), Value::Integer(size)),
        (
            Value::name(b"W"),
            Value::Array(vec![
                Value::Integer(1),
                Value::Integer(4),
                Value::Integer(2),
            ]),
        ),
        (Value::name(b"Index"), Value::Array(index)),
    ];
    dict.extend(extra);
    Object::indirect(
        Value::Stream {
            dict,
            bytes: xref_entries_data(entries),
        },
        oid,
        0,
    )
}

fn trailer_has(entries: &[(Value, Value)], key: &[u8]) -> bool {
    entries
        .iter()
        .any(|(k, _)| matches!(k, Value::Name(name) if name == key))
}

/// The trailer entries of an incremental update: the document trailer's
/// entries minus the writer-owned keys, `/Root` and `/ID` falling back to
/// the previous revision's trailer.
fn update_trailer_entries(document: &Document, previous: &Document) -> Result<Vec<(Value, Value)>> {
    let mut entries: Vec<(Value, Value)> = Vec::new();
    let previous_trailer = previous.trailer.as_ref();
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
    if !trailer_has(&entries, b"Root") {
        let Some(root) = previous_trailer.and_then(|trailer| trailer.get(b"Root")) else {
            return Err(Error::Serialize {
                message: "the document has no trailer /Root".into(),
            });
        };
        entries.push((Value::name(b"Root"), root.clone()));
    }
    if !trailer_has(&entries, b"ID") {
        if let Some(id) = previous_trailer.and_then(|trailer| trailer.get(b"ID")) {
            entries.push((Value::name(b"ID"), id.clone()));
        }
    }
    Ok(entries)
}

/// Append an incremental update (s7.5.6) to `original`: every indirect
/// object of `document` that is new or differs from the revision
/// `original` parses to is written after the original bytes, followed by a
/// cross-reference stream whose `/Prev` points at the previous revision's
/// last cross-reference section, and a fresh `startxref`.
pub fn write_incremental(original: &[u8], document: &Document) -> Result<Vec<u8>> {
    let previous = crate::parse(original)?;
    let previous_xref = last_startxref(original).ok_or_else(|| Error::Serialize {
        message: "the original revision has no startxref".into(),
    })?;

    let mut changed: Vec<i64> = document
        .objects
        .iter()
        .filter(|(_, object)| !is_xref_stream(object))
        .filter(|(oid, object)| previous.objects.get(oid) != Some(*object))
        .map(|(oid, _)| *oid)
        .filter(|oid| *oid >= 0)
        .collect();
    changed.sort_unstable();

    let highest = changed
        .iter()
        .copied()
        .chain(previous.objects.keys().copied())
        .chain(document.objects.keys().copied())
        .max()
        .unwrap_or(0);
    let xref_oid = highest + 1;
    let size = xref_oid + 1;

    let mut out = original.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let mut entries: Vec<(i64, usize, i64)> = Vec::new();
    for oid in &changed {
        let object = &document.objects[oid];
        entries.push((*oid, out.len(), object.gen));
        out.extend_from_slice(&crate::serialize_indirect(object));
    }
    let xref_offset = out.len();
    entries.push((xref_oid, xref_offset, 0));
    entries.sort_by_key(|(oid, _, _)| *oid);

    let oids: Vec<i64> = entries.iter().map(|(oid, _, _)| *oid).collect();
    let index = index_runs(&oids).into_iter().map(Value::Integer).collect();

    let mut dictionary = update_trailer_entries(document, &previous)?;
    dictionary.push((Value::name(b"Type"), Value::name(b"XRef")));
    dictionary.push((Value::name(b"Size"), Value::Integer(size)));
    dictionary.push((
        Value::name(b"W"),
        Value::Array(vec![
            Value::Integer(1),
            Value::Integer(4),
            Value::Integer(2),
        ]),
    ));
    dictionary.push((Value::name(b"Index"), Value::Array(index)));
    dictionary.push((Value::name(b"Prev"), Value::Integer(previous_xref as i64)));

    let xref_object = Object::indirect(
        Value::Stream {
            dict: dictionary,
            bytes: xref_entries_data(&entries),
        },
        xref_oid,
        0,
    );
    out.extend_from_slice(&crate::serialize_indirect(&xref_object));
    out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
    Ok(out)
}

/// The fixed-size block the linearization parameter dictionary occupies
/// (Annex F Part 2 requires it wholly within the first 1024 bytes).
const LIN_DICT_BLOCK: usize = 512;

/// The offsets a linearized layout settles on (Annex F).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct LinearLayout {
    first_page_end: usize,
    hint_offset: usize,
    hint_length: usize,
    main_xref_offset: usize,
    total: usize,
}

struct LinearizedPlan<'a> {
    document: &'a Document,
    lin_oid: i64,
    hint_oid: i64,
    fp_xref_oid: i64,
    main_xref_oid: i64,
    size: i64,
    first_page_oid: i64,
    catalog_oid: i64,
    closure: &'a [i64],
    rest: &'a [i64],
    page_count: usize,
}

fn collect_references_into(value: &Value, out: &mut Vec<i64>) {
    match value {
        Value::Reference { oid, .. } => out.push(*oid),
        Value::Array(items) => {
            for item in items {
                collect_references_into(item, out);
            }
        }
        Value::Dictionary(entries) => {
            for (_, value) in entries {
                collect_references_into(value, out);
            }
        }
        Value::Stream { dict, .. } => {
            for (_, value) in dict {
                collect_references_into(value, out);
            }
        }
        _ => {}
    }
}

fn is_page_or_pages(object: &Object) -> bool {
    matches!(object.value.get(b"Type"), Some(Value::Name(name)) if name == b"Page" || name == b"Pages")
}

/// The first page and everything it references, to an arbitrary depth,
/// except page tree nodes and other page objects (Annex F Part 6).
fn first_page_closure(document: &Document, first_page_oid: i64) -> Vec<i64> {
    let mut order = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    seen.insert(first_page_oid);
    queue.push_back(first_page_oid);
    while let Some(oid) = queue.pop_front() {
        order.push(oid);
        let Some(object) = document.objects.get(&oid) else {
            continue;
        };
        let mut references = Vec::new();
        collect_references_into(&object.value, &mut references);
        for reference in references {
            if reference == first_page_oid || seen.contains(&reference) {
                continue;
            }
            let Some(target) = document.objects.get(&reference) else {
                continue;
            };
            if is_page_or_pages(target) {
                continue;
            }
            seen.insert(reference);
            queue.push_back(reference);
        }
    }
    order
}

fn assemble_linearized(
    plan: &LinearizedPlan<'_>,
    layout: LinearLayout,
) -> Result<(Vec<u8>, LinearLayout)> {
    let document = plan.document;
    let header = b"%PDF-2.0\n%\xE2\xE3\xCF\xD3\n";
    let mut out = header.to_vec();

    // Part 2: the linearization parameter dictionary, padded to a fixed
    // block so the computed offsets do not move between iterations.
    let lin_dict = Value::Dictionary(vec![
        (Value::name(b"Linearized"), Value::Real(1.0)),
        (Value::name(b"L"), Value::Integer(layout.total as i64)),
        (
            Value::name(b"H"),
            Value::Array(vec![
                Value::Integer(layout.hint_offset as i64),
                Value::Integer(layout.hint_length as i64),
            ]),
        ),
        (Value::name(b"O"), Value::Integer(plan.first_page_oid)),
        (
            Value::name(b"E"),
            Value::Integer(layout.first_page_end as i64),
        ),
        (Value::name(b"N"), Value::Integer(plan.page_count as i64)),
        (
            Value::name(b"T"),
            Value::Integer(layout.main_xref_offset as i64),
        ),
    ]);
    let dict_bytes = crate::serialize(&lin_dict)?;
    let mut block = format!("{} 0 obj\n", plan.lin_oid).into_bytes();
    block.extend_from_slice(&dict_bytes);
    block.push(b'\n');
    let closing = b"endobj\n";
    if block.len() + closing.len() > LIN_DICT_BLOCK {
        return Err(Error::Serialize {
            message: "the linearization dictionary outgrew its block".into(),
        });
    }
    while block.len() + closing.len() < LIN_DICT_BLOCK {
        block.push(b'\n');
    }
    block.extend_from_slice(closing);
    out.extend_from_slice(&block);

    let fp_xref_offset = out.len();

    let catalog_object =
        document
            .objects
            .get(&plan.catalog_oid)
            .ok_or_else(|| Error::Serialize {
                message: "the catalog object is missing".into(),
            })?;
    let catalog_bytes = crate::serialize_indirect(catalog_object);

    // Part 5: the primary hint stream (empty placeholder tables; /S names
    // the shared-object table offset).
    let hint_object = Object::indirect(
        Value::Stream {
            dict: vec![(Value::name(b"S"), Value::Integer(0))],
            bytes: Vec::new(),
        },
        plan.hint_oid,
        0,
    );
    let hint_bytes = crate::serialize_indirect(&hint_object);

    // Part 6: the first page (its object first) and its closure.
    let closure_bytes: Vec<Vec<u8>> = plan
        .closure
        .iter()
        .map(|oid| {
            document
                .objects
                .get(oid)
                .map(crate::serialize_indirect)
                .unwrap_or_default()
        })
        .collect();

    // Part 7/9: everything else.
    let rest_bytes: Vec<Vec<u8>> = plan
        .rest
        .iter()
        .map(|oid| {
            document
                .objects
                .get(oid)
                .map(crate::serialize_indirect)
                .unwrap_or_default()
        })
        .collect();

    // The first-page cross-reference stream covers the linearization
    // dictionary, itself, the catalog, the hint stream and the closure.
    let mut fp_oids: Vec<i64> = vec![
        plan.lin_oid,
        plan.fp_xref_oid,
        plan.catalog_oid,
        plan.hint_oid,
    ];
    fp_oids.extend_from_slice(plan.closure);
    fp_oids.sort_unstable();
    fp_oids.dedup();
    let fp_index: Vec<Value> = index_runs(&fp_oids)
        .into_iter()
        .map(Value::Integer)
        .collect();

    let fp_extra = vec![
        (
            Value::name(b"Root"),
            Value::Reference {
                oid: plan.catalog_oid,
                gen: 0,
            },
        ),
        (
            Value::name(b"Prev"),
            Value::Integer(layout.main_xref_offset as i64),
        ),
    ];

    // Measure the first-page cross-reference stream with zeroed entries:
    // the entry count and the dictionary fix its serialized length.
    let placeholder: Vec<(i64, usize, i64)> =
        fp_oids.iter().map(|oid| (*oid, 0usize, 0i64)).collect();
    let placeholder_object = xref_stream_object(
        plan.fp_xref_oid,
        plan.size,
        fp_index.clone(),
        &placeholder,
        fp_extra.clone(),
    );
    let fp_length = crate::serialize_indirect(&placeholder_object).len();

    let mut cursor = fp_xref_offset + fp_length;
    let catalog_offset = cursor;
    cursor += catalog_bytes.len();
    let hint_offset = cursor;
    cursor += hint_bytes.len();
    let hint_length = hint_bytes.len();

    let mut fp_entries: Vec<(i64, usize, i64)> = vec![
        (plan.lin_oid, header.len(), 0),
        (plan.fp_xref_oid, fp_xref_offset, 0),
        (plan.catalog_oid, catalog_offset, 0),
        (plan.hint_oid, hint_offset, 0),
    ];
    for (oid, bytes) in plan.closure.iter().zip(closure_bytes.iter()) {
        let gen = document.objects.get(oid).map_or(0, |object| object.gen);
        fp_entries.push((*oid, cursor, gen));
        cursor += bytes.len();
    }
    let first_page_end = cursor;

    let mut main_entries: Vec<(i64, usize, i64)> = Vec::new();
    for (oid, bytes) in plan.rest.iter().zip(rest_bytes.iter()) {
        let gen = document.objects.get(oid).map_or(0, |object| object.gen);
        main_entries.push((*oid, cursor, gen));
        cursor += bytes.len();
    }
    let main_xref_offset = cursor;

    // Part 11: the main cross-reference stream covers every object not in
    // the first-page table, plus itself.
    main_entries.push((plan.main_xref_oid, main_xref_offset, 0));
    main_entries.sort_by_key(|(oid, _, _)| *oid);
    let main_oids: Vec<i64> = main_entries.iter().map(|(oid, _, _)| *oid).collect();
    let main_index: Vec<Value> = index_runs(&main_oids)
        .into_iter()
        .map(Value::Integer)
        .collect();
    let main_object = xref_stream_object(
        plan.main_xref_oid,
        plan.size,
        main_index,
        &main_entries,
        Vec::new(),
    );
    let main_bytes = crate::serialize_indirect(&main_object);
    cursor += main_bytes.len();

    let tail = format!("startxref\n{fp_xref_offset}\n%%EOF\n");
    let total = cursor + tail.len();

    // The real first-page cross-reference stream: same length as the
    // placeholder because the dictionary and the entry widths are fixed.
    fp_entries.sort_by_key(|(oid, _, _)| *oid);
    let fp_object =
        xref_stream_object(plan.fp_xref_oid, plan.size, fp_index, &fp_entries, fp_extra);
    let fp_bytes = crate::serialize_indirect(&fp_object);
    if fp_bytes.len() != fp_length {
        return Err(Error::Serialize {
            message: "the first-page cross-reference stream changed length".into(),
        });
    }
    out.extend_from_slice(&fp_bytes);
    out.extend_from_slice(&catalog_bytes);
    out.extend_from_slice(&hint_bytes);
    for bytes in &closure_bytes {
        out.extend_from_slice(bytes);
    }
    for bytes in &rest_bytes {
        out.extend_from_slice(bytes);
    }
    out.extend_from_slice(&main_bytes);
    out.extend_from_slice(tail.as_bytes());

    let actual = LinearLayout {
        first_page_end,
        hint_offset,
        hint_length,
        main_xref_offset,
        total,
    };
    Ok((out, actual))
}

/// Write `document` in the linearized layout of Annex F: the
/// linearization parameter dictionary is the first indirect object, a
/// first-page cross-reference stream and a hint stream precede the first
/// page's objects, the main cross-reference stream closes the file
/// (linked from the first-page trailer's `/Prev`), and `startxref` points
/// at the first-page cross-reference stream (Part 11).
pub fn write_linearized(document: &Document) -> Result<Vec<u8>> {
    let pages = document.pages();
    let first_page_oid =
        pages
            .first()
            .and_then(|page| page.oid())
            .ok_or_else(|| Error::Serialize {
                message: "a linearized file needs a page with an indirect page object".into(),
            })?;
    let Some(Value::Reference {
        oid: catalog_oid, ..
    }) = document
        .trailer
        .as_ref()
        .and_then(|trailer| trailer.get(b"Root"))
    else {
        return Err(Error::Serialize {
            message: "the document has no trailer /Root reference".into(),
        });
    };
    let catalog_oid = *catalog_oid;

    let all_oids: Vec<i64> = document
        .objects
        .iter()
        .filter(|(_, object)| !is_xref_stream(object))
        .map(|(oid, _)| *oid)
        .filter(|oid| *oid >= 0)
        .collect();
    let max_oid = all_oids.iter().copied().max().unwrap_or(0);
    let hint_oid = max_oid + 1;
    let lin_oid = max_oid + 2;
    let fp_xref_oid = max_oid + 3;
    let main_xref_oid = max_oid + 4;
    let size = main_xref_oid + 1;

    let closure = first_page_closure(document, first_page_oid);
    let closure_set: std::collections::HashSet<i64> = closure.iter().copied().collect();
    let mut rest: Vec<i64> = all_oids
        .iter()
        .copied()
        .filter(|oid| *oid != catalog_oid && !closure_set.contains(oid))
        .collect();
    rest.sort_unstable();

    let plan = LinearizedPlan {
        document,
        lin_oid,
        hint_oid,
        fp_xref_oid,
        main_xref_oid,
        size,
        first_page_oid,
        catalog_oid,
        closure: &closure,
        rest: &rest,
        page_count: pages.len(),
    };

    let mut layout = LinearLayout::default();
    for _ in 0..8 {
        let (bytes, actual) = assemble_linearized(&plan, layout)?;
        if actual == layout {
            return Ok(bytes);
        }
        layout = actual;
    }
    Err(Error::Serialize {
        message: "the linearized layout did not converge".into(),
    })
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

    #[test]
    fn pdfua2_output_tags_the_document_and_declares_ua2() {
        let bytes = write_pdfua2(&minimal_document()).unwrap();
        let document = parse(&bytes).unwrap();
        let catalog = document.catalog().unwrap();
        assert!(catalog.get(b"StructTreeRoot").is_some());
        assert!(matches!(
            catalog.get(b"MarkInfo").and_then(|m| m.get(b"Marked")),
            Some(Value::Boolean(true))
        ));
        assert!(catalog.get(b"Lang").is_some());
        assert!(matches!(
            catalog
                .get(b"ViewerPreferences")
                .and_then(|v| v.get(b"DisplayDocTitle")),
            Some(Value::Boolean(true))
        ));
        let metadata = metadata_text(&document);
        assert!(metadata.contains("<pdfuaid:part>2</pdfuaid:part>"));
        assert!(metadata.contains("<pdfuaid:rev>2024</pdfuaid:rev>"));
    }

    #[test]
    fn wtpdf_output_declares_the_conformance_uri() {
        for (level, uri) in [
            (WtpdfLevel::Reuse, "wtpdf#reuse1.0"),
            (WtpdfLevel::Accessibility, "wtpdf#accessibility1.0"),
        ] {
            let bytes = write_wtpdf(&minimal_document(), level).unwrap();
            let document = parse(&bytes).unwrap();
            assert!(document.catalog().unwrap().get(b"StructTreeRoot").is_some());
            assert!(metadata_text(&document).contains(uri));
        }
    }

    #[test]
    fn conformance_declarations_combine() {
        let conformance = Conformance {
            pdfa4: Some(PdfA4Level::Basic),
            pdfua2: true,
            wtpdf: Some(WtpdfLevel::Accessibility),
            ..Conformance::default()
        };
        let bytes = write_conforming(&minimal_document(), conformance).unwrap();
        let document = parse(&bytes).unwrap();
        let metadata = metadata_text(&document);
        assert!(metadata.contains("<pdfaid:part>4</pdfaid:part>"));
        assert!(metadata.contains("<pdfuaid:part>2</pdfuaid:part>"));
        assert!(metadata.contains("wtpdf#accessibility1.0"));
        assert!(document.catalog().unwrap().get(b"OutputIntents").is_some());
    }
}
