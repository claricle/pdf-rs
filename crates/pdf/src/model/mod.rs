//! The typed domain model: COS values, the object wrapper, and the
//! document facade. Mirrors `Pdfrb::Model`.

pub mod document;
pub mod name;
pub mod object;
pub mod value;

pub use document::{Document, Linearization, XrefEntry, XrefEntryKind, XrefSection};
pub use name::{decode as decode_name, encode as encode_name};
pub use object::Object;
pub use value::Value;
