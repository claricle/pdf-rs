//! The Rust model for PDF documents, ported from `pdfrb` — the
//! pure-Ruby, Arlington-model-driven PDF library.
//!
//! The crate mirrors pdfrb's layered design: the reading layer
//! ([`source`]) turns bytes into tokens and a COS object graph, the
//! model layer ([`model`]) holds the values and the document facade,
//! and [`serializer`] writes COS values back to bytes. Round-trip —
//! parse, serialize, parse — is the correctness backbone, as in pdfrb.
//! The Arlington-driven typed `Type::*` layer, the stream filters, the
//! content operators, and the writer are follow-up slices.

pub mod error;
pub mod model;
pub mod serializer;
pub mod source;

pub use error::{Error, Result};
pub use model::{decode_name, encode_name, Document, Object, Value};
pub use serializer::{serialize, serialize_indirect};
pub use source::{Parser, TokenKind, Tokenizer};

/// Parse a complete PDF byte structure.
pub fn parse(input: &[u8]) -> Result<Document> {
    source::Source::parse(input)
}

/// Assemble file bytes back from a parsed document.
pub fn to_bytes(document: &Document) -> Vec<u8> {
    source::Source::to_bytes(document)
}
