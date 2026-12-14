//! The reading layer: bytes → tokens → COS object graph, mirroring
//! `Pdfrb::Source`.

pub mod document;
pub mod parser;
pub mod tokenizer;

pub use document::Source;
pub use parser::Parser;
pub use tokenizer::{Token, TokenKind, Tokenizer};
