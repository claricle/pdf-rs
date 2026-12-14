//! The object wrapper: every PDF value carries its indirect-reference
//! metadata, mirroring `Pdfrb::Model::Object`.

use crate::model::value::Value;

/// A value wrapped with its object number and generation.
///
/// The wrapped `value` is the raw representation: booleans, integers,
/// reals, names, strings, null, arrays, dictionaries, streams, and
/// references. `oid` is zero for direct values.
#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub value: Value,
    pub oid: i64,
    pub gen: i64,
}

impl Object {
    pub fn direct(value: Value) -> Self {
        Self {
            value,
            oid: 0,
            gen: 0,
        }
    }

    pub fn indirect(value: Value, oid: i64, gen: i64) -> Self {
        Self { value, oid, gen }
    }

    /// The indirect reference denoting this object. The single seam for
    /// "a reference to this" — callers never construct a `Reference`
    /// value by hand.
    pub fn reference(&self) -> Value {
        Value::Reference {
            oid: self.oid,
            gen: self.gen,
        }
    }

    /// True when this object is referenced indirectly (`oid > 0`).
    pub fn is_indirect(&self) -> bool {
        self.oid > 0
    }

    /// Resolve a [`Value::Reference`]; pass-through for everything else.
    pub fn deref<'a>(
        &self,
        document: &'a super::document::Document,
        value: &'a Value,
    ) -> &'a Value {
        match value {
            Value::Reference { oid, gen } => document
                .object(*oid, *gen)
                .map(|object| &object.value)
                .unwrap_or(value),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_objects_are_not_indirect() {
        let object = Object::direct(Value::Integer(4));
        assert!(!object.is_indirect());
        assert_eq!(object.reference(), Value::Reference { oid: 0, gen: 0 });
    }

    #[test]
    fn indirect_objects_carry_their_numbers() {
        let object = Object::indirect(Value::name(b"Catalog"), 1, 0);
        assert!(object.is_indirect());
        assert_eq!(object.reference(), Value::Reference { oid: 1, gen: 0 });
    }
}
