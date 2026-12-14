//! The byte-level PDF lexer (s7.2), a faithful port of
//! `Pdfrb::Source::Tokenizer`.
//!
//! States: between tokens, inside `(...)` with depth tracking and `\`
//! escapes, inside `<...>`, inside `%...` until end of line. The keyword
//! set per s7.2: `obj`, `endobj`, `stream`, `endstream`, `xref`,
//! `trailer`, `startxref`, plus `true`/`false`/`null`, which are emitted
//! as their own token kinds.

use crate::error::{Error, Result};

/// The whitespace bytes (NUL, HT, LF, FF, CR, SP) — public so stream
/// scanning can recognise the same set.
pub const WHITESPACE: &[u8] = b"\x00\t\n\x0c\r ";

/// The delimiter bytes `()<>[]{}/%`.
pub const DELIMITERS: &[u8] = b"()<>[]{}/%";

/// A token kind, mirroring the tokenizer's token types.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// `true`
    True,
    /// `false`
    False,
    /// `null`
    Null,
    /// An integer, with its raw text preserved.
    Integer(i64),
    /// A real number.
    Real(f64),
    /// A name, decoded from `#xx` escapes and without the leading slash.
    Name(Vec<u8>),
    /// A literal string `(...)`, with escapes decoded.
    String(Vec<u8>),
    /// A hexadecimal string `<...>`, decoded to bytes.
    HexString(Vec<u8>),
    /// The `[` array opener.
    ArrayOpen,
    /// The `]` array closer.
    ArrayClose,
    /// The `<<` dictionary opener.
    DictOpen,
    /// The `>>` dictionary closer.
    DictClose,
    /// Any other keyword: `R`, `obj`, `endobj`, `stream`, `endstream`,
    /// `xref`, `trailer`, `startxref`, and malformed number-ish text,
    /// which the Ruby tokenizer also emits as keywords.
    Keyword(Vec<u8>),
}

/// A token with the byte position it started at.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub position: usize,
}

/// A cursor over the input bytes that yields tokens, pull-based so the
/// parser can stream through arbitrarily large PDFs.
#[derive(Debug, Clone)]
pub struct Tokenizer<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Tokenizer<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        Self { input, pos: 0 }
    }

    /// A tokenizer positioned at `pos`.
    pub fn at(input: &'a [u8], pos: usize) -> Self {
        Self { input, pos }
    }

    /// The current byte position.
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// The whole input, for the parser's stream reading.
    pub fn input(&self) -> &'a [u8] {
        self.input
    }

    /// The next token without consuming it.
    pub fn peek(&mut self) -> Result<Option<Token>> {
        let save = self.clone();
        let token = self.next_token();
        self.clone_from(&save);
        token
    }

    /// Read one token, or `None` at end of input.
    pub fn next_token(&mut self) -> Result<Option<Token>> {
        self.skip_whitespace_and_comments();
        let Some(byte) = self.peek_byte() else {
            return Ok(None);
        };
        let start = self.pos;
        let kind = match byte {
            b'(' => self.read_string(start)?,
            b'<' if self.peek_at(1) == Some(b'<') => {
                self.advance_two();
                TokenKind::DictOpen
            }
            b'<' => self.read_hex_string(start)?,
            b'>' if self.peek_at(1) == Some(b'>') => {
                self.advance_two();
                TokenKind::DictClose
            }
            b'>' => {
                return Err(Error::lex(start, "lone '>'"));
            }
            b'[' => {
                self.advance();
                TokenKind::ArrayOpen
            }
            b']' => {
                self.advance();
                TokenKind::ArrayClose
            }
            b'/' => self.read_name(start)?,
            b'+' | b'-' | b'.' | b'0'..=b'9' => self.read_number_or_keyword(start),
            _ => self.read_keyword(start),
        };
        Ok(Some(Token {
            kind,
            position: start,
        }))
    }

    fn peek_byte(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.input.get(self.pos + offset).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let byte = self.peek_byte()?;
        self.pos += 1;
        Some(byte)
    }

    fn advance_two(&mut self) {
        self.pos += 2;
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            match self.peek_byte() {
                Some(byte) if WHITESPACE.contains(&byte) => {
                    self.pos += 1;
                }
                // A comment runs to the newline; the newline itself is
                // consumed. A carriage return does not terminate it,
                // mirroring the Ruby tokenizer.
                Some(b'%') => {
                    while let Some(byte) = self.peek_byte() {
                        self.pos += 1;
                        if byte == b'\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn read_string(&mut self, start: usize) -> Result<TokenKind> {
        self.advance(); // consume (
        let mut depth = 1usize;
        let mut bytes = Vec::new();
        while let Some(byte) = self.advance() {
            match byte {
                b'\\' => {
                    if let Some(escaped) = self.read_string_escape() {
                        bytes.push(escaped);
                    }
                }
                b'(' => {
                    depth += 1;
                    bytes.push(byte);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(TokenKind::String(bytes));
                    }
                    bytes.push(byte);
                }
                other => bytes.push(other),
            }
        }
        Err(Error::lex(start, "unterminated string"))
    }

    /// Read one escape sequence after the backslash. Returns `None` for a
    /// line continuation, which emits no byte.
    fn read_string_escape(&mut self) -> Option<u8> {
        let byte = self.advance()?;
        match byte {
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'b' => Some(0x08),
            b'f' => Some(0x0C),
            b'(' => Some(b'('),
            b')' => Some(b')'),
            b'\\' => Some(b'\\'),
            b'0'..=b'7' => {
                let mut digits = vec![byte];
                for _ in 0..2 {
                    match self.peek_byte() {
                        Some(next @ b'0'..=b'7') => {
                            digits.push(next);
                            self.pos += 1;
                        }
                        _ => break,
                    }
                }
                let mut value = 0u32;
                for digit in &digits {
                    value = value * 8 + u32::from(digit - b'0');
                }
                Some((value & 0xFF) as u8)
            }
            // Line continuation: CRLF, LF, or CR; no byte emitted.
            b'\r' => {
                if self.peek_byte() == Some(b'\n') {
                    self.pos += 1;
                }
                None
            }
            b'\n' => None,
            other => Some(other),
        }
    }

    fn read_hex_string(&mut self, start: usize) -> Result<TokenKind> {
        self.advance(); // consume <
        let mut bytes = Vec::new();
        let mut high: Option<u8> = None;
        while let Some(byte) = self.advance() {
            if byte == b'>' {
                if let Some(high) = high {
                    bytes.push(high * 16);
                }
                return Ok(TokenKind::HexString(bytes));
            }
            if WHITESPACE.contains(&byte) {
                continue;
            }
            let Some(nibble) = hex_value(byte) else {
                return Err(Error::lex(
                    self.pos.saturating_sub(1),
                    format!("bad hex digit {}", byte as char),
                ));
            };
            match high {
                None => high = Some(nibble),
                Some(value) => {
                    bytes.push(value * 16 + nibble);
                    high = None;
                }
            }
        }
        Err(Error::lex(start, "unterminated hex string"))
    }

    fn read_name(&mut self, _start: usize) -> Result<TokenKind> {
        self.advance(); // consume /
        let mut bytes = Vec::new();
        while let Some(byte) = self.peek_byte() {
            if WHITESPACE.contains(&byte) || DELIMITERS.contains(&byte) {
                break;
            }
            self.pos += 1;
            if byte == b'#' {
                match (self.peek_at(0), self.peek_at(1)) {
                    (Some(hi), Some(lo)) if hex_value(hi).is_some() && hex_value(lo).is_some() => {
                        self.pos += 2;
                        bytes.push(hex_value(hi).unwrap() * 16 + hex_value(lo).unwrap());
                    }
                    _ => bytes.push(b'#'),
                }
            } else {
                bytes.push(byte);
            }
        }
        Ok(TokenKind::Name(bytes))
    }

    fn read_number_or_keyword(&mut self, _start: usize) -> TokenKind {
        let raw = self.read_until_delimiter();
        match classify_number(&raw) {
            NumberClass::Integer(value) => TokenKind::Integer(value),
            NumberClass::Real(value) => TokenKind::Real(value),
            NumberClass::Keyword => self.classify_keyword(raw),
        }
    }

    fn read_keyword(&mut self, _start: usize) -> TokenKind {
        let raw = self.read_until_delimiter();
        self.classify_keyword(raw)
    }

    fn read_until_delimiter(&mut self) -> Vec<u8> {
        let start = self.pos;
        while let Some(byte) = self.peek_byte() {
            if WHITESPACE.contains(&byte) || DELIMITERS.contains(&byte) {
                break;
            }
            self.pos += 1;
        }
        self.input[start..self.pos].to_vec()
    }

    fn classify_keyword(&self, raw: Vec<u8>) -> TokenKind {
        match raw.as_slice() {
            b"true" => TokenKind::True,
            b"false" => TokenKind::False,
            b"null" => TokenKind::Null,
            _ => TokenKind::Keyword(raw),
        }
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Mirror of the Ruby tokenizer's `emit_number_or_keyword`: an integer
/// matches `\A[-+]?\d+\z`; a real matches the real grammar and must
/// contain `.` or an exponent; anything else is a keyword.
fn classify_number(raw: &[u8]) -> NumberClass {
    let text = match std::str::from_utf8(raw) {
        Ok(text) => text,
        Err(_) => return NumberClass::Keyword,
    };
    if is_integer_text(text) {
        if let Ok(value) = text.parse::<i64>() {
            return NumberClass::Integer(value);
        }
        return NumberClass::Keyword;
    }
    if is_real_text(text) && (text.contains('.') || text.contains(['e', 'E'])) {
        if let Ok(value) = text.parse::<f64>() {
            return NumberClass::Real(value);
        }
    }
    NumberClass::Keyword
}

enum NumberClass {
    Integer(i64),
    Real(f64),
    Keyword,
}

fn is_integer_text(text: &str) -> bool {
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

fn is_real_text(text: &str) -> bool {
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (body, None),
    };
    if let Some(exponent) = exponent {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if exponent.is_empty() || !exponent.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    // Mirrors the Ruby alternatives \d*\.\d+ | \d+\.?\d*: digits and at
    // most one dot, not both sides empty.
    let mantissa_valid = !mantissa.is_empty()
        && mantissa.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && mantissa.bytes().filter(|b| *b == b'.').count() <= 1;
    mantissa_valid && (mantissa.contains('.') || exponent.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(input: &str) -> Vec<TokenKind> {
        let mut tokenizer = Tokenizer::new(input.as_bytes());
        let mut tokens = Vec::new();
        while let Some(token) = tokenizer.next_token().unwrap() {
            tokens.push(token.kind);
        }
        tokens
    }

    #[test]
    fn integers_and_reals_are_distinct() {
        assert_eq!(
            kinds("42 -7 +3 2.25 -.5 4. .5 1e5"),
            vec![
                TokenKind::Integer(42),
                TokenKind::Integer(-7),
                TokenKind::Integer(3),
                TokenKind::Real(2.25),
                TokenKind::Real(-0.5),
                TokenKind::Real(4.0),
                TokenKind::Real(0.5),
                TokenKind::Real(100000.0),
            ]
        );
    }

    #[test]
    fn malformed_number_text_becomes_a_keyword() {
        assert_eq!(
            kinds("1.2.3 --4 - 1..2"),
            vec![
                TokenKind::Keyword(b"1.2.3".to_vec()),
                TokenKind::Keyword(b"--4".to_vec()),
                TokenKind::Keyword(b"-".to_vec()),
                TokenKind::Keyword(b"1..2".to_vec()),
            ]
        );
    }

    #[test]
    fn boolean_and_null_are_typed() {
        assert_eq!(
            kinds("true false null"),
            vec![TokenKind::True, TokenKind::False, TokenKind::Null,]
        );
    }

    #[test]
    fn names_decode_hash_escapes() {
        assert_eq!(
            kinds("/Type /A#20B"),
            vec![
                TokenKind::Name(b"Type".to_vec()),
                TokenKind::Name(b"A B".to_vec()),
            ]
        );
    }

    #[test]
    fn an_invalid_hash_sequence_stays_a_literal_hash() {
        assert_eq!(kinds("/A#zB"), vec![TokenKind::Name(b"A#zB".to_vec())]);
    }

    #[test]
    fn literal_strings_handle_nesting_and_escapes() {
        assert_eq!(
            kinds("(a (nested) b)"),
            vec![TokenKind::String(b"a (nested) b".to_vec())]
        );
        assert_eq!(
            kinds("(line\\nbreak \\050 \\777)"),
            vec![TokenKind::String(b"line\nbreak ( \xff".to_vec())]
        );
    }

    #[test]
    fn line_continuations_emit_nothing() {
        assert_eq!(
            kinds("(a\\\nb\\\r\nc)"),
            vec![TokenKind::String(b"abc".to_vec())]
        );
    }

    #[test]
    fn hex_strings_pad_odd_digit_counts() {
        assert_eq!(
            kinds("<48656C6C6F> <414> <4 1>"),
            vec![
                TokenKind::HexString(b"Hello".to_vec()),
                TokenKind::HexString(b"A@".to_vec()),
                TokenKind::HexString(b"A".to_vec()),
            ]
        );
    }

    #[test]
    fn comments_run_to_the_newline() {
        assert_eq!(
            kinds("% comment line\n1 2"),
            vec![TokenKind::Integer(1), TokenKind::Integer(2),]
        );
    }

    #[test]
    fn dictionary_delimiters_are_tokens() {
        assert_eq!(
            kinds("<< /Length 10 >>"),
            vec![
                TokenKind::DictOpen,
                TokenKind::Name(b"Length".to_vec()),
                TokenKind::Integer(10),
                TokenKind::DictClose,
            ]
        );
    }

    #[test]
    fn unterminated_strings_are_lex_errors() {
        let mut tokenizer = Tokenizer::new(b"(unclosed");
        assert!(matches!(tokenizer.next_token(), Err(Error::Lex { .. })));
    }

    #[test]
    fn a_lone_close_angle_is_a_lex_error() {
        let mut tokenizer = Tokenizer::new(b">");
        assert!(matches!(tokenizer.next_token(), Err(Error::Lex { .. })));
    }

    #[test]
    fn keyword_bytes_are_preserved() {
        assert_eq!(
            kinds("obj endobj stream endstream xref trailer startxref R"),
            vec![
                TokenKind::Keyword(b"obj".to_vec()),
                TokenKind::Keyword(b"endobj".to_vec()),
                TokenKind::Keyword(b"stream".to_vec()),
                TokenKind::Keyword(b"endstream".to_vec()),
                TokenKind::Keyword(b"xref".to_vec()),
                TokenKind::Keyword(b"trailer".to_vec()),
                TokenKind::Keyword(b"startxref".to_vec()),
                TokenKind::Keyword(b"R".to_vec()),
            ]
        );
    }
}
