//! The Arlington PDF Model — the machine-readable ISO 32000-2:2020 object
//! model, one TSV per object type, vendored under
//! `data/arlington/latest`. Ported from `Pdfrb::Arlington`.
//!
//! 613 object definitions, each with its fields' types, version bounds,
//! required/indirect/inheritable flags, defaults and validation
//! predicates. The definitions drive the typed layer and the field
//! validators; they are data, not code.

pub mod predicate;
pub mod typed;

use std::collections::BTreeMap;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/arlington_sources.rs"));

/// The model version the vendored set is taken from (pdfrb's `latest`).
pub const MODEL_VERSION: &str = "latest";

/// One field row of an Arlington TSV: `Key`, `Type`, `SinceVersion`,
/// `DeprecatedIn`, `Required`, `IndirectReference`, `Inheritable`,
/// `DefaultValue`, `PossibleValues`, `SpecialCase`, `Link`, `Note`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDefinition {
    pub key: String,
    pub types_raw: String,
    pub since_version: String,
    pub deprecated_in: String,
    pub required: String,
    pub indirect_reference: String,
    pub inheritable: bool,
    pub default_value: Option<String>,
    pub possible_values: Option<String>,
    pub special_case: Option<String>,
    pub link: Option<String>,
    pub note: String,
}

impl FieldDefinition {
    fn from_cells(cells: &[&str]) -> Self {
        let cell = |index: usize| -> &str { cells.get(index).copied().unwrap_or("") };
        Self {
            key: cell(0).to_string(),
            types_raw: cell(1).to_string(),
            since_version: cell(2).to_string(),
            deprecated_in: cell(3).to_string(),
            required: cell(4).to_string(),
            indirect_reference: cell(5).to_string(),
            inheritable: cell(6).eq_ignore_ascii_case("TRUE"),
            default_value: non_empty(cell(7)),
            possible_values: non_empty(cell(8)),
            special_case: non_empty(cell(9)),
            link: non_empty(cell(10)),
            note: cell(11).to_string(),
        }
    }

    /// The bare type names the field allows: the `Type` cell split on `;`.
    pub fn types(&self) -> Vec<&str> {
        self.types_raw
            .split(';')
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// `Required` is the literal `TRUE` (a `fn:` predicate is conditional).
    pub fn always_required(&self) -> bool {
        self.required.eq_ignore_ascii_case("TRUE")
    }

    /// Whether the field is a `fn:`-predicate field of any kind.
    pub fn is_predicated(&self) -> bool {
        self.required.starts_with("fn:")
            || self.since_version.starts_with("fn:")
            || self
                .special_case
                .as_deref()
                .is_some_and(|value| value.starts_with("[fn:"))
    }
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// One Arlington object type definition (one TSV file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectDefinition {
    pub name: String,
    pub fields: Vec<FieldDefinition>,
}

impl ObjectDefinition {
    /// The field definition for `key`, when the type declares one.
    pub fn field(&self, key: &str) -> Option<&FieldDefinition> {
        self.fields.iter().find(|field| field.key == key)
    }

    /// The declared field names in TSV order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.fields.iter().map(|field| field.key.as_str())
    }

    /// A map-style definition has the wildcard `*` as its first field.
    pub fn is_map(&self) -> bool {
        self.fields.first().is_some_and(|field| field.key == "*")
    }

    /// Whether any field is the wildcard `*`.
    pub fn has_wildcard(&self) -> bool {
        self.fields.iter().any(|field| field.key == "*")
    }
}

/// Parse one Arlington TSV text into its object definition.
pub fn parse_object_definition(name: &str, text: &str) -> ObjectDefinition {
    let mut fields = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if index == 0 {
            continue; // the column header row
        }
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        fields.push(FieldDefinition::from_cells(&cells));
    }
    ObjectDefinition {
        name: name.to_string(),
        fields,
    }
}

/// Every Arlington object definition, by TSV name.
pub struct Definitions {
    by_name: BTreeMap<String, ObjectDefinition>,
}

impl Definitions {
    fn load() -> Self {
        let mut by_name = BTreeMap::new();
        for (name, text) in TSV_SOURCES {
            by_name.insert((*name).to_string(), parse_object_definition(name, text));
        }
        Self { by_name }
    }

    pub fn get(&self, name: &str) -> Option<&ObjectDefinition> {
        self.by_name.get(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// The loaded Arlington model (parsed once, then cached).
pub fn definitions() -> &'static Definitions {
    static DEFINITIONS: OnceLock<Definitions> = OnceLock::new();
    DEFINITIONS.get_or_init(Definitions::load)
}

/// The definition for one Arlington object type (e.g. `PageObject`).
pub fn object_definition(name: &str) -> Option<&'static ObjectDefinition> {
    definitions().get(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_model_loads() {
        let definitions = definitions();
        assert_eq!(definitions.len(), 613);
        assert!(definitions.contains("Catalog"));
        assert!(definitions.contains("PageObject"));
        assert!(definitions.get("NoSuchType").is_none());
    }

    #[test]
    fn field_metadata_is_parsed() {
        let page = object_definition("PageObject").unwrap();
        let media_box = page.field("MediaBox").unwrap();
        assert_eq!(media_box.types_raw, "rectangle");
        assert!(media_box.inheritable);
        assert!(media_box.always_required());
        assert_eq!(media_box.note, "Inheritable from Parent");

        let kind = page.field("Type").unwrap();
        assert_eq!(kind.types(), vec!["name"]);
        assert!(kind.possible_values.is_some());
    }

    #[test]
    fn predicated_fields_are_recognised() {
        let catalog = object_definition("Catalog").unwrap();
        let versions: Vec<&str> = catalog.fields.iter().map(|f| f.key.as_str()).collect();
        assert!(versions.contains(&"Version"));
        let has_predicate = definitions()
            .names()
            .filter_map(|name| definitions().get(name))
            .any(|definition| {
                definition
                    .fields
                    .iter()
                    .any(|field| field.required.starts_with("fn:"))
            });
        assert!(has_predicate);
    }
}
