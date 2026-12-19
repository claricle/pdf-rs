//! The Rust model for PDF documents, ported from `pdfrb` — the
//! pure-Ruby, Arlington-model-driven PDF library.
//!
//! The crate mirrors pdfrb's layered design: the reading layer
//! ([`source`]) turns bytes into tokens and a COS object graph, the
//! model layer ([`model`]) holds the values and the document facade, the
//! page layer ([`page`]) walks the `/Pages` tree and reads page content
//! streams, the content layer ([`content`]) parses the operator language,
//! and [`serializer`] writes COS values back to bytes. Round-trip —
//! parse, serialize, parse — is the correctness backbone, as in pdfrb.
//!
//! The drawing projection lives in [`eikogram`]: a page's content stream
//! projects into the format-neutral Eikogram Drawing Model
//! ([`::eikogram::ToDrawing`]) and a drawing lowers back onto a PDF document
//! ([`::eikogram::FromDrawing`]). The Arlington-driven typed `Type::*` layer
//! and the writer remain follow-up slices.

pub mod arlington;
pub mod conformance;
pub mod content;
pub mod eikogram;
mod encryption;
pub mod error;
pub mod filters;
pub mod fonts;
pub mod metadata;
pub mod model;
pub mod navigation;
pub mod page;
pub mod serializer;
pub mod source;
pub mod structure;
pub mod writer;

pub use content::{parse_content, ContentItem, InlineImage, Operation};
pub use eikogram::{document_to_drawing, drawing_to_document, page_to_drawing, ProjectedDrawing};
pub use encryption::EncryptionOptions;
pub use error::{Error, Result};
pub use model::{decode_name, encode_name, Document, Linearization, Object, Value};
pub use page::Page;
pub use serializer::{serialize, serialize_indirect};
pub use source::{Parser, TokenKind, Tokenizer};

/// Parse a complete PDF byte structure.
pub fn parse(input: &[u8]) -> Result<Document> {
    source::Source::parse(input)
}

/// Parse a PDF, supplying a password for encrypted documents.
pub fn parse_with_password(input: &[u8], password: &[u8]) -> Result<Document> {
    source::Source::parse_with_password(input, password)
}

/// Parse a PDF, falling back to a scan-based cross-reference rebuild when
/// the strict reader rejects the file (pdfrb's `recover_malformed` mode).
pub fn parse_recovering(input: &[u8]) -> Result<Document> {
    source::Source::parse_recovering(input)
}

/// Assemble file bytes back from a parsed document.
pub fn to_bytes(document: &Document) -> Vec<u8> {
    source::Source::to_bytes(document)
}
