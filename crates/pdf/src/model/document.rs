//! The document facade: the object table a reader assembles and a
//! serializer writes, mirroring `Pdfrb::Document`.

use std::collections::HashMap;

use crate::model::object::Object;

/// One classic cross-reference entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XrefEntry {
    pub oid: i64,
    pub gen: i64,
    pub offset: usize,
    /// True for an in-use entry (`n`), false for a free entry (`f`).
    pub in_use: bool,
}

/// One cross-reference section: the entries of one or more subsections
/// plus the trailer dictionary that follows the table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XrefSection {
    pub entries: Vec<XrefEntry>,
}

impl XrefSection {
    pub fn add(&mut self, oid: i64, gen: i64, offset: usize, in_use: bool) {
        self.entries.push(XrefEntry {
            oid,
            gen,
            offset,
            in_use,
        });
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

/// The assembled object table of one file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    /// The `%PDF-m.n` version, when a header was present.
    pub version: Option<String>,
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
