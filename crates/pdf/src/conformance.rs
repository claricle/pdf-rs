//! The conformance lens: typed diagnostics for the PDF 2.0 conformance
//! profiles — PDF/A-4 (ISO 19005-4:2020), PDF/UA-2 (ISO 14289-2:2024)
//! and WTPDF 1.0 — in the typed-diagnostic style of `svg_conform` /
//! `png_conform`.
//!
//! The rules mirror the veraPDF 1.30.4 profiles the writer is gated
//! against: a file `writer::write_conforming` produces has no
//! diagnostics, and a plain document reports the missing declarations.

use crate::model::{Document, Value};

/// How serious a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// One conformance diagnostic: a stable code, a severity and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
}

impl Diagnostic {
    fn error(code: &'static str, message: &str) -> Self {
        Self {
            code,
            severity: Severity::Error,
            message: message.to_string(),
        }
    }
}

/// The conformance profile to validate against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    PdfA4,
    PdfUA2,
    Wtpdf,
}

/// Validate `document` against one conformance profile. An empty result
/// means no diagnostics fired.
pub fn validate(document: &Document, profile: Profile) -> Vec<Diagnostic> {
    match profile {
        Profile::PdfA4 => validate_pdfa4(document),
        Profile::PdfUA2 => validate_pdfua2(document),
        Profile::Wtpdf => validate_wtpdf(document),
    }
}

/// Whether `document` has no conformance diagnostics for `profile`.
pub fn conforms(document: &Document, profile: Profile) -> bool {
    validate(document, profile).is_empty()
}

fn metadata_text(document: &Document) -> Option<String> {
    let catalog = document.catalog()?;
    let metadata = catalog.get(b"Metadata")?;
    let resolved = crate::page::deref(document, metadata)?;
    match resolved {
        Value::Stream { bytes, .. } => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

fn has_output_intent(document: &Document) -> bool {
    let Some(catalog) = document.catalog() else {
        return false;
    };
    let Some(intents) = catalog.get(b"OutputIntents") else {
        return false;
    };
    let Some(intents) = crate::page::deref(document, intents) else {
        return false;
    };
    matches!(intents, Value::Array(items) if !items.is_empty())
}

fn has_embedded_files(document: &Document) -> bool {
    document
        .catalog()
        .and_then(|catalog| catalog.get(b"Names"))
        .and_then(|names| names.get(b"EmbeddedFiles"))
        .is_some()
}

/// Whether the structure tree carries a namespace with the PDF 2.0
/// standard structure namespace URI.
fn has_pdf2_structure_namespace(document: &Document) -> bool {
    let Some(catalog) = document.catalog() else {
        return false;
    };
    let Some(root) = catalog.get(b"StructTreeRoot") else {
        return false;
    };
    let Some(root) = crate::page::deref(document, root) else {
        return false;
    };
    let Some(Value::Array(namespaces)) = root.get(b"Namespaces") else {
        return false;
    };
    for namespace in namespaces {
        let Some(namespace) = crate::page::deref(document, namespace) else {
            continue;
        };
        if let Some(value) = namespace.get(b"NS").and_then(|ns| ns.as_bytes()) {
            if value == b"http://iso.org/pdf2/ssn" {
                return true;
            }
        }
    }
    false
}

fn validate_pdfa4(document: &Document) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if document.version.as_deref() != Some("2.0") {
        diagnostics.push(Diagnostic::error(
            "PDFA4-001",
            "the PDF header version shall be 2.0",
        ));
    }
    let trailer = document.trailer.as_ref();
    if trailer.and_then(|t| t.get(b"Encrypt")).is_some() {
        diagnostics.push(Diagnostic::error(
            "PDFA4-002",
            "the document shall not be encrypted",
        ));
    }
    if trailer.and_then(|t| t.get(b"ID")).is_none() {
        diagnostics.push(Diagnostic::error(
            "PDFA4-003",
            "the trailer /ID array is required in PDF 2.0",
        ));
    }
    let metadata = metadata_text(document);
    match &metadata {
        None => diagnostics.push(Diagnostic::error(
            "PDFA4-004",
            "a /Metadata XMP stream is required",
        )),
        Some(text) => {
            if !text.contains("<pdfaid:part>4</pdfaid:part>") {
                diagnostics.push(Diagnostic::error(
                    "PDFA4-005",
                    "the XMP metadata shall declare pdfaid:part 4",
                ));
            }
            if !text.contains("<pdfaid:rev>2020</pdfaid:rev>") {
                diagnostics.push(Diagnostic::error(
                    "PDFA4-006",
                    "the XMP metadata shall declare pdfaid:rev 2020",
                ));
            }
        }
    }
    if !has_output_intent(document) {
        diagnostics.push(Diagnostic::error(
            "PDFA4-007",
            "an /OutputIntents array is required",
        ));
    }
    let is_4f = metadata
        .as_deref()
        .is_some_and(|text| text.contains("<pdfaid:conformance>F</pdfaid:conformance>"));
    if is_4f && !has_embedded_files(document) {
        diagnostics.push(Diagnostic::error(
            "PDFA4-008",
            "PDF/A-4f requires /Names/EmbeddedFiles",
        ));
    }
    diagnostics
}

fn validate_pdfua2(document: &Document) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let Some(catalog) = document.catalog() else {
        diagnostics.push(Diagnostic::error(
            "PDFUA2-001",
            "the document catalog is missing",
        ));
        return diagnostics;
    };
    if catalog.get(b"StructTreeRoot").is_none() {
        diagnostics.push(Diagnostic::error(
            "PDFUA2-002",
            "the catalog shall have a /StructTreeRoot entry",
        ));
    } else if !has_pdf2_structure_namespace(document) {
        diagnostics.push(Diagnostic::error(
            "PDFUA2-003",
            "the structure tree shall use the PDF 2.0 standard structure namespace",
        ));
    }
    if !matches!(
        catalog.get(b"MarkInfo").and_then(|m| m.get(b"Marked")),
        Some(Value::Boolean(true))
    ) {
        diagnostics.push(Diagnostic::error(
            "PDFUA2-004",
            "the catalog /MarkInfo /Marked entry shall be true",
        ));
    }
    if catalog.get(b"Lang").is_none() {
        diagnostics.push(Diagnostic::error(
            "PDFUA2-005",
            "the catalog shall have a /Lang entry",
        ));
    }
    if !matches!(
        catalog
            .get(b"ViewerPreferences")
            .and_then(|v| v.get(b"DisplayDocTitle")),
        Some(Value::Boolean(true))
    ) {
        diagnostics.push(Diagnostic::error(
            "PDFUA2-006",
            "the catalog /ViewerPreferences /DisplayDocTitle shall be true",
        ));
    }
    let metadata = metadata_text(document);
    match &metadata {
        None => diagnostics.push(Diagnostic::error(
            "PDFUA2-007",
            "a /Metadata XMP stream is required",
        )),
        Some(text) => {
            if !text.contains("<pdfuaid:part>2</pdfuaid:part>")
                || !text.contains("<pdfuaid:rev>2024</pdfuaid:rev>")
            {
                diagnostics.push(Diagnostic::error(
                    "PDFUA2-008",
                    "the XMP metadata shall declare pdfuaid:part 2 and pdfuaid:rev 2024",
                ));
            }
        }
    }
    diagnostics
}

fn validate_wtpdf(document: &Document) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let Some(catalog) = document.catalog() else {
        diagnostics.push(Diagnostic::error(
            "WTPDF-001",
            "the document catalog is missing",
        ));
        return diagnostics;
    };
    let metadata = metadata_text(document);
    match &metadata {
        None => diagnostics.push(Diagnostic::error(
            "WTPDF-002",
            "a /Metadata XMP stream is required",
        )),
        Some(text) => {
            if !text.contains("http://pdfa.org/declarations/wtpdf#") {
                diagnostics.push(Diagnostic::error(
                    "WTPDF-003",
                    "the XMP metadata shall carry a WTPDF pdfd:conformsTo declaration",
                ));
            }
        }
    }
    if catalog.get(b"StructTreeRoot").is_none() {
        diagnostics.push(Diagnostic::error(
            "WTPDF-004",
            "the catalog shall have a /StructTreeRoot entry",
        ));
    }
    if !matches!(
        catalog.get(b"MarkInfo").and_then(|m| m.get(b"Marked")),
        Some(Value::Boolean(true))
    ) {
        diagnostics.push(Diagnostic::error(
            "WTPDF-005",
            "the catalog /MarkInfo /Marked entry shall be true",
        ));
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Object;
    use crate::writer::{self, Conformance, PdfA4Level, WtpdfLevel};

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

    fn round_trip(document: &Document, conformance: Conformance) -> Document {
        let bytes = writer::write_conforming(document, conformance).unwrap();
        crate::parse(&bytes).unwrap()
    }

    #[test]
    fn the_writer_output_conforms_to_every_profile() {
        for level in [
            PdfA4Level::Basic,
            PdfA4Level::Engineering,
            PdfA4Level::FileAttachments,
        ] {
            let document = round_trip(
                &minimal_document(),
                Conformance {
                    pdfa4: Some(level),
                    ..Conformance::default()
                },
            );
            let diagnostics = validate(&document, Profile::PdfA4);
            assert!(diagnostics.is_empty(), "{level:?}: {diagnostics:?}");
        }
        let document = round_trip(
            &minimal_document(),
            Conformance {
                pdfua2: true,
                ..Conformance::default()
            },
        );
        assert!(validate(&document, Profile::PdfUA2).is_empty());
        for level in [WtpdfLevel::Reuse, WtpdfLevel::Accessibility] {
            let document = round_trip(
                &minimal_document(),
                Conformance {
                    wtpdf: Some(level),
                    ..Conformance::default()
                },
            );
            assert!(validate(&document, Profile::Wtpdf).is_empty(), "{level:?}");
        }
    }

    #[test]
    fn a_plain_document_reports_the_missing_declarations() {
        let document = minimal_document();
        let pdfa = validate(&document, Profile::PdfA4);
        assert!(pdfa.iter().any(|d| d.code == "PDFA4-004"));
        assert!(pdfa.iter().any(|d| d.code == "PDFA4-007"));
        let ua2 = validate(&document, Profile::PdfUA2);
        assert!(ua2.iter().any(|d| d.code == "PDFUA2-002"));
        assert!(ua2.iter().any(|d| d.code == "PDFUA2-005"));
        assert!(validate(&document, Profile::Wtpdf)
            .iter()
            .any(|d| d.code == "WTPDF-004"));
    }
}
