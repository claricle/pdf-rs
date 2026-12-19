//! The Arlington-typed view of the COS object graph: classification by
//! `/Type` + `/Subtype` (from the TSV `PossibleValues` cells), typed field
//! extraction for the 17 Arlington field types, and field validators.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use super::predicate::{self, Context, Eval, PdfVersion};
use super::{definitions, FieldDefinition, ObjectDefinition};
use crate::model::{Document, Value};

/// The simple identifier values of a `PossibleValues` cell (`[I,N,O,P]`),
/// ignoring predicate-laden entries.
fn identifier_values(raw: &str) -> Vec<String> {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|part| part.trim().trim_matches('\'').trim_matches('"'))
        .filter(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })
        .map(str::to_string)
        .collect()
}

struct TypeIndex {
    by_type: BTreeMap<String, Vec<&'static ObjectDefinition>>,
    /// `(discriminator key, identifier value)` -> definitions whose
    /// `PossibleValues` for that key include the value.
    by_discriminator: BTreeMap<&'static str, BTreeMap<String, Vec<&'static ObjectDefinition>>>,
    /// definition name -> the keys it declares `Required` `TRUE`.
    required_true: BTreeMap<&'static str, Vec<String>>,
}

fn type_index() -> &'static TypeIndex {
    static INDEX: OnceLock<TypeIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let all: &'static super::Definitions = definitions();
        let mut by_type: BTreeMap<String, Vec<&'static ObjectDefinition>> = BTreeMap::new();
        let mut by_discriminator: BTreeMap<
            &'static str,
            BTreeMap<String, Vec<&'static ObjectDefinition>>,
        > = BTreeMap::new();
        let mut required_true: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
        for name in all.names() {
            let Some(definition) = all.get(name) else {
                continue;
            };
            if let Some(type_field) = definition.field("Type") {
                if let Some(raw) = type_field.possible_values.as_deref() {
                    for value in identifier_values(raw) {
                        by_type.entry(value).or_default().push(definition);
                    }
                }
            }
            for &key in DISCRIMINATORS {
                if let Some(raw) = definition
                    .field(key)
                    .and_then(|field| field.possible_values.as_deref())
                {
                    for value in identifier_values(raw) {
                        by_discriminator
                            .entry(key)
                            .or_default()
                            .entry(value)
                            .or_default()
                            .push(definition);
                    }
                }
            }
            let required: Vec<String> = definition
                .fields
                .iter()
                .filter(|field| field.required.eq_ignore_ascii_case("TRUE"))
                .map(|field| field.key.clone())
                .collect();
            required_true.insert(definition_name(definition), required);
        }
        TypeIndex {
            by_type,
            by_discriminator,
            required_true,
        }
    })
}

/// The definition's name as a `&'static str` (the definitions live in a
/// static map, so the name outlives every borrow).
fn definition_name(definition: &'static ObjectDefinition) -> &'static str {
    definition.name.as_str()
}

fn subtype_values(definition: &ObjectDefinition) -> Vec<String> {
    definition
        .field("Subtype")
        .and_then(|field| field.possible_values.as_deref())
        .map(identifier_values)
        .unwrap_or_default()
}

fn name_field(value: &Value, key: &[u8]) -> Option<String> {
    match value.get(key)? {
        Value::Name(name) => Some(String::from_utf8_lossy(name).into_owned()),
        _ => None,
    }
}

/// The field keys the Arlington definitions use to refine a `/Type`
/// family (`/Subtype` for annotations and fonts, `/S` for actions,
/// `/FormType` for form XObjects, ...).
const DISCRIMINATORS: &[&str] = &[
    "Subtype",
    "S",
    "FormType",
    "TransformMethod",
    "PatternType",
    "HalftoneType",
    "ShadingType",
    "FunctionType",
];

fn discriminator_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key.as_bytes())? {
        Value::Name(name) => Some(String::from_utf8_lossy(name).into_owned()),
        Value::Integer(number) => Some(number.to_string()),
        _ => None,
    }
}

fn allowed_identifiers(definition: &ObjectDefinition, key: &str) -> Vec<String> {
    definition
        .field(key)
        .and_then(|field| field.possible_values.as_deref())
        .map(identifier_values)
        .unwrap_or_default()
}

/// Whether every field the definition declares required (`Required`
/// `TRUE`) is present in `value`.
fn required_fields_present(definition: &'static ObjectDefinition, value: &Value) -> bool {
    type_index()
        .required_true
        .get(definition_name(definition))
        .is_none_or(|keys| keys.iter().all(|key| value.get(key.as_bytes()).is_some()))
}

/// The Arlington object definition for a COS dictionary or stream,
/// chosen by its `/Type` name, the discriminating keys (`/Subtype`,
/// `/S`, ...) where the definitions refine on them, and — for the
/// shape-ambiguous families — which candidate's required fields are all
/// present.
pub fn classify(value: &Value) -> Option<&'static ObjectDefinition> {
    let type_name = name_field(value, b"Type")?;
    let candidates = type_index().by_type.get(&type_name)?;
    let mut pool: Vec<&'static ObjectDefinition> = candidates.clone();
    for &key in DISCRIMINATORS {
        let Some(discriminator) = discriminator_text(value, key) else {
            continue;
        };
        let Some(matching) = type_index()
            .by_discriminator
            .get(key)
            .and_then(|values| values.get(&discriminator))
        else {
            continue;
        };
        let narrowed: Vec<&'static ObjectDefinition> = pool
            .iter()
            .copied()
            .filter(|definition| matching.contains(definition))
            .collect();
        if !narrowed.is_empty() {
            pool = narrowed;
        }
    }
    if pool.len() == 1 {
        return Some(pool[0]);
    }
    let fitting: Vec<&'static ObjectDefinition> = pool
        .iter()
        .copied()
        .filter(|definition| required_fields_present(definition, value))
        .collect();
    if fitting.len() == 1 {
        return Some(fitting[0]);
    }
    let generic: Vec<&'static ObjectDefinition> = pool
        .iter()
        .copied()
        .filter(|definition| subtype_values(definition).is_empty())
        .collect();
    if generic.len() == 1 {
        return Some(generic[0]);
    }
    None
}

/// A COS value decoded by the Arlington type of its field.
#[derive(Debug, Clone, PartialEq)]
pub enum TypedValue {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(f64),
    Bitmask(i64),
    Name(String),
    /// `string-text` — decoded text (UTF-16BE/LE BOM or PDFDocEncoding).
    Text(String),
    /// `string-ascii` — an ASCII string.
    Ascii(String),
    /// `string-byte` — raw bytes.
    Bytes(Vec<u8>),
    /// `date` — a PDF date string (s7.9.4).
    Date(String),
    /// `rectangle` — `[llx lly urx ury]`.
    Rectangle([f64; 4]),
    /// `matrix` — `[a b c d e f]`.
    Matrix([f64; 6]),
    /// An `array` field: the elements as raw COS values.
    Array(Vec<Value>),
    /// A `dictionary`, `name-tree` or `number-tree` field.
    Dictionary(Value),
    /// A `stream` field.
    Stream(Value),
    /// A value that does not have the declared type.
    Other(Value),
}

fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(number) => Some(*number as f64),
        Value::Real(number) => Some(*number),
        _ => None,
    }
}

fn numbers_of(value: &Value) -> Option<Vec<f64>> {
    let Value::Array(items) = value else {
        return None;
    };
    items.iter().map(number_of).collect()
}

/// Decode a PDF text string (s7.9.2.2): UTF-16BE with a FE FF BOM,
/// UTF-16LE with a FF FE BOM, otherwise PDFDocEncoding (decoded bytewise
/// as Latin-1 for the printable range).
fn decode_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

/// Decode `value` under the Arlington type name `type_name`.
fn decode_as(type_name: &str, value: &Value) -> Option<TypedValue> {
    match type_name {
        "null" => Some(TypedValue::Null),
        "boolean" => match value {
            Value::Boolean(flag) => Some(TypedValue::Boolean(*flag)),
            _ => None,
        },
        "integer" => match value {
            Value::Integer(number) => Some(TypedValue::Integer(*number)),
            Value::Real(number) if number.fract() == 0.0 => {
                Some(TypedValue::Integer(*number as i64))
            }
            _ => None,
        },
        "number" => number_of(value).map(TypedValue::Number),
        "bitmask" => match value {
            Value::Integer(number) => Some(TypedValue::Bitmask(*number)),
            _ => None,
        },
        "name" => match value {
            Value::Name(name) => Some(TypedValue::Name(String::from_utf8_lossy(name).into_owned())),
            _ => None,
        },
        "string-text" | "date" => value.as_bytes().map(|bytes| {
            let text = decode_text(bytes);
            if type_name == "date" {
                TypedValue::Date(text)
            } else {
                TypedValue::Text(text)
            }
        }),
        "string-ascii" => value
            .as_bytes()
            .map(|bytes| TypedValue::Ascii(String::from_utf8_lossy(bytes).into_owned())),
        "string-byte" | "string" => value
            .as_bytes()
            .map(|bytes| TypedValue::Bytes(bytes.to_vec())),
        "rectangle" => numbers_of(value).and_then(|numbers| match numbers.as_slice() {
            [a, b, c, d] => Some(TypedValue::Rectangle([*a, *b, *c, *d])),
            _ => None,
        }),
        "matrix" => numbers_of(value).and_then(|numbers| match numbers.as_slice() {
            [a, b, c, d, e, f] => Some(TypedValue::Matrix([*a, *b, *c, *d, *e, *f])),
            _ => None,
        }),
        "array" => match value {
            Value::Array(items) => Some(TypedValue::Array(items.clone())),
            _ => None,
        },
        "dictionary" | "name-tree" | "number-tree" => match value {
            Value::Dictionary(_) | Value::Stream { .. } => {
                Some(TypedValue::Dictionary(value.clone()))
            }
            _ => None,
        },
        "stream" => match value {
            Value::Stream { .. } => Some(TypedValue::Stream(value.clone())),
            _ => None,
        },
        _ => None,
    }
}

/// Decode `value` under the first Arlington type of `field` that matches.
fn decode_field(field: &FieldDefinition, value: &Value) -> TypedValue {
    for type_name in field.types() {
        if let Some(decoded) = decode_as(type_name.trim(), value) {
            return decoded;
        }
    }
    TypedValue::Other(value.clone())
}

/// A COS dictionary or stream with its Arlington object definition.
#[derive(Debug, Clone, Copy)]
pub struct TypedObject<'a> {
    document: &'a Document,
    value: &'a Value,
    definition: &'static ObjectDefinition,
    version: PdfVersion,
}

/// Classify `value` and return its typed view against `document`.
pub fn typed<'a>(document: &'a Document, value: &'a Value) -> Option<TypedObject<'a>> {
    let definition = classify(value)?;
    let version = document
        .version
        .as_deref()
        .and_then(PdfVersion::parse)
        .unwrap_or(PdfVersion::LATEST);
    Some(TypedObject {
        document,
        value,
        definition,
        version,
    })
}

/// One field-validation finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub key: String,
    pub message: String,
}

impl<'a> TypedObject<'a> {
    /// The Arlington object definition this object was classified under.
    pub fn definition(&self) -> &'static ObjectDefinition {
        self.definition
    }

    /// The definition's name (its TSV name, e.g. `PageObject`).
    pub fn type_name(&self) -> &'static str {
        // The definition is owned by the static Definitions map; its
        // name is a String field, so borrow it for the lifetime of self.
        &self.definition.name
    }

    /// The typed dictionary or stream.
    pub fn value(&self) -> &'a Value {
        self.value
    }

    /// The document's PDF version, as the validators see it.
    pub fn version(&self) -> PdfVersion {
        self.version
    }

    /// The Arlington field definition for `key`.
    pub fn field_definition(&self, key: &str) -> Option<&'static FieldDefinition> {
        self.definition.field(key)
    }

    fn deref(&self, value: &'a Value) -> &'a Value {
        match value {
            Value::Reference { oid, gen } => self
                .document
                .object(*oid, *gen)
                .map(|object| &object.value)
                .unwrap_or(value),
            other => other,
        }
    }

    /// The dereferenced raw COS value of `key`, when present.
    pub fn raw(&self, key: &str) -> Option<&'a Value> {
        self.value
            .get(key.as_bytes())
            .map(|value| self.deref(value))
    }

    /// The value of `key` decoded by its Arlington field type.
    pub fn get(&self, key: &str) -> Option<TypedValue> {
        let field = self.definition.field(key)?;
        let value = self.raw(key)?;
        Some(decode_field(field, value))
    }

    /// The field's identifier-values list (`PossibleValues`), when it is
    /// a plain enumeration.
    pub fn allowed_values(&self, key: &str) -> Vec<String> {
        self.definition
            .field(key)
            .and_then(|field| field.possible_values.as_deref())
            .map(identifier_values)
            .unwrap_or_default()
    }

    /// Validate the object's fields against its Arlington definition:
    /// required fields present, values of the declared type and within
    /// the declared possible values. Fields introduced after the
    /// document's PDF version are skipped.
    pub fn validate(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        for field in &self.definition.fields {
            if field.key == "*" {
                continue;
            }
            if let Some(since) = PdfVersion::from_tsv_cell(&field.since_version) {
                if since > self.version {
                    continue;
                }
            }
            let present = self.raw(&field.key).is_some();
            if field.required.eq_ignore_ascii_case("TRUE") {
                if !present {
                    findings.push(Finding {
                        key: field.key.clone(),
                        message: "required field is missing".into(),
                    });
                }
            } else if field.required.starts_with("fn:") {
                let required = predicate::parse(&field.required)
                    .ok()
                    .flatten()
                    .map(|node| {
                        let context = Context {
                            current: Some(self.value),
                            version: self.version,
                            file_size: 0,
                            parent: None,
                            trailer: self.document.trailer.as_ref(),
                        };
                        matches!(
                            predicate::evaluate(&node, &context),
                            Ok(Eval::Boolean(true))
                        )
                    })
                    .unwrap_or(false);
                if required && !present {
                    findings.push(Finding {
                        key: field.key.clone(),
                        message: "conditionally required field is missing".into(),
                    });
                }
            }
            let Some(value) = self.raw(&field.key) else {
                continue;
            };
            if field.types().is_empty() {
                continue;
            }
            let decoded = decode_field(field, value);
            if matches!(decoded, TypedValue::Other(_)) {
                findings.push(Finding {
                    key: field.key.clone(),
                    message: format!(
                        "value does not have the declared type ({})",
                        field.types_raw
                    ),
                });
                continue;
            }
            let allowed = field
                .possible_values
                .as_deref()
                .map(identifier_values)
                .unwrap_or_default();
            if !allowed.is_empty() {
                let text = match &decoded {
                    TypedValue::Name(name) => Some(name.clone()),
                    TypedValue::Text(text) | TypedValue::Ascii(text) => Some(text.clone()),
                    TypedValue::Integer(number) => Some(number.to_string()),
                    TypedValue::Number(number) => Some(number.to_string()),
                    _ => None,
                };
                if let Some(text) = text {
                    if !allowed.contains(&text) {
                        findings.push(Finding {
                            key: field.key.clone(),
                            message: format!("value {text:?} is not one of {allowed:?}"),
                        });
                    }
                }
            }
        }
        findings
    }
}

/// The coverage of the Arlington definitions by the typed layer.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Definitions reachable by `/Type` (+ `/Subtype`) classification.
    pub covered: Vec<&'static str>,
    /// Definitions without a `/Type` identity (positional and auxiliary
    /// shapes: array element types, keys of a map, ...).
    pub not_applicable: Vec<&'static str>,
    /// Definitions with a `/Type` identity that `classify` cannot select.
    pub gap: Vec<&'static str>,
}

impl Coverage {
    pub fn total(&self) -> usize {
        self.covered.len() + self.not_applicable.len() + self.gap.len()
    }
}

/// Compute the coverage of all vendored Arlington definitions.
pub fn coverage() -> Coverage {
    let all: &'static super::Definitions = definitions();
    let mut coverage = Coverage::default();
    for name in all.names() {
        let definition = match all.get(name) {
            Some(definition) => definition,
            None => continue,
        };
        let Some(type_field) = definition.field("Type") else {
            coverage.not_applicable.push(name);
            continue;
        };
        let Some(type_values) = type_field
            .possible_values
            .as_deref()
            .map(identifier_values)
            .filter(|values| !values.is_empty())
        else {
            coverage.not_applicable.push(name);
            continue;
        };
        // Probe the classifier with a synthetic dictionary carrying the
        // definition's first /Type value and its discriminator values.
        let mut entries = vec![(Value::name(b"Type"), Value::name(type_values[0].as_bytes()))];
        for &key in DISCRIMINATORS {
            let Some(first) = allowed_identifiers(definition, key).into_iter().next() else {
                continue;
            };
            let value = match first.parse::<i64>() {
                Ok(number) if key != "Subtype" && key != "S" => Value::Integer(number),
                _ => Value::name(first.as_bytes().to_vec()),
            };
            entries.push((Value::name(key.as_bytes()), value));
        }
        let probe = Value::Dictionary(entries);
        if classify(&probe) == Some(definition) {
            coverage.covered.push(name);
        } else {
            coverage.gap.push(name);
        }
    }
    coverage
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

    #[test]
    fn classification_uses_the_type_and_subtype() {
        let catalog = dict(vec![("Type", Value::name(b"Catalog"))]);
        assert_eq!(classify(&catalog).unwrap().name, "Catalog");

        let page = dict(vec![("Type", Value::name(b"Page"))]);
        assert_eq!(classify(&page).unwrap().name, "PageObject");

        let link = dict(vec![
            ("Type", Value::name(b"Annot")),
            ("Subtype", Value::name(b"Link")),
        ]);
        assert_eq!(classify(&link).unwrap().name, "AnnotLink");

        let text_annot = dict(vec![
            ("Type", Value::name(b"Annot")),
            ("Subtype", Value::name(b"Text")),
        ]);
        assert_eq!(classify(&text_annot).unwrap().name, "AnnotText");

        let font0 = dict(vec![
            ("Type", Value::name(b"Font")),
            ("Subtype", Value::name(b"Type0")),
        ]);
        assert_eq!(classify(&font0).unwrap().name, "FontType0");

        let unclassified = dict(vec![("Type", Value::name(b"NoSuchType"))]);
        assert!(classify(&unclassified).is_none());
    }

    #[test]
    fn typed_fields_decode_by_the_arlington_type() {
        let page = dict(vec![
            ("Type", Value::name(b"Page")),
            (
                "MediaBox",
                Value::Array(vec![
                    Value::Integer(0),
                    Value::Integer(0),
                    Value::Real(612.0),
                    Value::Real(792.0),
                ]),
            ),
            ("Rotate", Value::Integer(90)),
            ("Parent", Value::Reference { oid: 2, gen: 0 }),
        ]);
        let document = Document::default();
        let object = typed(&document, &page).unwrap();
        assert_eq!(object.type_name(), "PageObject");
        assert_eq!(
            object.get("MediaBox"),
            Some(TypedValue::Rectangle([0.0, 0.0, 612.0, 792.0]))
        );
        assert_eq!(object.get("Rotate"), Some(TypedValue::Integer(90)));
        assert_eq!(
            object.get("Parent"),
            Some(TypedValue::Other(Value::Reference { oid: 2, gen: 0 }))
        );
        assert_eq!(object.get("NoSuchField"), None);
        assert_eq!(object.allowed_values("Type"), vec!["Page", "Template"]);
    }

    #[test]
    fn text_strings_decode_utf16_and_pdf_doc_encoding() {
        assert_eq!(decode_text(&[0xFE, 0xFF, 0x00, 0x47, 0x00, 0x72]), "Gr");
        assert_eq!(decode_text(b"Hello"), "Hello");
    }

    #[test]
    fn validators_report_missing_required_and_wrong_types() {
        // Catalog requires /Type; /Pages is required and /Version is an
        // enumeration.
        let catalog = dict(vec![
            ("Type", Value::name(b"Catalog")),
            ("Version", Value::name(b"NoSuchVersion")),
        ]);
        let document = Document::default();
        let object = typed(&document, &catalog).unwrap();
        let findings = object.validate();
        assert!(findings
            .iter()
            .any(|finding| finding.key == "Pages" && finding.message.contains("required")));
        assert!(findings
            .iter()
            .any(|finding| finding.key == "Version" && finding.message.contains("not one of")));
        assert!(!findings.iter().any(|finding| finding.key == "Type"));
    }

    #[test]
    fn the_coverage_report_is_complete() {
        let coverage = coverage();
        assert_eq!(coverage.total(), definitions().len());
        assert!(
            coverage.covered.len() >= 200,
            "covered: {}",
            coverage.covered.len()
        );
        // The remaining gap definitions are families whose member
        // dictionaries are shape-identical (FontDescriptorType1 vs
        // TrueType, XObjectImage vs XObjectImageMask, ...): the member is
        // decided by context, not by a discriminator field.
        assert!(
            coverage.gap.len() <= 40,
            "definitions with a /Type identity that classify() cannot select: {:?}",
            coverage.gap
        );
        eprintln!(
            "coverage: covered={} not_applicable={} gap={}",
            coverage.covered.len(),
            coverage.not_applicable.len(),
            coverage.gap.len()
        );
    }
}
