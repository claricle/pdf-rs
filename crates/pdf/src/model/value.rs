//! The COS value layer: literal PDF types, mirroring the scalar
//! representations `Pdfrb::Model` uses (Ruby natives on the Ruby side,
//! one enum here).
//!
//! Strings carry their wire flavour (literal vs hexadecimal) so a parsed
//! file round-trips through the serializer without changing form.

/// A PDF name, stored decoded (no leading slash, `#xx` resolved).
pub type Name = Vec<u8>;

/// A COS value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Boolean(bool),
    Integer(i64),
    Real(f64),
    Name(Name),
    /// A string in literal `(bytes)` form.
    LiteralString(Vec<u8>),
    /// A string in hexadecimal `<...>` form.
    HexString(Vec<u8>),
    Null,
    Array(Vec<Value>),
    /// Insertion-ordered, as Ruby hashes are.
    Dictionary(Vec<(Value, Value)>),
    Stream {
        dict: Vec<(Value, Value)>,
        bytes: Vec<u8>,
    },
    Reference {
        oid: i64,
        gen: i64,
    },
}

impl Value {
    pub fn string(bytes: impl Into<Vec<u8>>) -> Self {
        Self::LiteralString(bytes.into())
    }

    pub fn hex_string(bytes: impl Into<Vec<u8>>) -> Self {
        Self::HexString(bytes.into())
    }

    pub fn name(raw: impl Into<Vec<u8>>) -> Self {
        Self::Name(raw.into())
    }

    /// The string bytes of either string flavour.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::LiteralString(bytes) | Self::HexString(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// Look a key up in a dictionary (or a stream's dict).
    pub fn get(&self, key: &[u8]) -> Option<&Value> {
        let entries = match self {
            Self::Dictionary(entries) => entries,
            Self::Stream { dict, .. } => dict,
            _ => return None,
        };
        entries
            .iter()
            .find(|(k, _)| matches!(k, Value::Name(name) if name == key))
            .map(|(_, v)| v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_lookup_matches_by_name() {
        let dict = Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"Catalog")),
            (Value::name(b"Pages"), Value::Reference { oid: 2, gen: 0 }),
        ]);
        assert_eq!(dict.get(b"Type"), Some(&Value::name(b"Catalog")));
        assert_eq!(dict.get(b"Missing"), None);
    }

    #[test]
    fn stream_lookup_reads_the_stream_dict() {
        let stream = Value::Stream {
            dict: vec![(Value::name(b"Length"), Value::Integer(5))],
            bytes: b"hello".to_vec(),
        };
        assert_eq!(stream.get(b"Length"), Some(&Value::Integer(5)));
    }

    #[test]
    fn string_bytes_come_from_either_flavour() {
        assert_eq!(Value::string(b"a").as_bytes(), Some(b"a".as_slice()));
    }
}
