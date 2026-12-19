//! The document facade: the object table a reader assembles and a
//! serializer writes, mirroring `Pdfrb::Document`.

use std::collections::HashMap;

use crate::model::object::Object;

/// The kind of one cross-reference entry: a classic table row (`n`/`f`) or
/// a cross-reference stream field group (s7.5.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XrefEntryKind {
    /// Type 0: free — the entry heads the free-object list.
    Free { next_free: i64 },
    /// Type 1: in use — the object is at `offset` in the file.
    InUse { offset: usize },
    /// Type 2: compressed — the `index`-th object inside object stream
    /// `objstm_oid`.
    Compressed { objstm_oid: i64, index: i64 },
}

/// One cross-reference entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XrefEntry {
    pub oid: i64,
    /// The generation for free / in-use entries; zero for compressed
    /// entries (the object stream's generation is implicitly zero).
    pub gen: i64,
    pub kind: XrefEntryKind,
}

/// One cross-reference section: the entries of one or more subsections
/// plus the trailer dictionary that follows the table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XrefSection {
    pub entries: Vec<XrefEntry>,
}

impl XrefSection {
    pub fn add_in_use(&mut self, oid: i64, gen: i64, offset: usize) {
        self.entries.push(XrefEntry {
            oid,
            gen,
            kind: XrefEntryKind::InUse { offset },
        });
    }

    pub fn add_free(&mut self, oid: i64, gen: i64, next_free: i64) {
        self.entries.push(XrefEntry {
            oid,
            gen,
            kind: XrefEntryKind::Free { next_free },
        });
    }

    pub fn add_compressed(&mut self, oid: i64, objstm_oid: i64, index: i64) {
        self.entries.push(XrefEntry {
            oid,
            gen: 0,
            kind: XrefEntryKind::Compressed { objstm_oid, index },
        });
    }

    /// Classic table convenience: one `n`/`f` row.
    pub fn add(&mut self, oid: i64, gen: i64, offset: usize, in_use: bool) {
        if in_use {
            self.add_in_use(oid, gen, offset);
        } else {
            self.add_free(oid, gen, offset as i64);
        }
    }

    /// The entry for an object number, if present.
    pub fn entry(&self, oid: i64) -> Option<&XrefEntry> {
        self.entries.iter().find(|entry| entry.oid == oid)
    }

    /// Merge entries from an earlier revision without overwriting any
    /// object number already present: earlier revisions fill gaps and
    /// the latest keeps precedence.
    pub fn merge_gaps(&mut self, earlier: &XrefSection) {
        for entry in &earlier.entries {
            if self.entry(entry.oid).is_none() {
                self.entries.push(*entry);
            }
        }
    }
}

/// Linearization parameters (Annex F) from the first indirect object of
/// a linearized file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linearization {
    /// The `/Linearized` version marker (typically "1.0").
    pub version: String,
    /// `/L` — the file length in bytes.
    pub file_length: Option<i64>,
    /// `/O` — the offset of the first page's page object.
    pub first_page_offset: Option<i64>,
    /// `/E` — the offset of the end of the first page.
    pub first_page_end: Option<i64>,
    /// `/N` — the number of pages.
    pub page_count: Option<i64>,
    /// `/T` — the offset of the first hint stream, when present.
    pub hint_stream_offset: Option<i64>,
    /// `/H` — the primary hint stream: (offset, length).
    pub primary_hint: Option<(i64, i64)>,
}

/// The assembled object table of one file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    /// The `%PDF-m.n` version, when a header was present.
    pub version: Option<String>,
    /// The linearization parameters, when the first indirect object
    /// after the header is a `/Linearized` dictionary (s7.6.2).
    pub linearization: Option<Linearization>,
    /// The cross-reference section, when a classic table was read.
    pub xref: Option<XrefSection>,
    /// Objects by number. The generation of the winning entry is carried
    /// by the object itself.
    pub objects: HashMap<i64, Object>,
    /// The trailer dictionary, when one was present.
    pub trailer: Option<crate::model::value::Value>,
}

impl Document {
    /// Look up an object by number and generation. Generation `0` (or
    /// any negative value) accepts the stored entry regardless of its
    /// generation, mirroring pdfrb's document lookup.
    pub fn object(&self, oid: i64, gen: i64) -> Option<&Object> {
        let object = self.objects.get(&oid)?;
        if gen > 0 && object.gen != gen {
            return None;
        }
        Some(object)
    }

    /// Insert an object into the table.
    pub fn insert(&mut self, object: Object) {
        if object.is_indirect() {
            self.objects.insert(object.oid, object);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::value::Value;

    #[test]
    fn objects_resolve_by_number_and_generation() {
        let mut document = Document::default();
        document.insert(Object::indirect(Value::name(b"Catalog"), 1, 0));
        document.insert(Object::indirect(Value::name(b"Pages"), 2, 0));
        assert!(document.object(1, 0).is_some());
        assert!(document.object(1, 1).is_none());
        assert!(document.object(3, 0).is_none());
    }

    #[test]
    fn direct_values_never_enter_the_table() {
        let mut document = Document::default();
        document.insert(Object::direct(Value::Integer(4)));
        assert!(document.objects.is_empty());
    }
}
