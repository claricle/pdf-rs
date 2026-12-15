//! The recursive-descent parser, a faithful port of `Pdfrb::Source::Parser`.
//!
//! Productions:
//!   value      := scalar | array | dict
//!   scalar     := number | name | string | hex_string | boolean | null | ref
//!   ref        := integer integer 'R'
//!   array      := '[' value* ']'
//!   dict       := '<<' (name value)* '>>'
//!   obj_decl   := integer integer 'obj'
//!   stream_obj := obj_decl dict 'stream' <bytes> 'endstream' 'endobj'
//!
//! References are emitted as [`Value::Reference`] (deferred resolution);
//! the caller resolves them via the owning document.

use crate::error::{Error, Result};
use crate::model::value::Value;
use crate::source::tokenizer::{Token, TokenKind, Tokenizer};

// Arrays and dictionaries share one limit, including mixed nesting.
const MAX_NESTING_DEPTH: usize = 64;

/// The recursive-descent parser over a tokenizer.
pub struct Parser<'a> {
    tokenizer: Tokenizer<'a>,
    depth: usize,
}

impl<'a> Parser<'a> {
    pub fn new(tokenizer: Tokenizer<'a>) -> Self {
        Self {
            tokenizer,
            depth: 0,
        }
    }

    /// The byte position the tokenizer sits at — the end of the last
    /// parsed construct.
    pub fn tokenizer_position(&self) -> usize {
        self.tokenizer.pos()
    }

    /// Parse one value, or `None` at end of input.
    pub fn parse_value(&mut self) -> Result<Option<Value>> {
        let Some(token) = self.tokenizer.next_token()? else {
            return Ok(None);
        };
        let position = token.position;
        let value = match token.kind {
            TokenKind::Integer(first) => self.maybe_reference(first)?,
            TokenKind::Real(value) => Value::Real(value),
            TokenKind::Name(raw) => Value::Name(decode_name(&raw)),
            TokenKind::String(bytes) => Value::string(bytes),
            TokenKind::HexString(bytes) => Value::hex_string(bytes),
            TokenKind::True => Value::Boolean(true),
            TokenKind::False => Value::Boolean(false),
            TokenKind::Null => Value::Null,
            TokenKind::ArrayOpen | TokenKind::DictOpen => {
                if self.depth >= MAX_NESTING_DEPTH {
                    return Err(Error::syntax(position, "maximum nesting depth exceeded"));
                }
                self.depth += 1;
                let result = if matches!(token.kind, TokenKind::ArrayOpen) {
                    self.parse_array_body()
                } else {
                    self.parse_dict_body()
                };
                self.depth -= 1;
                result?
            }
            TokenKind::Keyword(raw) => {
                return Err(Error::syntax(
                    position,
                    format!("unexpected keyword {}", String::from_utf8_lossy(&raw)),
                ));
            }
            TokenKind::ArrayClose | TokenKind::DictClose => {
                return Err(Error::syntax(position, "unexpected closer"));
            }
        };
        Ok(Some(value))
    }

    /// Parse `<N> <G> obj <body> endobj` (with optional stream), starting
    /// from the tokenizer's current position. Returns the object number,
    /// generation, and the value; `None` only when the input has ended
    /// before the object header.
    pub fn parse_indirect_object(&mut self) -> Result<Option<(i64, i64, Value)>> {
        let Some(oid) = self.next_integer()? else {
            return Ok(None);
        };
        let Some(gen) = self.next_integer()? else {
            return Err(self.syntax_here("expected generation number"));
        };
        self.expect_keyword(b"obj")?;
        let value = self
            .parse_value()?
            .ok_or_else(|| self.syntax_here("indirect object has no body"))?;
        let value = if let Value::Dictionary(dict) = value {
            if self.peek_keyword(b"stream") {
                self.tokenizer.next_token()?;
                let bytes = self.read_stream_payload(&dict)?;
                self.expect_keyword(b"endstream")?;
                self.expect_keyword(b"endobj")?;
                Value::Stream { dict, bytes }
            } else {
                self.expect_keyword(b"endobj")?;
                Value::Dictionary(dict)
            }
        } else {
            self.expect_keyword(b"endobj")?;
            value
        };
        Ok(Some((oid, gen, value)))
    }

    fn parse_array_body(&mut self) -> Result<Value> {
        let mut items = Vec::new();
        loop {
            match self.tokenizer.peek()? {
                None => return Err(self.syntax_here("unterminated array")),
                Some(Token {
                    kind: TokenKind::ArrayClose,
                    ..
                }) => {
                    self.tokenizer.next_token()?;
                    break;
                }
                Some(_) => {
                    items.push(
                        self.parse_value()?
                            .ok_or_else(|| self.syntax_here("unterminated array"))?,
                    );
                }
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_dict_body(&mut self) -> Result<Value> {
        let mut entries: Vec<(Value, Value)> = Vec::new();
        loop {
            match self.tokenizer.peek()? {
                None => return Err(self.syntax_here("unterminated dict")),
                Some(Token {
                    kind: TokenKind::DictClose,
                    ..
                }) => {
                    self.tokenizer.next_token()?;
                    break;
                }
                Some(Token {
                    kind: TokenKind::Name(raw),
                    ..
                }) => {
                    self.tokenizer.next_token()?;
                    let key = Value::Name(decode_name(&raw));
                    let value = self
                        .parse_value()?
                        .ok_or_else(|| self.syntax_here("dict value missing"))?;
                    entries.push((key, value));
                }
                Some(token) => {
                    return Err(Error::syntax(token.position, "dict key must be a name"));
                }
            }
        }
        Ok(Value::Dictionary(entries))
    }

    /// Lookahead: if the next two tokens are `<int> <'R'>`, this is a
    /// Reference; otherwise the integer stands alone.
    fn maybe_reference(&mut self, oid: i64) -> Result<Value> {
        let save = self.tokenizer.clone();
        let first = self.tokenizer.next_token()?;
        let second = self.tokenizer.next_token()?;
        if let (
            Some(Token {
                kind: TokenKind::Integer(gen),
                ..
            }),
            Some(Token {
                kind: TokenKind::Keyword(kw),
                ..
            }),
        ) = (&first, &second)
        {
            if kw.as_slice() == b"R" {
                return Ok(Value::Reference { oid, gen: *gen });
            }
        }
        self.tokenizer = save;
        Ok(Value::Integer(oid))
    }

    fn next_integer(&mut self) -> Result<Option<i64>> {
        match self.tokenizer.next_token()? {
            Some(Token {
                kind: TokenKind::Integer(value),
                ..
            }) => Ok(Some(value)),
            _ => Ok(None),
        }
    }

    /// The stream payload: skip the single EOL after `stream`, prefer the
    /// declared `/Length` when it self-validates (the bytes after it are
    /// pure EOL), and otherwise scan to `endstream`. Strips exactly one
    /// EOL before `endstream` — never more, or a payload whose final byte
    /// looks like an EOL loses a real byte (this corrupted AES ciphertext
    /// whose last byte was 0x0D).
    fn read_stream_payload(&mut self, dict: &[(Value, Value)]) -> Result<Vec<u8>> {
        let input = self.tokenizer.input();
        let mut cursor = self.tokenizer.pos();
        // Skip one EOL after the `stream` keyword.
        match input.get(cursor) {
            Some(b'\r') => {
                cursor += 1;
                if input.get(cursor) == Some(&b'\n') {
                    cursor += 1;
                }
            }
            Some(b'\n') => cursor += 1,
            _ => {}
        }
        let start = cursor;
        let (raw, keyword_position) = scan_to_endstream(input, start)?;
        // The stored payload is followed by at most one EOL before
        // "endstream"; only when the declared length contradicts the
        // available span does the scan result stand.
        let payload = match declared_length(dict) {
            Some(length) if length <= raw.len() => match raw.get(length..) {
                Some(tail) if is_pure_eol(tail) => raw[..length].to_vec(),
                _ => strip_one_eol(raw),
            },
            _ => strip_one_eol(raw),
        };
        // Reposition the tokenizer at the `endstream` keyword.
        self.tokenizer = Tokenizer::at(input, keyword_position);
        Ok(payload)
    }

    fn expect_keyword(&mut self, keyword: &[u8]) -> Result<()> {
        match self.tokenizer.next_token()? {
            Some(Token {
                kind: TokenKind::Keyword(raw),
                position,
            }) => {
                if raw.as_slice() == keyword {
                    Ok(())
                } else {
                    Err(Error::syntax(
                        position,
                        format!(
                            "expected keyword {}, got {}",
                            String::from_utf8_lossy(keyword),
                            String::from_utf8_lossy(&raw)
                        ),
                    ))
                }
            }
            Some(Token { position, .. }) => Err(Error::syntax(
                position,
                format!("expected keyword {}", String::from_utf8_lossy(keyword)),
            )),
            None => Err(self.syntax_here(&format!(
                "expected keyword {}",
                String::from_utf8_lossy(keyword)
            ))),
        }
    }

    fn peek_keyword(&mut self, keyword: &[u8]) -> bool {
        let save = self.tokenizer.clone();
        let found = matches!(
            self.tokenizer.next_token(),
            Ok(Some(Token { kind: TokenKind::Keyword(raw), .. })) if raw.as_slice() == keyword
        );
        self.tokenizer = save;
        found
    }

    fn syntax_here(&self, message: &str) -> Error {
        Error::syntax(self.tokenizer.pos(), message)
    }
}

/// Scan forward for `endstream` and return the raw bytes before it
/// (EOL still attached), plus the keyword position. Without an
/// `endstream` marker the Ruby fallback yields an empty payload.
fn scan_to_endstream(input: &[u8], start: usize) -> Result<(Vec<u8>, usize)> {
    let Some(relative) = find_subslice(&input[start..], b"endstream") else {
        return Ok((Vec::new(), start));
    };
    Ok((input[start..start + relative].to_vec(), start + relative))
}

/// The bytes between the payload end and `endstream` are pure EOL when
/// they are empty, `\n`, `\r`, or `\r\n` — mirroring the Ruby regex
/// `\A(\r\n|\n|\r)?\z` over `content.byteslice(length, 2)`.
fn is_pure_eol(tail: &[u8]) -> bool {
    matches!(tail, [] | [b'\n'] | [b'\r'] | [b'\r', b'\n'])
}

/// Strip exactly one EOL (`\r\n`, `\n`, or `\r`) from the tail.
fn strip_one_eol(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.ends_with(b"\r\n") {
        bytes.truncate(bytes.len() - 2);
    } else if bytes.ends_with(b"\n") || bytes.ends_with(b"\r") {
        bytes.truncate(bytes.len() - 1);
    }
    bytes
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The declared `/Length`, when it is a direct integer. A referenced
/// `/Length` needs the document for resolution and is a follow-up slice.
fn declared_length(dict: &[(Value, Value)]) -> Option<usize> {
    dict.iter()
        .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Length"))
        .and_then(|(_, value)| match value {
            Value::Integer(length) if *length >= 0 => Some(*length as usize),
            _ => None,
        })
}

/// `#xx` sequences decode; an invalid sequence stays a literal `#`. This
/// mirrors `Pdfrb::Model::Cos::NameEncoding.decode`, applied after the
/// tokenizer's own decode, exactly as the Ruby parser does.
fn decode_name(raw: &[u8]) -> Vec<u8> {
    let raw = raw.strip_prefix(b"/").unwrap_or(raw);
    let mut out = Vec::with_capacity(raw.len());
    let mut index = 0usize;
    while index < raw.len() {
        if raw[index] == b'#' {
            match raw.get(index + 1..index + 3) {
                Some(hex) if hex.iter().all(|b| hex_value(*b).is_some()) => {
                    let hi = hex_value(hex[0]).unwrap();
                    let lo = hex_value(hex[1]).unwrap();
                    out.push(hi * 16 + lo);
                    index += 3;
                }
                _ => {
                    out.push(b'#');
                    index += 1;
                }
            }
        } else {
            out.push(raw[index]);
            index += 1;
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(input: &str) -> Value {
        Parser::new(Tokenizer::new(input.as_bytes()))
            .parse_value()
            .unwrap()
            .unwrap()
    }

    #[test]
    fn scalars_parse() {
        assert_eq!(one("42"), Value::Integer(42));
        assert_eq!(one("-3.5"), Value::Real(-3.5));
        assert_eq!(one("/Name"), Value::Name(b"Name".to_vec()));
        assert_eq!(one("(bytes)"), Value::string(b"bytes".to_vec()));
        assert_eq!(one("<FF00>"), Value::hex_string(b"\xFF\x00".to_vec()));
        assert_eq!(one("true"), Value::Boolean(true));
        assert_eq!(one("null"), Value::Null);
    }

    #[test]
    fn references_parse_with_lookahead() {
        assert_eq!(one("12 0 R"), Value::Reference { oid: 12, gen: 0 });
        // Not a reference: the second integer is not followed by R.
        assert_eq!(one("12 0 4"), Value::Integer(12));
    }

    #[test]
    fn arrays_and_dicts_parse_recursively() {
        let value = one("[1 2 (three) /Four 5 0 R]");
        assert_eq!(
            value,
            Value::Array(vec![
                Value::Integer(1),
                Value::Integer(2),
                Value::string(b"three".to_vec()),
                Value::Name(b"Four".to_vec()),
                Value::Reference { oid: 5, gen: 0 },
            ])
        );
        let value = one("<< /Type /Catalog /Pages 2 0 R >>");
        assert_eq!(
            value,
            Value::Dictionary(vec![
                (
                    Value::Name(b"Type".to_vec()),
                    Value::Name(b"Catalog".to_vec())
                ),
                (
                    Value::Name(b"Pages".to_vec()),
                    Value::Reference { oid: 2, gen: 0 }
                ),
            ])
        );
    }

    #[test]
    fn unterminated_structures_are_syntax_errors() {
        let mut parser = Parser::new(Tokenizer::new(b"[1 2"));
        assert!(matches!(parser.parse_value(), Err(Error::Syntax { .. })));
        let mut parser = Parser::new(Tokenizer::new(b"<< /A 1"));
        assert!(matches!(parser.parse_value(), Err(Error::Syntax { .. })));
    }

    #[test]
    fn non_name_dict_keys_are_syntax_errors() {
        let mut parser = Parser::new(Tokenizer::new(b"<< 1 2 >>"));
        assert!(matches!(parser.parse_value(), Err(Error::Syntax { .. })));
    }

    #[test]
    fn indirect_objects_parse_with_streams() {
        let input = b"1 0 obj\n<< /Length 5 >>\nstream\nhello\nendstream\nendobj\n";
        let mut parser = Parser::new(Tokenizer::new(input));
        let (oid, gen, value) = parser.parse_indirect_object().unwrap().unwrap();
        assert_eq!((oid, gen), (1, 0));
        match value {
            Value::Stream { dict, bytes } => {
                assert_eq!(bytes, b"hello".to_vec());
                assert!(matches!(
                    &dict[..],
                    [(Value::Name(name), Value::Integer(5))] if name == b"Length"
                ));
            }
            other => panic!("expected stream, got {other:?}"),
        }
    }

    #[test]
    fn stream_payload_honours_a_self_validating_length() {
        // The payload ends with 0x0D and the EOL before endstream is the
        // \n: without the /Length rule, the trailing EOL-strip would eat
        // a real data byte (this corrupted AES ciphertext).
        let input = b"1 0 obj\n<< /Length 2 >>\nstream\na\r\nendstream\nendobj\n";
        let mut parser = Parser::new(Tokenizer::new(input));
        let (_, _, value) = parser.parse_indirect_object().unwrap().unwrap();
        match value {
            Value::Stream { bytes, .. } => assert_eq!(bytes, b"a\r".to_vec()),
            other => panic!("expected stream, got {other:?}"),
        }
    }

    #[test]
    fn a_contradictory_length_falls_back_to_the_scan() {
        let input = b"1 0 obj\n<< /Length 2 >>\nstream\na\rbad\nendstream\nendobj\n";
        let mut parser = Parser::new(Tokenizer::new(input));
        let (_, _, value) = parser.parse_indirect_object().unwrap().unwrap();
        match value {
            Value::Stream { bytes, .. } => assert_eq!(bytes, b"a\rbad".to_vec()),
            other => panic!("expected stream, got {other:?}"),
        }
    }

    #[test]
    fn stream_payload_scans_to_endstream_without_a_length() {
        let input = b"1 0 obj\n<< >>\nstream\nraw (bytes) >> lookalike\nendstream\nendobj\n";
        let mut parser = Parser::new(Tokenizer::new(input));
        let (_, _, value) = parser.parse_indirect_object().unwrap().unwrap();
        match value {
            Value::Stream { bytes, .. } => {
                assert_eq!(bytes, b"raw (bytes) >> lookalike".to_vec())
            }
            other => panic!("expected stream, got {other:?}"),
        }
    }
}
