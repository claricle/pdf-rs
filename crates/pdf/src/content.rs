//! Content streams: the page-description operator language parsed into
//! `(operator, operands)` invocations.
//!
//! Mirrors `Pdfrb::Content::Parser`. Operands use the same PDF object syntax
//! as COS values (numbers, names, strings, arrays, dictionaries, booleans,
//! null); a keyword token closes the operand list and names the operator.
//! The `BI ... ID <bytes> EI` inline-image sequence is read as a single
//! [`ContentItem::InlineImage`] rather than as discrete tokens.

use crate::error::{Error, Result};
use crate::model::Value;
use crate::source::tokenizer::{TokenKind, Tokenizer, WHITESPACE};

/// Nested arrays/dictionaries share one limit, as in the COS parser.
const MAX_NESTING_DEPTH: usize = 64;

/// One content-stream operator invocation: the operator name plus the
/// operands that preceded it.
#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    /// The operator keyword, e.g. `b"Tj"`, `b"f*"`, `b"'"`.
    pub operator: Vec<u8>,
    /// The operands, in source order.
    pub operands: Vec<Value>,
    /// The byte offset of the operator keyword in the content stream.
    pub position: usize,
}

/// The header entries and raw payload of one `BI ... ID ... EI` inline image.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineImage {
    /// The header entries with the standard abbreviated keys expanded
    /// (s8.9.7 Table 89), in source order.
    pub header: Vec<(Vec<u8>, Value)>,
    /// The raw image payload between `ID` and `EI`.
    pub data: Vec<u8>,
}

/// One element of a content stream: an operator invocation or an inline image.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentItem {
    Operator(Operation),
    InlineImage(InlineImage),
}

impl ContentItem {
    /// The operator name, when this item is an operator invocation.
    pub fn operator(&self) -> Option<&[u8]> {
        match self {
            ContentItem::Operator(operation) => Some(&operation.operator),
            ContentItem::InlineImage(_) => None,
        }
    }
}

/// Parse a content stream into operator invocations and inline images.
///
/// # Errors
///
/// Returns the tokenizer's lex error for ill-formed strings/hex strings, or
/// a syntax error for malformed operand containers.
pub fn parse_content(input: &[u8]) -> Result<Vec<ContentItem>> {
    let mut tokenizer = Tokenizer::new(input);
    let mut items = Vec::new();
    let mut operands: Vec<Value> = Vec::new();

    while let Some(token) = tokenizer.next_token()? {
        match token.kind {
            TokenKind::Keyword(keyword) if keyword == b"BI" => {
                let inline = parse_inline_image(&mut tokenizer)?;
                items.push(ContentItem::InlineImage(inline));
                // An inline image is a complete operator; any operands that
                // preceded BI do not belong to the next invocation.
                operands.clear();
            }
            TokenKind::Keyword(operator) => {
                items.push(ContentItem::Operator(Operation {
                    operator,
                    operands: std::mem::take(&mut operands),
                    position: token.position,
                }));
            }
            kind => {
                let value = value_from_token(kind, &mut tokenizer, token.position, 0)?;
                operands.push(value);
            }
        }
    }

    Ok(items)
}

fn value_from_token(
    kind: TokenKind,
    tokenizer: &mut Tokenizer<'_>,
    position: usize,
    depth: usize,
) -> Result<Value> {
    Ok(match kind {
        TokenKind::True => Value::Boolean(true),
        TokenKind::False => Value::Boolean(false),
        TokenKind::Null => Value::Null,
        TokenKind::Integer(value) => Value::Integer(value),
        TokenKind::Real(value) => Value::Real(value),
        TokenKind::Name(raw) => Value::Name(raw),
        TokenKind::String(bytes) => Value::string(bytes),
        TokenKind::HexString(bytes) => Value::hex_string(bytes),
        TokenKind::ArrayOpen => {
            if depth >= MAX_NESTING_DEPTH {
                return Err(Error::syntax(position, "maximum nesting depth exceeded"));
            }
            let mut items = Vec::new();
            loop {
                let Some(token) = tokenizer.next_token()? else {
                    return Err(Error::syntax(
                        position,
                        "unterminated array in content stream",
                    ));
                };
                if token.kind == TokenKind::ArrayClose {
                    break;
                }
                let value = value_from_token(token.kind, tokenizer, token.position, depth + 1)?;
                items.push(value);
            }
            Value::Array(items)
        }
        TokenKind::DictOpen => {
            if depth >= MAX_NESTING_DEPTH {
                return Err(Error::syntax(position, "maximum nesting depth exceeded"));
            }
            let mut entries = Vec::new();
            loop {
                let Some(key_token) = tokenizer.next_token()? else {
                    return Err(Error::syntax(
                        position,
                        "unterminated dict in content stream",
                    ));
                };
                if key_token.kind == TokenKind::DictClose {
                    break;
                }
                let TokenKind::Name(key) = key_token.kind else {
                    return Err(Error::syntax(key_token.position, "dict key must be a name"));
                };
                let Some(value_token) = tokenizer.next_token()? else {
                    return Err(Error::syntax(key_token.position, "dict value missing"));
                };
                let value =
                    value_from_token(value_token.kind, tokenizer, value_token.position, depth + 1)?;
                entries.push((Value::Name(key), value));
            }
            Value::Dictionary(entries)
        }
        TokenKind::ArrayClose | TokenKind::DictClose => {
            return Err(Error::syntax(position, "unexpected closer"));
        }
        TokenKind::Keyword(keyword) => {
            return Err(Error::syntax(
                position,
                format!(
                    "unexpected keyword {} in operand position",
                    String::from_utf8_lossy(&keyword)
                ),
            ));
        }
    })
}

/// Inline-image abbreviation keys from ISO 32000-2 Table 89.
fn expand_inline_key(key: &[u8]) -> Vec<u8> {
    let expanded: &[u8] = match key {
        b"BPC" => b"BitsPerComponent",
        b"CS" => b"ColorSpace",
        b"D" => b"Decode",
        b"DP" => b"DecodeParms",
        b"F" => b"Filter",
        b"H" => b"Height",
        b"IM" => b"ImageMask",
        b"I" => b"Interpolate",
        b"W" => b"Width",
        _ => key,
    };
    expanded.to_vec()
}

fn parse_inline_image(tokenizer: &mut Tokenizer<'_>) -> Result<InlineImage> {
    let mut header = Vec::new();
    loop {
        let Some(token) = tokenizer.next_token()? else {
            return Err(Error::syntax(
                tokenizer.pos(),
                "unterminated inline image header",
            ));
        };
        match token.kind {
            TokenKind::Keyword(keyword) if keyword == b"ID" => break,
            TokenKind::Name(key) => {
                let Some(value_token) = tokenizer.next_token()? else {
                    return Err(Error::syntax(token.position, "inline image value missing"));
                };
                let value = value_from_token(value_token.kind, tokenizer, value_token.position, 0)?;
                header.push((expand_inline_key(&key), value));
            }
            _ => continue,
        }
    }

    // After the ID keyword exactly one whitespace byte separates the header
    // from the payload; the payload ends at whitespace followed by EI.
    let input = tokenizer.input();
    let mut start = tokenizer.pos();
    if input
        .get(start)
        .is_some_and(|byte| WHITESPACE.contains(byte))
    {
        start += 1;
    }
    let mut end = input.len();
    let mut next = input.len();
    let mut cursor = start;
    while cursor + 2 < input.len() {
        if WHITESPACE.contains(&input[cursor])
            && input[cursor + 1] == b'E'
            && input[cursor + 2] == b'I'
        {
            end = cursor;
            next = cursor + 3;
            break;
        }
        cursor += 1;
    }
    let data = input[start..end].to_vec();
    *tokenizer = Tokenizer::at(input, next);
    Ok(InlineImage { header, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operators(input: &str) -> Vec<Operation> {
        parse_content(input.as_bytes())
            .unwrap()
            .into_iter()
            .filter_map(|item| match item {
                ContentItem::Operator(operation) => Some(operation),
                ContentItem::InlineImage(_) => None,
            })
            .collect()
    }

    #[test]
    fn operators_group_their_preceding_operands() {
        let ops = operators("50 250 m 50 350 l S");
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0].operator, b"m");
        assert_eq!(
            ops[0].operands,
            vec![Value::Integer(50), Value::Integer(250)]
        );
        assert_eq!(ops[1].operator, b"l");
        assert_eq!(ops[2].operator, b"S");
        assert!(ops[2].operands.is_empty());
    }

    #[test]
    fn arrays_and_dictionaries_are_operands() {
        let ops = operators("[4 6] 0 d /F1 24 Tf /Caption <</MCID 0>> BDC");
        assert_eq!(ops.len(), 3);
        assert_eq!(
            ops[0].operands[0],
            Value::Array(vec![Value::Integer(4), Value::Integer(6)])
        );
        assert_eq!(ops[1].operands[0], Value::Name(b"F1".to_vec()));
        assert_eq!(ops[2].operands[0], Value::Name(b"Caption".to_vec()));
        assert!(matches!(ops[2].operands[1], Value::Dictionary(_)));
    }

    #[test]
    fn quote_operators_and_star_operators_stay_keywords() {
        let ops = operators("(a) ' (b) \" 0 f* W*");
        let names: Vec<String> = ops
            .iter()
            .map(|operation| String::from_utf8_lossy(&operation.operator).into_owned())
            .collect();
        assert_eq!(names, vec!["'", "\"", "f*", "W*"]);
    }

    #[test]
    fn comments_and_strings_do_not_leak_operators() {
        let ops = operators("% S in a comment\n(a S b) Tj");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].operator, b"Tj");
        assert_eq!(ops[0].operands[0], Value::string(b"a S b".to_vec()));
    }

    #[test]
    fn inline_images_are_single_items_with_expanded_keys() {
        let items = parse_content(b"q BI /W 2 /H 1 /CS /G /BPC 8 ID \x00\x40\x01 EI Q").unwrap();
        assert_eq!(items.len(), 3);
        let ContentItem::InlineImage(image) = &items[1] else {
            panic!("expected inline image");
        };
        assert_eq!(image.header[0].0, b"Width");
        assert_eq!(image.header[0].1, Value::Integer(2));
        assert_eq!(image.header[1].0, b"Height");
        assert_eq!(image.header[2].0, b"ColorSpace");
        assert_eq!(image.header[3].0, b"BitsPerComponent");
        assert_eq!(image.data, vec![0x00, 0x40, 0x01]);
        assert_eq!(items[2].operator(), Some(b"Q".as_slice()));
    }

    #[test]
    fn unterminated_containers_are_syntax_errors() {
        assert!(parse_content(b"[1 2").is_err());
        assert!(parse_content(b"<</A 1").is_err());
    }
}
