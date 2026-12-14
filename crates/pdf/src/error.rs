//! The failure taxonomy, mirroring `Pdfrb::Error` and its subclasses.
//!
//! Every failure names the byte position where it was detected when one
//! is known, so diagnostics survive the trip up to the caller.

use std::fmt;

/// Every way pdf can fail, mirroring pdfrb's error hierarchy
/// (`lib/pdfrb/error.rb`).
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The lexer hit a byte or construct it could not consume: a bad hex
    /// digit, an unterminated string literal, a lone `>`. (`Pdfrb::LexError`)
    Lex { position: usize, message: String },
    /// Tokens did not form valid PDF structure: an unbalanced `<< >>`, a
    /// missing `endobj`, a non-name dict key. (`Pdfrb::SyntaxError`)
    Syntax { position: usize, message: String },
    /// The file violates the spec; `recovered` says whether reconstruction
    /// succeeded. (`Pdfrb::MalformedPdfError`)
    MalformedPdf {
        position: usize,
        message: String,
        recovered: bool,
    },
    /// Model-to-bytes serialization failed. (`Pdfrb::SerializeError`)
    Serialize { message: String },
    /// A stream filter failed to decode or encode. (`Pdfrb::FilterError`)
    Filter {
        filter_name: Option<String>,
        message: String,
    },
    /// Encryption setup, decryption, or encryption failed.
    /// (`Pdfrb::EncryptionError`)
    Encryption { message: String },
    /// A PDF version is not supported. (`Pdfrb::UnsupportedVersionError`)
    UnsupportedVersion {
        version: Option<String>,
        message: String,
    },
    /// An indirect reference could not be resolved.
    /// (`Pdfrb::ObjectReferenceError`)
    ObjectReference {
        oid: Option<i64>,
        gen: Option<i64>,
        message: String,
    },
    /// An Arlington predicate or field-level validation rule fired.
    /// (`Pdfrb::ValidationError`)
    Validation {
        field_name: Option<String>,
        predicate_name: Option<String>,
        message: String,
    },
}

impl Error {
    pub fn lex(position: usize, message: impl Into<String>) -> Self {
        Self::Lex {
            position,
            message: message.into(),
        }
    }

    pub fn syntax(position: usize, message: impl Into<String>) -> Self {
        Self::Syntax {
            position,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lex { position, message } => write!(f, "lex error at byte {position}: {message}"),
            Self::Syntax { position, message } => {
                write!(f, "syntax error at byte {position}: {message}")
            }
            Self::MalformedPdf {
                position,
                message,
                recovered,
            } => write!(
                f,
                "malformed pdf at byte {position} (recovered: {recovered}): {message}"
            ),
            Self::Serialize { message } => write!(f, "serialize error: {message}"),
            Self::Filter {
                filter_name,
                message,
            } => match filter_name {
                Some(name) => write!(f, "filter {name} error: {message}"),
                None => write!(f, "filter error: {message}"),
            },
            Self::Encryption { message } => write!(f, "encryption error: {message}"),
            Self::UnsupportedVersion { version, message } => match version {
                Some(v) => write!(f, "unsupported version {v}: {message}"),
                None => write!(f, "unsupported version: {message}"),
            },
            Self::ObjectReference { oid, gen, message } => write!(
                f,
                "object reference error (oid: {oid:?}, gen: {gen:?}): {message}"
            ),
            Self::Validation {
                field_name,
                predicate_name,
                message,
            } => write!(
                f,
                "validation error (field: {field_name:?}, predicate: {predicate_name:?}): {message}"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Convenience alias for results in this crate.
pub type Result<T> = std::result::Result<T, Error>;
