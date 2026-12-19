//! The Arlington predicate mini-DSL (the `fn:` cells of the TSVs):
//! lexer, parser and evaluator, ported from
//! `Pdfrb::Arlington::Predicate`.
//!
//! A predicate is a small expression such as
//! `fn:IsRequired(@Foo==Bar && fn:SinceVersion(2.0))`; the evaluator
//! runs it against a [`Context`] holding the current COS dictionary, the
//! document's PDF version and the `parent` / `trailer` dictionaries.

use crate::error::{Error, Result};
use crate::model::Value;

// ---------------------------------------------------------------------------
// PdfVersion
// ---------------------------------------------------------------------------

/// A PDF version number, ordered by (major, minor) (1.0 ... 1.7, 2.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PdfVersion {
    pub major: u32,
    pub minor: u32,
}

impl PdfVersion {
    /// The latest version (2.0).
    pub const LATEST: PdfVersion = PdfVersion { major: 2, minor: 0 };

    pub const fn new(major: u32, minor: u32) -> Self {
        Self { major, minor }
    }

    /// Parse a bare version `"1.7"`.
    pub fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.trim().split_once('.')?;
        Some(Self {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
        })
    }

    /// Parse an Arlington TSV version cell: a bare `1.7`, or one of the
    /// predicate-wrapped forms (`fn:Extension(name, 1.7)`,
    /// `fn:Extension(name)`, `fn:Eval(...)`, `fn:SinceVersion(...)`,
    /// `fn:IsPDFVersion(...)`); the predicate forms mean 2.0, as in pdfrb.
    pub fn from_tsv_cell(cell: &str) -> Option<Self> {
        let text = cell.trim();
        if text.is_empty() {
            return None;
        }
        if let Some(version) = Self::parse(text) {
            return Some(version);
        }
        if let Some(rest) = text
            .strip_prefix("fn:Extension(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            if let Some((_, version)) = rest.split_once(',') {
                return Self::parse(version);
            }
            return Some(Self::LATEST);
        }
        if text.starts_with("fn:Eval(")
            || text.starts_with("fn:SinceVersion(")
            || text.starts_with("fn:IsPDFVersion(")
        {
            return Some(Self::LATEST);
        }
        None
    }
}

impl std::fmt::Display for PdfVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

/// A binary operator of the predicate grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
}

/// One token of the predicate language.
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    /// `fn:Name`
    FnCall(String),
    /// `@Key`
    AtKey(String),
    /// `a::b::c`
    Path(Vec<String>),
    /// a numeric literal text
    Number(String),
    /// a `'quoted'` string
    Str(String),
    /// the body of a `[...]` array literal
    Array(String),
    /// a bare name
    Name(String),
    Op(Op),
    LogicAnd,
    LogicOr,
    LParen,
    RParen,
    Comma,
    UnaryNot,
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn is_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == ':'
}

fn is_number_char(ch: char) -> bool {
    ch.is_ascii_digit() || matches!(ch, 'e' | 'E' | '.' | '+' | '-')
}

fn two_char_op(chars: &[char], pos: usize) -> Option<Token> {
    let first = *chars.get(pos)?;
    let second = *chars.get(pos + 1)?;
    match (first, second) {
        ('=', '=') => Some(Token::Op(Op::Eq)),
        ('!', '=') => Some(Token::Op(Op::Ne)),
        ('<', '=') => Some(Token::Op(Op::Le)),
        ('>', '=') => Some(Token::Op(Op::Ge)),
        ('&', '&') => Some(Token::LogicAnd),
        ('|', '|') => Some(Token::LogicOr),
        _ => None,
    }
}

/// Tokenise a predicate expression.
pub fn tokenize(source: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut pos = 0usize;
    while pos < chars.len() {
        let ch = chars[pos];
        if ch.is_whitespace() {
            pos += 1;
        } else if chars[pos..].starts_with(&['f', 'n', ':'])
            && chars.get(pos + 3).is_some_and(|c| c.is_ascii_uppercase())
        {
            pos += 3;
            let mut name = String::new();
            while pos < chars.len() && is_ident_char(chars[pos]) {
                name.push(chars[pos]);
                pos += 1;
            }
            tokens.push(Token::FnCall(format!("fn:{name}")));
        } else if ch == '@' {
            pos += 1;
            let mut name = String::new();
            while pos < chars.len() && is_ident_char(chars[pos]) {
                name.push(chars[pos]);
                pos += 1;
            }
            tokens.push(Token::AtKey(name));
        } else if ch.is_ascii_digit() {
            let mut number = String::new();
            while pos < chars.len() && is_number_char(chars[pos]) {
                number.push(chars[pos]);
                pos += 1;
            }
            tokens.push(Token::Number(number));
        } else if ch == '\'' {
            pos += 1;
            let mut body = String::new();
            while pos < chars.len() && chars[pos] != '\'' {
                body.push(chars[pos]);
                pos += 1;
            }
            pos += 1;
            tokens.push(Token::Str(body));
        } else if ch == '[' {
            pos += 1;
            let mut depth = 1usize;
            let mut body = String::new();
            while pos < chars.len() && depth > 0 {
                let c = chars[pos];
                pos += 1;
                if c == '[' {
                    depth += 1;
                    body.push(c);
                } else if c == ']' {
                    depth -= 1;
                    if depth > 0 {
                        body.push(c);
                    }
                } else {
                    body.push(c);
                }
            }
            tokens.push(Token::Array(body.trim().to_string()));
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let mut name = String::new();
            while pos < chars.len() && is_name_char(chars[pos]) {
                name.push(chars[pos]);
                pos += 1;
            }
            if name.contains("::") {
                tokens.push(Token::Path(name.split("::").map(str::to_string).collect()));
            } else {
                tokens.push(Token::Name(name));
            }
        } else if let Some(token) = two_char_op(&chars, pos) {
            pos += 2;
            tokens.push(token);
        } else {
            pos += 1;
            let token = match ch {
                '(' => Token::LParen,
                ')' => Token::RParen,
                ',' => Token::Comma,
                '<' => Token::Op(Op::Lt),
                '>' => Token::Op(Op::Gt),
                '!' => Token::UnaryNot,
                '+' => Token::Op(Op::Plus),
                '-' => Token::Op(Op::Minus),
                '*' => Token::Op(Op::Star),
                '/' => Token::Op(Op::Slash),
                '%' => Token::Op(Op::Percent),
                '=' => Token::Op(Op::Eq),
                other => {
                    return Err(Error::Lex {
                        position: pos - 1,
                        message: format!("predicate lexer: unexpected character {other:?}"),
                    })
                }
            };
            tokens.push(token);
        }
    }
    Ok(tokens)
}

// ---------------------------------------------------------------------------
// AST and parser
// ---------------------------------------------------------------------------

/// A literal value: a number, a version, or a name / string.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Integer(i64),
    Number(f64),
    Version(PdfVersion),
    Text(String),
}

/// One predicate expression node.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    FunctionCall {
        name: String,
        args: Vec<Node>,
    },
    AtKey(String),
    Path(Vec<String>),
    Literal(Literal),
    ArrayLit(Vec<Node>),
    BinOp {
        op: Op,
        left: Box<Node>,
        right: Box<Node>,
    },
    UnaryNot(Box<Node>),
    LogicalOp {
        and: bool,
        left: Box<Node>,
        right: Box<Node>,
    },
}

/// Parse a predicate expression source into its AST (`None` for an empty
/// source).
pub fn parse(source: &str) -> Result<Option<Node>> {
    let tokens = tokenize(source)?;
    if tokens.is_empty() {
        return Ok(None);
    }
    let mut parser = Parser { tokens, pos: 0 };
    let node = parser.parse_expr()?;
    if !parser.eof() {
        return Err(Error::Syntax {
            position: parser.pos,
            message: "predicate: trailing tokens".into(),
        });
    }
    Ok(Some(node))
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.pos).cloned()
    }

    fn advance(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn expect(&mut self, wanted: Token) -> Result<()> {
        match self.advance() {
            Some(token) if token == wanted => Ok(()),
            other => Err(Error::Syntax {
                position: self.pos,
                message: format!("predicate: expected {wanted:?}, got {other:?}"),
            }),
        }
    }

    fn parse_expr(&mut self) -> Result<Node> {
        match self.peek() {
            Some(Token::LParen) => self.parse_group(),
            Some(Token::FnCall(_)) => {
                let call = self.parse_fn_call()?;
                self.parse_logical_continuation(call)
            }
            Some(Token::LogicAnd) | Some(Token::LogicOr) => {
                let primary = self.parse_primary()?;
                self.parse_logical_continuation(primary)
            }
            _ => {
                let comparison = self.parse_comparison()?;
                self.parse_logical_continuation(comparison)
            }
        }
    }

    fn parse_group(&mut self) -> Result<Node> {
        self.expect(Token::LParen)?;
        let node = self.parse_expr()?;
        self.expect(Token::RParen)?;
        Ok(node)
    }

    fn parse_fn_call(&mut self) -> Result<Node> {
        let Some(Token::FnCall(name)) = self.advance() else {
            return Err(Error::Syntax {
                position: self.pos,
                message: "predicate: expected a function call".into(),
            });
        };
        self.expect(Token::LParen)?;
        let args = self.parse_arg_list()?;
        self.expect(Token::RParen)?;
        Ok(Node::FunctionCall { name, args })
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Node>> {
        let mut args = Vec::new();
        if self.peek() == Some(Token::RParen) {
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if self.peek() == Some(Token::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        Ok(args)
    }

    fn parse_comparison(&mut self) -> Result<Node> {
        let mut left = self.parse_primary()?;
        while let Some(Token::Op(op)) = self.peek() {
            if !matches!(op, Op::Eq | Op::Ne | Op::Lt | Op::Gt | Op::Le | Op::Ge) {
                break;
            }
            self.advance();
            let right = self.parse_primary()?;
            left = Node::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_logical_continuation(&mut self, mut left: Node) -> Result<Node> {
        while let Some(token) = self.peek() {
            let and = match token {
                Token::LogicAnd => true,
                Token::LogicOr => false,
                _ => break,
            };
            self.advance();
            let right = self.parse_comparison()?;
            left = Node::LogicalOp {
                and,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_primary(&mut self) -> Result<Node> {
        let Some(token) = self.peek() else {
            return Err(Error::Syntax {
                position: self.pos,
                message: "predicate: unexpected end of expression".into(),
            });
        };
        match token {
            Token::AtKey(name) => {
                self.advance();
                Ok(Node::AtKey(name))
            }
            Token::Path(segments) => {
                self.advance();
                Ok(Node::Path(segments))
            }
            Token::Number(text) => {
                self.advance();
                Ok(Node::Literal(coerce_number(&text)))
            }
            Token::Str(text) => {
                self.advance();
                Ok(Node::Literal(Literal::Text(text)))
            }
            Token::Name(name) => {
                self.advance();
                Ok(Node::Literal(Literal::Text(name)))
            }
            Token::Array(body) => {
                self.advance();
                Ok(Node::ArrayLit(parse_array_literal(&body)))
            }
            Token::UnaryNot => {
                self.advance();
                Ok(Node::UnaryNot(Box::new(self.parse_primary()?)))
            }
            Token::LParen => self.parse_group(),
            Token::FnCall(_) => self.parse_fn_call(),
            Token::LogicAnd | Token::LogicOr => {
                let primary = self.parse_primary()?;
                self.parse_logical_continuation(primary)
            }
            other => Err(Error::Syntax {
                position: self.pos,
                message: format!("predicate: unexpected token {other:?}"),
            }),
        }
    }
}

fn parse_array_literal(body: &str) -> Vec<Node> {
    let inner = body.trim();
    if inner.is_empty() {
        return Vec::new();
    }
    if inner.starts_with('[') {
        // Re-parse nested arrays: split the runs of `[...]` at the top level.
        let mut values = Vec::new();
        let mut depth = 0usize;
        let mut start = None;
        for (index, ch) in inner.char_indices() {
            match ch {
                '[' => {
                    if depth == 0 {
                        start = Some(index);
                    }
                    depth += 1;
                }
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(begin) = start.take() {
                            let sub = &inner[begin + 1..index];
                            values.push(Node::ArrayLit(parse_array_values(sub)));
                        }
                    }
                }
                _ => {}
            }
        }
        return values;
    }
    parse_array_values(inner)
}

fn parse_array_values(body: &str) -> Vec<Node> {
    body.split_whitespace()
        .map(|value| {
            if value.starts_with('-') && value.len() > 1 && value.as_bytes()[1].is_ascii_digit()
                || value.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
            {
                Node::Literal(coerce_number(value))
            } else {
                Node::Literal(Literal::Text(value.to_string()))
            }
        })
        .collect()
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn coerce_number(text: &str) -> Literal {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if all_digits(digits) {
        if let Ok(value) = text.parse::<i64>() {
            return Literal::Integer(value);
        }
    }
    if let Some((major_text, minor_text)) = digits.split_once('.') {
        if all_digits(major_text) && all_digits(minor_text) {
            let major: u32 = major_text.parse().unwrap_or(0);
            let minor: u32 = minor_text.parse().unwrap_or(0);
            if !negative && ((major == 1 && minor <= 7) || (major == 2 && minor == 0)) {
                return Literal::Version(PdfVersion::new(major, minor));
            }
            if let Ok(value) = text.parse::<f64>() {
                return Literal::Number(value);
            }
        }
        // "1." or ".5" style floats
        if (all_digits(major_text) || major_text.is_empty())
            && all_digits(minor_text)
            && !(major_text.is_empty() && minor_text.is_empty())
        {
            if let Ok(value) = text.parse::<f64>() {
                return Literal::Number(value);
            }
        }
    }
    Literal::Text(text.to_string())
}

// ---------------------------------------------------------------------------
// Evaluator
// ---------------------------------------------------------------------------

/// The evaluation context: the current COS dictionary (`@Key`), the PDF
/// version, the file size and the `parent` / `trailer` dictionaries for
/// path expressions.
#[derive(Debug, Clone)]
pub struct Context<'a> {
    pub current: Option<&'a Value>,
    pub version: PdfVersion,
    pub file_size: u64,
    pub parent: Option<&'a Value>,
    pub trailer: Option<&'a Value>,
}

impl<'a> Context<'a> {
    pub fn new(current: Option<&'a Value>, version: PdfVersion) -> Self {
        Self {
            current,
            version,
            file_size: 0,
            parent: None,
            trailer: None,
        }
    }
}

/// A value produced by evaluating a predicate.
#[derive(Debug, Clone, PartialEq)]
pub enum Eval {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(f64),
    Text(String),
    Version(PdfVersion),
    Array(Vec<Eval>),
    Other,
}

fn eval_of_value(value: &Value) -> Eval {
    match value {
        Value::Boolean(flag) => Eval::Boolean(*flag),
        Value::Integer(number) => Eval::Integer(*number),
        Value::Real(number) => Eval::Number(*number),
        Value::Name(name) => Eval::Text(String::from_utf8_lossy(name).into_owned()),
        Value::LiteralString(bytes) | Value::HexString(bytes) => {
            Eval::Text(String::from_utf8_lossy(bytes).into_owned())
        }
        Value::Array(items) => Eval::Array(items.iter().map(eval_of_value).collect()),
        Value::Null => Eval::Null,
        Value::Dictionary(_) | Value::Stream { .. } | Value::Reference { .. } => Eval::Other,
    }
}

fn truthy(value: &Eval) -> bool {
    !matches!(value, Eval::Null | Eval::Boolean(false))
}

fn to_number(value: &Eval) -> f64 {
    match value {
        Eval::Integer(number) => *number as f64,
        Eval::Number(number) => *number,
        _ => 0.0,
    }
}

fn to_integer(value: &Eval) -> i64 {
    match value {
        Eval::Integer(number) => *number,
        Eval::Number(number) => *number as i64,
        _ => 0,
    }
}

fn text_of(value: &Eval) -> Option<&str> {
    match value {
        Eval::Text(text) => Some(text),
        _ => None,
    }
}

fn eval_eq(left: &Eval, right: &Eval) -> bool {
    match (left, right) {
        (Eval::Integer(a), Eval::Number(b)) => (*a as f64) == *b,
        (Eval::Number(a), Eval::Integer(b)) => *a == (*b as f64),
        _ => left == right,
    }
}

fn current_field<'a>(context: &'a Context<'a>, key: &str) -> Option<&'a Value> {
    context
        .current?
        .get(key.as_bytes())
        .filter(|value| !matches!(value, Value::Null))
}

/// Evaluate a predicate AST against `context`.
pub fn evaluate(node: &Node, context: &Context<'_>) -> Result<Eval> {
    match node {
        Node::FunctionCall { name, args } => {
            let mut evaluated = Vec::with_capacity(args.len());
            for arg in args {
                evaluated.push(evaluate(arg, context)?);
            }
            call_function(name, &evaluated, context)
        }
        Node::AtKey(name) => Ok(
            match context
                .current
                .and_then(|current| current.get(name.as_bytes()))
            {
                Some(value) => eval_of_value(value),
                None => Eval::Null,
            },
        ),
        Node::Path(segments) => Ok(resolve_path(segments, context)),
        Node::Literal(literal) => Ok(match literal {
            Literal::Integer(number) => Eval::Integer(*number),
            Literal::Number(number) => Eval::Number(*number),
            Literal::Version(version) => Eval::Version(*version),
            Literal::Text(text) => Eval::Text(text.clone()),
        }),
        Node::ArrayLit(items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(evaluate(item, context)?);
            }
            Ok(Eval::Array(values))
        }
        Node::BinOp { op, left, right } => {
            let left = evaluate(left, context)?;
            let right = evaluate(right, context)?;
            match op {
                Op::Eq => Ok(Eval::Boolean(eval_eq(&left, &right))),
                Op::Ne => Ok(Eval::Boolean(!eval_eq(&left, &right))),
                Op::Lt => Ok(Eval::Boolean(to_number(&left) < to_number(&right))),
                Op::Gt => Ok(Eval::Boolean(to_number(&left) > to_number(&right))),
                Op::Le => Ok(Eval::Boolean(to_number(&left) <= to_number(&right))),
                Op::Ge => Ok(Eval::Boolean(to_number(&left) >= to_number(&right))),
                Op::Plus => Ok(Eval::Number(to_number(&left) + to_number(&right))),
                Op::Minus => Ok(Eval::Number(to_number(&left) - to_number(&right))),
                Op::Star => Ok(Eval::Number(to_number(&left) * to_number(&right))),
                Op::Slash => Ok(Eval::Number(to_number(&left) / to_number(&right))),
                Op::Percent => {
                    let divisor = to_integer(&right);
                    if divisor == 0 {
                        return Err(Error::Validation {
                            field_name: None,
                            predicate_name: None,
                            message: "predicate: division by zero".into(),
                        });
                    }
                    Ok(Eval::Integer(to_integer(&left) % divisor))
                }
            }
        }
        Node::UnaryNot(operand) => Ok(Eval::Boolean(!truthy(&evaluate(operand, context)?))),
        Node::LogicalOp { and, left, right } => {
            let left = evaluate(left, context)?;
            if *and {
                if truthy(&left) {
                    evaluate(right, context)
                } else {
                    Ok(left)
                }
            } else if truthy(&left) {
                Ok(left)
            } else {
                evaluate(right, context)
            }
        }
    }
}

fn resolve_path(segments: &[String], context: &Context<'_>) -> Eval {
    let (start, rest): (Option<&Value>, &[String]) = match segments.first().map(String::as_str) {
        Some("parent") => (context.parent, &segments[1..]),
        Some("trailer") => (context.trailer, &segments[1..]),
        _ => (context.current, segments),
    };
    let mut current = start;
    for segment in rest {
        let Some(value) = current else {
            return Eval::Null;
        };
        current = value.get(segment.as_bytes());
    }
    match current {
        Some(value) => eval_of_value(value),
        None => Eval::Null,
    }
}

fn call_function(name: &str, args: &[Eval], context: &Context<'_>) -> Result<Eval> {
    let bare = name.strip_prefix("fn:").unwrap_or(name);
    let version_of = |args: &[Eval]| -> Option<PdfVersion> {
        match args.first() {
            Some(Eval::Version(version)) => Some(*version),
            _ => None,
        }
    };
    Ok(match bare {
        "SinceVersion" => Eval::Boolean(version_of(args).is_some_and(|v| context.version >= v)),
        "BeforeVersion" => Eval::Boolean(version_of(args).is_some_and(|v| context.version < v)),
        "Deprecated" => Eval::Boolean(version_of(args).is_some_and(|v| context.version >= v)),
        "IsPDFVersion" => Eval::Boolean(version_of(args).is_some_and(|v| context.version == v)),
        "Extension" => Eval::Boolean(false),
        "IsRequired" => Eval::Boolean(args.first().is_none_or(truthy)),
        "IsPresent" => Eval::Boolean(
            args.first()
                .and_then(text_of)
                .is_some_and(|key| current_field(context, key).is_some()),
        ),
        "NotPresent" => Eval::Boolean(
            args.first()
                .and_then(text_of)
                .is_none_or(|key| current_field(context, key).is_none()),
        ),
        "Eval" => args.first().cloned().unwrap_or(Eval::Null),
        "Not" => Eval::Boolean(!args.first().is_some_and(truthy)),
        "And" => Eval::Boolean(args.iter().all(truthy)),
        "Or" => Eval::Boolean(args.iter().any(truthy)),
        "ArrayLength" => {
            let length = args
                .first()
                .and_then(text_of)
                .and_then(|key| current_field(context, key))
                .and_then(|value| match value {
                    Value::Array(items) => Some(items.len()),
                    _ => None,
                })
                .unwrap_or(0);
            Eval::Integer(length as i64)
        }
        "StringLength" => {
            let length = args
                .first()
                .and_then(text_of)
                .and_then(|key| current_field(context, key))
                .and_then(Value::as_bytes)
                .map(<[u8]>::len)
                .unwrap_or(0);
            Eval::Integer(length as i64)
        }
        "RequiredValue" => Eval::Boolean(true),
        "BitSet" => Eval::Boolean(match (args.first(), args.get(1)) {
            (Some(Eval::Integer(value)), Some(Eval::Integer(bit))) if *bit >= 0 && *bit < 63 => {
                (value & (1i64 << bit)) != 0
            }
            _ => false,
        }),
        "BitsClear" => Eval::Boolean(match (args.first(), args.get(1)) {
            (Some(a), Some(b)) => {
                matches!((a, b), (Eval::Integer(_), Eval::Integer(_)))
                    && (to_integer(a) & to_integer(b)) == 0
            }
            _ => false,
        }),
        "BitsSet" => Eval::Boolean(match (args.first(), args.get(1)) {
            (Some(Eval::Integer(_)), Some(Eval::Integer(mask))) => {
                (to_integer(&args[0]) & mask) == *mask
            }
            _ => false,
        }),
        "KeyNameIsColorant" => Eval::Boolean(false),
        "NoCycle" => Eval::Boolean(true),
        "MustBeDirect" | "MustBeIndirect" => Eval::Boolean(true),
        "FileSize" => Eval::Integer(context.file_size as i64),
        other => {
            return Err(Error::Validation {
                field_name: None,
                predicate_name: Some(format!("fn:{other}")),
                message: format!("unknown predicate function fn:{other}"),
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(entries: Vec<(&str, Value)>) -> Value {
        Value::Dictionary(
            entries
                .into_iter()
                .map(|(key, value)| (Value::name(key.as_bytes()), value))
                .collect(),
        )
    }

    fn subject() -> Value {
        dict(vec![
            ("Type", Value::name(b"Catalog")),
            ("Pages", Value::Null),
        ])
    }

    fn context<'a>(current: &'a Value, version: PdfVersion) -> Context<'a> {
        Context {
            current: Some(current),
            version,
            file_size: 1234,
            parent: None,
            trailer: None,
        }
    }

    fn eval(source: &str) -> Eval {
        let node = parse(source).unwrap().expect("a predicate");
        evaluate(&node, &context(&subject(), PdfVersion::new(2, 0))).unwrap()
    }

    #[test]
    fn version_cells_parse_plain_and_predicate_forms() {
        assert_eq!(
            PdfVersion::from_tsv_cell("1.7"),
            Some(PdfVersion::new(1, 7))
        );
        assert_eq!(
            PdfVersion::from_tsv_cell("fn:Extension(ISO_19005_3,1.7)"),
            Some(PdfVersion::new(1, 7))
        );
        assert_eq!(
            PdfVersion::from_tsv_cell("fn:Extension(OpenOffice)"),
            Some(PdfVersion::new(2, 0))
        );
        assert_eq!(
            PdfVersion::from_tsv_cell("fn:Eval(fn:IsPDFVersion(1.4))"),
            Some(PdfVersion::new(2, 0))
        );
        assert_eq!(PdfVersion::from_tsv_cell(""), None);
        assert_eq!(PdfVersion::from_tsv_cell("bogus"), None);
        assert!(PdfVersion::new(2, 0) > PdfVersion::new(1, 7));
        assert_eq!(PdfVersion::new(1, 7).to_string(), "1.7");
    }

    #[test]
    fn the_lexer_tokenises_the_dsl() {
        assert_eq!(
            tokenize("fn:IsPresent(Type)").unwrap(),
            vec![
                Token::FnCall("fn:IsPresent".into()),
                Token::LParen,
                Token::Name("Type".into()),
                Token::RParen,
            ]
        );
        assert_eq!(tokenize("@Foo").unwrap(), vec![Token::AtKey("Foo".into())]);
        assert_eq!(
            tokenize("trailer::Catalog::Pages").unwrap(),
            vec![Token::Path(vec![
                "trailer".into(),
                "Catalog".into(),
                "Pages".into()
            ])]
        );
        assert_eq!(
            tokenize("a && b || c").unwrap(),
            vec![
                Token::Name("a".into()),
                Token::LogicAnd,
                Token::Name("b".into()),
                Token::LogicOr,
                Token::Name("c".into()),
            ]
        );
        assert_eq!(
            tokenize("@Foo==Bar").unwrap(),
            vec![
                Token::AtKey("Foo".into()),
                Token::Op(Op::Eq),
                Token::Name("Bar".into())
            ]
        );
        assert_eq!(tokenize("1.7").unwrap(), vec![Token::Number("1.7".into())]);
        assert_eq!(
            tokenize("'hello'").unwrap(),
            vec![Token::Str("hello".into())]
        );
    }

    #[test]
    fn the_parser_builds_the_ast() {
        let Some(Node::FunctionCall { name, args }) = parse("fn:IsPresent(Type)").unwrap() else {
            panic!("expected a function call");
        };
        assert_eq!(name, "fn:IsPresent");
        assert_eq!(args.len(), 1);

        let Some(Node::BinOp { op, .. }) = parse("@Type==Catalog").unwrap() else {
            panic!("expected a comparison");
        };
        assert_eq!(op, Op::Eq);

        let Some(Node::LogicalOp { and, .. }) = parse("(@A==1 && @B==2)").unwrap() else {
            panic!("expected a logical op");
        };
        assert!(and);

        let Some(Node::FunctionCall { args, .. }) =
            parse("fn:IsRequired(fn:SinceVersion(2.0))").unwrap()
        else {
            panic!("expected a function call");
        };
        assert!(matches!(args[0], Node::FunctionCall { .. }));
    }

    #[test]
    fn the_evaluator_runs_the_predicates() {
        assert_eq!(eval("fn:IsPresent(Type)"), Eval::Boolean(true));
        assert_eq!(eval("fn:IsPresent(Missing)"), Eval::Boolean(false));
        assert_eq!(eval("fn:NotPresent(Missing)"), Eval::Boolean(true));
        assert_eq!(eval("fn:SinceVersion(1.7)"), Eval::Boolean(true));
        assert_eq!(eval("fn:BeforeVersion(1.7)"), Eval::Boolean(false));
        assert_eq!(eval("@Type==Catalog"), Eval::Boolean(true));
        assert_eq!(eval("@Type==Page"), Eval::Boolean(false));
        assert_eq!(
            eval("(fn:IsPresent(Type) && fn:IsPresent(Missing))"),
            Eval::Boolean(false)
        );
        assert_eq!(
            eval("(fn:IsPresent(Type) || fn:IsPresent(Missing))"),
            Eval::Boolean(true)
        );
        assert_eq!(eval("fn:FileSize()"), Eval::Integer(1234));
        assert!(evaluate(
            &parse("fn:Bogus()").unwrap().unwrap(),
            &context(&subject(), PdfVersion::new(2, 0))
        )
        .is_err());
    }

    #[test]
    fn arithmetic_and_bit_predicates_follow_pdfrb() {
        let document = dict(vec![
            ("Count", Value::Integer(3)),
            ("Name", Value::string(b"abc")),
            (
                "Items",
                Value::Array(vec![Value::Integer(1), Value::Integer(2)]),
            ),
            ("F", Value::Integer(4)),
        ]);
        let ctx = context(&document, PdfVersion::new(2, 0));
        let run = |source: &str| evaluate(&parse(source).unwrap().unwrap(), &ctx).unwrap();
        assert_eq!(run("fn:ArrayLength(Items)"), Eval::Integer(2));
        assert_eq!(run("fn:StringLength(Name)"), Eval::Integer(3));
        assert_eq!(run("fn:ArrayLength(Missing)"), Eval::Integer(0));
        assert_eq!(run("fn:BitsClear(4,32)"), Eval::Boolean(true));
        assert_eq!(run("fn:BitsClear(4,4)"), Eval::Boolean(false));
        assert_eq!(run("fn:BitsSet(4,4)"), Eval::Boolean(true));
        assert_eq!(run("fn:BitSet(4,2)"), Eval::Boolean(true));
        assert_eq!(run("fn:BitSet(4,1)"), Eval::Boolean(false));
        assert_eq!(run("fn:Eval(@Count>=2 && @Count<=4)"), Eval::Boolean(true));
        assert_eq!(run("fn:Not(@Count==0)"), Eval::Boolean(true));
        assert_eq!(run("fn:IsRequired(@Count==3)"), Eval::Boolean(true));
    }
}
