//! Model → PDF bytes (COS values), a port of `Pdfrb::Serializer`.
//!
//! Stateless; safe to share across documents. Indirect-object aware: a
//! [`Value::Reference`] is emitted as `oid gen R`, not inlined.
//!
//! Streams are emitted only as part of an indirect object — the
//! serializer produces the COS-fragment bytes for dict bodies and the
//! stream payload; file assembly (xref + trailer) is the writer slice.

use crate::error::{Error, Result};
use crate::model::name;
use crate::model::object::Object;
use crate::model::value::Value;

/// Serialize one COS value.
pub fn serialize(value: &Value) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    serialize_into(value, &mut out)?;
    Ok(out)
}

/// Serialize an indirect object's body, including the `oid gen obj`
/// header and (for streams) the payload. Mirrors
/// `Pdfrb::Serializer#serialize_indirect`.
pub fn serialize_indirect(object: &Object) -> Vec<u8> {
    let mut buffer = Vec::new();
    buffer.extend_from_slice(format!("{} {} obj\n", object.oid, object.gen).as_bytes());
    match &object.value {
        Value::Stream { dict, bytes } => {
            // /Length is always (re)set to match the actual payload byte
            // count (s7.3.8.2).
            let length = bytes.len();
            let mut entries: Vec<(Value, Value)> = dict
                .iter()
                .filter(|(k, _)| !matches!(k, Value::Name(n) if n == b"Length"))
                .cloned()
                .collect();
            entries.push((Value::name(b"Length"), Value::Integer(length as i64)));
            let body = Value::Dictionary(entries);
            buffer.extend(serialize(&body).unwrap_or_default());
            buffer.extend_from_slice(b"\nstream\n");
            buffer.extend_from_slice(bytes);
            buffer.extend_from_slice(b"\nendstream\n");
        }
        other => {
            buffer.extend(serialize(other).unwrap_or_default());
            buffer.extend_from_slice(b"\n");
        }
    }
    buffer.extend_from_slice(b"endobj\n");
    buffer
}

fn serialize_into(value: &Value, out: &mut Vec<u8>) -> Result<()> {
    match value {
        Value::Boolean(true) => out.extend_from_slice(b"true"),
        Value::Boolean(false) => out.extend_from_slice(b"false"),
        Value::Integer(n) => out.extend_from_slice(n.to_string().as_bytes()),
        Value::Real(f) => out.extend_from_slice(format!("{f}").as_bytes()),
        Value::Name(raw) => out.extend_from_slice(&name::encode(raw)),
        Value::LiteralString(bytes) => out.extend_from_slice(&serialize_literal_string(bytes)),
        // Unlike the Ruby serializer, which re-emits every string in
        // literal form, the hex flavour is preserved: a parsed file
        // round-trips through the serializer without changing form.
        Value::HexString(bytes) => {
            out.push(b'<');
            for &byte in bytes {
                out.extend_from_slice(format!("{byte:02X}").as_bytes());
            }
            out.push(b'>');
        }
        Value::Null => out.extend_from_slice(b"null"),
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b' ');
                }
                serialize_into(item, out)?;
            }
            out.push(b']');
        }
        Value::Dictionary(entries) => serialize_dict_into(entries, out)?,
        Value::Stream { .. } => {
            return Err(Error::Serialize {
                message: "streams are emitted only as part of an indirect object".into(),
            });
        }
        Value::Reference { oid, gen } => {
            out.extend_from_slice(format!("{oid} {gen} R").as_bytes());
        }
    }
    Ok(())
}

fn serialize_dict_into(entries: &[(Value, Value)], out: &mut Vec<u8>) -> Result<()> {
    out.extend_from_slice(b"<<\n");
    for (key, value) in entries {
        serialize_into(key, out)?;
        out.push(b' ');
        serialize_into(value, out)?;
        out.push(b'\n');
    }
    out.extend_from_slice(b">>");
    Ok(())
}

fn serialize_literal_string(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(b'(');
    for &byte in bytes {
        match byte {
            b'\\' | b'(' | b')' => {
                out.push(b'\\');
                out.push(byte);
            }
            other => out.push(other),
        }
    }
    out.push(b')');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(value: Value) -> Value {
        let bytes = serialize(&value).unwrap();
        let mut parser = Parser::new(Tokenizer::new(&bytes));
        parser.parse_value().unwrap().unwrap()
    }

    use crate::source::{Parser, Tokenizer};

    #[test]
    fn scalars_serialize_canonically() {
        let cases = [
            (Value::Integer(42), "42".to_string()),
            (Value::Integer(-7), "-7".to_string()),
            (Value::Real(2.25), "2.25".to_string()),
            (Value::Boolean(true), "true".to_string()),
            (Value::Null, "null".to_string()),
            (Value::name(b"Type"), "/Type".to_string()),
            (Value::Reference { oid: 12, gen: 0 }, "12 0 R".to_string()),
        ];
        for (value, expected) in cases {
            assert_eq!(serialize(&value).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn names_escape_delimiters_and_special_bytes() {
        assert_eq!(
            serialize(&Value::name(b"Web#1")).unwrap(),
            b"/Web#231".to_vec()
        );
        assert_eq!(serialize(&Value::name(b"A B")).unwrap(), b"/A#20B".to_vec());
        assert_eq!(serialize(&Value::name(b"a(b")).unwrap(), b"/a#28b".to_vec());
    }

    #[test]
    fn strings_escape_the_delimiter_bytes_only() {
        assert_eq!(
            serialize(&Value::string(b"a)b\\(c")).unwrap(),
            br"(a\)b\\\(c)".to_vec()
        );
    }

    #[test]
    fn hex_strings_keep_their_flavour() {
        let round = round_trip(Value::hex_string(b"\xDE\xAD"));
        assert_eq!(round, Value::hex_string(b"\xDE\xAD"));
        assert_eq!(
            serialize(&Value::hex_string(b"\xDE\xAD")).unwrap(),
            b"<DEAD>".to_vec()
        );
    }

    #[test]
    fn arrays_and_dicts_round_trip() {
        let value = Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"Catalog")),
            (Value::name(b"Pages"), Value::Reference { oid: 2, gen: 0 }),
            (
                Value::name(b"Box"),
                Value::Array(vec![
                    Value::Integer(0),
                    Value::Integer(0),
                    Value::Real(612.5),
                    Value::Real(792.5),
                ]),
            ),
        ]);
        let round = round_trip(value.clone());
        assert_eq!(round, value);
        // A whole-number real serialises in minimal form and re-parses as
        // an integer, exactly as the Ruby serializer does.
        let collapsed = round_trip(Value::Real(612.0));
        assert_eq!(collapsed, Value::Integer(612));
    }

    #[test]
    fn indirect_objects_round_trip_through_the_serializer() {
        let object = Object::indirect(
            Value::Stream {
                dict: vec![(Value::name(b"Filter"), Value::name(b"FlateDecode"))],
                bytes: b"payload".to_vec(),
            },
            4,
            0,
        );
        let bytes = serialize_indirect(&object);
        let expected = b"4 0 obj\n<<\n/Filter /FlateDecode\n/Length 7\n>>\nstream\npayload\nendstream\nendobj\n";
        assert_eq!(bytes, expected.to_vec());
    }

    #[test]
    fn reals_serialize_in_minimal_form() {
        assert_eq!(serialize(&Value::Real(1.0)).unwrap(), b"1".to_vec());
        assert_eq!(serialize(&Value::Real(0.5)).unwrap(), b"0.5".to_vec());
    }
}
