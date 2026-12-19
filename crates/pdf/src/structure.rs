//! Tagged PDF 2.0 structure: the structure tree (s14.7), the PDF 2.0
//! standard structure namespace (s14.8.6) and the MathML 3.0 namespace
//! (s14.8.7).
//!
//! [`Document::set_structure_tree`] takes an in-memory [`StructureElement`]
//! tree, allocates the structure element objects, the namespace
//! dictionaries, the parent tree and each page's `/StructParents` key,
//! and points the catalog's `/StructTreeRoot` and `/MarkInfo` at them.
//! The content streams mark their content with the
//! `/Tag <</MCID n>> BDC` operator; the `n` values are the
//! [`StructureChild::Mcid`] numbers of the element that owns the content.

use std::collections::BTreeMap;

use crate::error::{Error, Result};
use crate::model::{Document, Object, Value};
use crate::navigation::text_string;

/// The PDF 2.0 standard structure namespace (s14.8.6).
pub const PDF2_NAMESPACE: &str = "http://iso.org/pdf2/ssn";

/// The MathML 3.0 namespace (s14.8.7).
pub const MATHML_NAMESPACE: &str = "http://www.w3.org/1998/Math/MathML";

/// One child of a structure element (`/K`, s14.7.2 Table 355).
#[derive(Debug, Clone, PartialEq)]
pub enum StructureChild {
    /// Marked content on the element's page: an MCID (s14.7.4).
    Mcid(i64),
    /// A nested structure element.
    Element(Box<StructureElement>),
    /// A tagged annotation: the annotation's object number (`/OBJR`,
    /// s14.7.4.3).
    Annotation(i64),
}

/// One structure element dictionary (s14.7.2, Table 355).
#[derive(Debug, Clone, PartialEq)]
pub struct StructureElement {
    /// `/S` — the structure type: `Document`, `Sect`, `P`, `H1`,
    /// `Table`, `Figure`, `Formula`, `FENote`, and so on; for a MathML
    /// element a MathML type such as `math`, `mrow`, `mi`.
    pub role: String,
    /// `true` puts the element in the MathML 3.0 namespace; `false` puts
    /// it in the PDF 2.0 standard structure namespace.
    pub mathml: bool,
    /// The zero-based page of the element's marked content (inherited by
    /// nested elements that do not set one).
    pub page: Option<usize>,
    /// The children in content order.
    pub children: Vec<StructureChild>,
    /// Other elements this one refers to (`/Ref`), by their pre-order
    /// index in the tree.
    pub refs: Vec<usize>,
    /// `/Alt` — the alternate description.
    pub alt: Option<String>,
    /// `/ActualText` — the replacement text.
    pub actual_text: Option<String>,
    /// `/Lang` — the natural language.
    pub lang: Option<String>,
    /// `/C` — class names resolved through the structure tree's
    /// `/ClassMap` (s14.7.2 Table 355).
    pub classes: Vec<String>,
    /// `/A` — an attribute dictionary (or array of dictionaries).
    pub attributes: Option<Value>,
}

impl StructureElement {
    /// An element of structure type `role` in the PDF 2.0 standard
    /// structure namespace (s14.8.4).
    pub fn new(role: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            mathml: false,
            page: None,
            children: Vec::new(),
            refs: Vec::new(),
            alt: None,
            actual_text: None,
            lang: None,
            classes: Vec::new(),
            attributes: None,
        }
    }

    /// An element of structure type `role` in the MathML 3.0 namespace
    /// (s14.8.7); the type name is lowercase (`math`, `mrow`, ...).
    pub fn mathml(role: impl Into<String>) -> Self {
        Self {
            mathml: true,
            ..Self::new(role)
        }
    }

    /// Set the zero-based page of the element's marked content.
    pub fn with_page(mut self, page: usize) -> Self {
        self.page = Some(page);
        self
    }

    /// Append marked content with this MCID on the element's page.
    pub fn with_mcid(mut self, mcid: i64) -> Self {
        self.children.push(StructureChild::Mcid(mcid));
        self
    }

    /// Append a nested structure element.
    pub fn with_child(mut self, child: StructureElement) -> Self {
        self.children.push(StructureChild::Element(Box::new(child)));
        self
    }

    /// Append a tagged annotation (`/OBJR`).
    pub fn with_annotation(mut self, annotation_oid: i64) -> Self {
        self.children
            .push(StructureChild::Annotation(annotation_oid));
        self
    }

    /// Append a `/Ref` to another element, by its pre-order index in the
    /// tree.
    pub fn with_ref(mut self, index: usize) -> Self {
        self.refs.push(index);
        self
    }

    /// Set `/Alt`.
    pub fn with_alt(mut self, alt: impl Into<String>) -> Self {
        self.alt = Some(alt.into());
        self
    }

    /// Set `/ActualText`.
    pub fn with_actual_text(mut self, actual_text: impl Into<String>) -> Self {
        self.actual_text = Some(actual_text.into());
        self
    }

    /// Set `/Lang`.
    pub fn with_lang(mut self, lang: impl Into<String>) -> Self {
        self.lang = Some(lang.into());
        self
    }

    /// Append a `/C` class name (resolved through the tree's `/ClassMap`).
    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        self.classes.push(class.into());
        self
    }

    /// Set `/A` — the attribute dictionary (or an array of them).
    pub fn with_attributes(mut self, attributes: Value) -> Self {
        self.attributes = Some(attributes);
        self
    }
}

/// The content-stream operators that tag `content` as a marked-content
/// sequence for `tag` with `mcid` (s14.6.1): `/tag <</MCID mcid>> BDC`
/// ... `EMC`.
pub fn marked_content(tag: &str, mcid: i64, content: &str) -> String {
    format!("/{tag} <</MCID {mcid}>> BDC\n{content}\nEMC\n")
}

/// The content-stream operators that mark `content` as an artifact
/// (s14.8.2.2.2): `/Artifact BMC` ... `EMC`.
pub fn artifact(content: &str) -> String {
    format!("/Artifact BMC\n{content}\nEMC\n")
}

enum Kid {
    Mcid(i64),
    Element(usize),
    Annotation(i64),
}

struct Flat<'a> {
    element: &'a StructureElement,
    parent: Option<usize>,
    page: Option<usize>,
    kids: Vec<Kid>,
}

fn flatten<'a>(
    element: &'a StructureElement,
    inherited_page: Option<usize>,
    parent: Option<usize>,
    out: &mut Vec<Flat<'a>>,
) {
    let index = out.len();
    let page = element.page.or(inherited_page);
    out.push(Flat {
        element,
        parent,
        page,
        kids: Vec::new(),
    });
    let mut kids = Vec::new();
    for child in &element.children {
        match child {
            StructureChild::Mcid(mcid) => kids.push(Kid::Mcid(*mcid)),
            StructureChild::Annotation(annotation_oid) => {
                kids.push(Kid::Annotation(*annotation_oid))
            }
            StructureChild::Element(child_element) => {
                let child_index = out.len();
                kids.push(Kid::Element(child_index));
                flatten(child_element, page, Some(index), out);
            }
        }
    }
    out[index].kids = kids;
}

fn page_reference(document: &Document, page: usize) -> Result<Value> {
    let page = document.page(page).ok_or_else(|| Error::Serialize {
        message: format!("the structure tree names page {page}, which does not exist"),
    })?;
    let oid = page.oid().ok_or_else(|| Error::Serialize {
        message: "the structure tree needs indirect page objects".into(),
    })?;
    let gen = document.object(oid, 0).map_or(0, |object| object.gen);
    Ok(Value::Reference { oid, gen })
}

fn namespace_dictionary(name: &str) -> Value {
    Value::Dictionary(vec![
        (Value::name(b"Type"), Value::name(b"Namespace")),
        (Value::name(b"NS"), Value::string(name.as_bytes())),
    ])
}

impl Document {
    /// Build the structure tree (s14.7.2) for `root` and wire it into the
    /// document: the structure element objects in the PDF 2.0 standard
    /// structure namespace (or the MathML namespace), the namespace
    /// dictionaries, the `StructTreeRoot` with its `/ParentTree`, each
    /// page's `/StructParents` key, each tagged annotation's
    /// `/StructParent`, and the catalog's `/StructTreeRoot` and
    /// `/MarkInfo /Marked true`.
    ///
    /// Returns the `StructTreeRoot` object number.
    pub fn set_structure_tree(&mut self, root: &StructureElement) -> Result<i64> {
        let catalog_oid = match self.trailer.as_ref().and_then(|t| t.get(b"Root")) {
            Some(Value::Reference { oid, .. }) => *oid,
            _ => {
                return Err(Error::Serialize {
                    message: "the document has no trailer /Root reference".into(),
                })
            }
        };

        let mut flat = Vec::new();
        flatten(root, None, None, &mut flat);

        let base_oid = self.objects.keys().copied().max().unwrap_or(0) + 1;
        let elem_oids: Vec<i64> = (0..flat.len() as i64).map(|i| base_oid + i).collect();
        let mut next_oid = base_oid + flat.len() as i64;

        let needs_pdf2 = flat.iter().any(|node| !node.element.mathml);
        let needs_mathml = flat.iter().any(|node| node.element.mathml);
        let pdf2_ns_oid = needs_pdf2.then(|| {
            let oid = next_oid;
            next_oid += 1;
            oid
        });
        let mathml_ns_oid = needs_mathml.then(|| {
            let oid = next_oid;
            next_oid += 1;
            oid
        });
        let struct_tree_oid = next_oid;

        // MCIDs belong to pages: page index -> (MCID -> owning element).
        let mut page_mcids: BTreeMap<usize, BTreeMap<i64, i64>> = BTreeMap::new();
        let mut tagged_annotations: Vec<(i64, i64)> = Vec::new();
        for (index, node) in flat.iter().enumerate() {
            for kid in &node.kids {
                match kid {
                    Kid::Mcid(mcid) => {
                        let page = node.page.ok_or_else(|| Error::Serialize {
                            message: format!(
                                "structure element {} has marked content but no page",
                                node.element.role
                            ),
                        })?;
                        let entry = page_mcids.entry(page).or_default();
                        if entry.insert(*mcid, elem_oids[index]).is_some() {
                            return Err(Error::Serialize {
                                message: format!("MCID {mcid} is claimed twice on page {page}"),
                            });
                        }
                    }
                    Kid::Annotation(annotation_oid) => {
                        tagged_annotations.push((*annotation_oid, elem_oids[index]));
                    }
                    Kid::Element(_) => {}
                }
            }
        }

        // ParentTree keys: one per page with marked content, then one per
        // tagged annotation.
        let mut next_key = 0i64;
        let mut parent_tree_nums: Vec<Value> = Vec::new();
        let mut page_keys: BTreeMap<usize, i64> = BTreeMap::new();
        for (page, mcids) in &page_mcids {
            if self.page(*page).is_none() {
                return Err(Error::Serialize {
                    message: format!("the structure tree names page {page}, which does not exist"),
                });
            }
            let max_mcid = mcids.keys().copied().max().unwrap_or(-1);
            let mut array = Vec::with_capacity((max_mcid + 1) as usize);
            for mcid in 0..=max_mcid {
                array.push(match mcids.get(&mcid) {
                    Some(oid) => Value::Reference { oid: *oid, gen: 0 },
                    None => Value::Null,
                });
            }
            parent_tree_nums.push(Value::Integer(next_key));
            parent_tree_nums.push(Value::Array(array));
            page_keys.insert(*page, next_key);
            next_key += 1;
        }
        for (annotation_oid, elem_oid) in &tagged_annotations {
            parent_tree_nums.push(Value::Integer(next_key));
            parent_tree_nums.push(Value::Reference {
                oid: *elem_oid,
                gen: 0,
            });
            let annotation =
                self.objects
                    .get_mut(annotation_oid)
                    .ok_or_else(|| Error::Serialize {
                        message: format!("tagged annotation {annotation_oid} is missing"),
                    })?;
            let Value::Dictionary(entries) = &mut annotation.value else {
                return Err(Error::Serialize {
                    message: format!("annotation {annotation_oid} is not a dictionary"),
                });
            };
            entries.retain(|(key, _)| !matches!(key, Value::Name(name) if name == b"StructParent"));
            entries.push((Value::name(b"StructParent"), Value::Integer(next_key)));
            next_key += 1;
        }

        for (index, node) in flat.iter().enumerate() {
            let element = node.element;
            let namespace_oid = if element.mathml {
                mathml_ns_oid.unwrap_or(0)
            } else {
                pdf2_ns_oid.unwrap_or(0)
            };
            let parent_oid = node
                .parent
                .map(|parent| elem_oids[parent])
                .unwrap_or(struct_tree_oid);
            let mut kids = Vec::with_capacity(node.kids.len());
            for kid in &node.kids {
                match kid {
                    Kid::Mcid(mcid) => kids.push(Value::Integer(*mcid)),
                    Kid::Element(child_index) => kids.push(Value::Reference {
                        oid: elem_oids[*child_index],
                        gen: 0,
                    }),
                    Kid::Annotation(annotation_oid) => {
                        let page = node.page.ok_or_else(|| Error::Serialize {
                            message: format!(
                                "structure element {} tags an annotation without a page",
                                element.role
                            ),
                        })?;
                        kids.push(Value::Dictionary(vec![
                            (Value::name(b"Type"), Value::name(b"OBJR")),
                            (
                                Value::name(b"Obj"),
                                Value::Reference {
                                    oid: *annotation_oid,
                                    gen: 0,
                                },
                            ),
                            (Value::name(b"Pg"), page_reference(self, page)?),
                        ]));
                    }
                }
            }
            let mut entries = vec![
                (Value::name(b"Type"), Value::name(b"StructElem")),
                (
                    Value::name(b"S"),
                    Value::name(element.role.as_bytes().to_vec()),
                ),
                (
                    Value::name(b"NS"),
                    Value::Reference {
                        oid: namespace_oid,
                        gen: 0,
                    },
                ),
                (
                    Value::name(b"P"),
                    Value::Reference {
                        oid: parent_oid,
                        gen: 0,
                    },
                ),
                (Value::name(b"K"), Value::Array(kids)),
            ];
            if let Some(page) = node.page {
                if node
                    .kids
                    .iter()
                    .any(|kid| matches!(kid, Kid::Mcid(_) | Kid::Annotation(_)))
                {
                    entries.push((Value::name(b"Pg"), page_reference(self, page)?));
                }
            }
            if !element.refs.is_empty() {
                let mut references = Vec::with_capacity(element.refs.len());
                for ref_index in &element.refs {
                    let oid = elem_oids.get(*ref_index).ok_or_else(|| Error::Serialize {
                        message: format!("structure /Ref index {ref_index} is out of range"),
                    })?;
                    references.push(Value::Reference { oid: *oid, gen: 0 });
                }
                entries.push((Value::name(b"Ref"), Value::Array(references)));
            }
            if let Some(alt) = &element.alt {
                entries.push((Value::name(b"Alt"), text_string(alt)));
            }
            if let Some(actual_text) = &element.actual_text {
                entries.push((Value::name(b"ActualText"), text_string(actual_text)));
            }
            if let Some(lang) = &element.lang {
                entries.push((Value::name(b"Lang"), text_string(lang)));
            }
            if !element.classes.is_empty() {
                entries.push((
                    Value::name(b"C"),
                    Value::Array(
                        element
                            .classes
                            .iter()
                            .map(|class| Value::name(class.as_bytes().to_vec()))
                            .collect(),
                    ),
                ));
            }
            if let Some(attributes) = &element.attributes {
                entries.push((Value::name(b"A"), attributes.clone()));
            }
            self.insert(Object::indirect(
                Value::Dictionary(entries),
                elem_oids[index],
                0,
            ));
        }

        let mut namespaces = Vec::new();
        if let Some(oid) = pdf2_ns_oid {
            self.insert(Object::indirect(
                namespace_dictionary(PDF2_NAMESPACE),
                oid,
                0,
            ));
            namespaces.push(Value::Reference { oid, gen: 0 });
        }
        if let Some(oid) = mathml_ns_oid {
            self.insert(Object::indirect(
                namespace_dictionary(MATHML_NAMESPACE),
                oid,
                0,
            ));
            namespaces.push(Value::Reference { oid, gen: 0 });
        }

        let root_dictionary = Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"StructTreeRoot")),
            (
                Value::name(b"K"),
                Value::Array(vec![Value::Reference {
                    oid: elem_oids[0],
                    gen: 0,
                }]),
            ),
            (
                Value::name(b"ParentTree"),
                Value::Dictionary(vec![(Value::name(b"Nums"), Value::Array(parent_tree_nums))]),
            ),
            (Value::name(b"ParentTreeNextKey"), Value::Integer(next_key)),
            (Value::name(b"Namespaces"), Value::Array(namespaces)),
        ]);
        self.insert(Object::indirect(root_dictionary, struct_tree_oid, 0));

        for (page_index, key) in &page_keys {
            let page_oid = self
                .page(*page_index)
                .and_then(|page| page.oid())
                .ok_or_else(|| Error::Serialize {
                    message: format!("page {page_index} has no indirect page object"),
                })?;
            let object = self
                .objects
                .get_mut(&page_oid)
                .ok_or_else(|| Error::Serialize {
                    message: format!("page object {page_oid} is missing"),
                })?;
            let Value::Dictionary(entries) = &mut object.value else {
                return Err(Error::Serialize {
                    message: format!("page object {page_oid} is not a dictionary"),
                });
            };
            entries
                .retain(|(key, _)| !matches!(key, Value::Name(name) if name == b"StructParents"));
            entries.push((Value::name(b"StructParents"), Value::Integer(*key)));
        }

        let catalog = self
            .objects
            .get_mut(&catalog_oid)
            .ok_or_else(|| Error::Serialize {
                message: "the catalog object is missing".into(),
            })?;
        let Value::Dictionary(entries) = &mut catalog.value else {
            return Err(Error::Serialize {
                message: "the catalog is not a dictionary".into(),
            });
        };
        entries.retain(|(key, _)| {
            !matches!(key, Value::Name(name)
                if name == b"StructTreeRoot" || name == b"MarkInfo")
        });
        entries.push((
            Value::name(b"StructTreeRoot"),
            Value::Reference {
                oid: struct_tree_oid,
                gen: 0,
            },
        ));
        entries.push((
            Value::name(b"MarkInfo"),
            Value::Dictionary(vec![(Value::name(b"Marked"), Value::Boolean(true))]),
        ));
        Ok(struct_tree_oid)
    }
}

impl Document {
    /// Set the structure tree root's `/RoleMap` (s14.7.2 Table 354):
    /// each custom structure type name maps to a standard structure type.
    pub fn set_role_map(&mut self, tree_oid: i64, mappings: &[(&str, &str)]) -> Result<()> {
        let entries = structure_tree_entries(self, tree_oid)?;
        let map: Vec<(Value, Value)> = mappings
            .iter()
            .map(|(from, to)| {
                (
                    Value::name(from.as_bytes().to_vec()),
                    Value::name(to.as_bytes().to_vec()),
                )
            })
            .collect();
        entries.retain(|(key, _)| !matches!(key, Value::Name(name) if name == b"RoleMap"));
        entries.push((Value::name(b"RoleMap"), Value::Dictionary(map)));
        Ok(())
    }

    /// Set the structure tree root's `/ClassMap` (s14.7.2 Table 354):
    /// each class name maps to an attribute dictionary (or array).
    pub fn set_class_map(&mut self, tree_oid: i64, classes: &[(&str, Value)]) -> Result<()> {
        let entries = structure_tree_entries(self, tree_oid)?;
        let map: Vec<(Value, Value)> = classes
            .iter()
            .map(|(name, attributes)| (Value::name(name.as_bytes().to_vec()), attributes.clone()))
            .collect();
        entries.retain(|(key, _)| !matches!(key, Value::Name(name) if name == b"ClassMap"));
        entries.push((Value::name(b"ClassMap"), Value::Dictionary(map)));
        Ok(())
    }
}

fn structure_tree_entries(
    document: &mut Document,
    tree_oid: i64,
) -> Result<&mut Vec<(Value, Value)>> {
    let object = document
        .objects
        .get_mut(&tree_oid)
        .ok_or_else(|| Error::Serialize {
            message: format!("the structure tree root {tree_oid} is missing"),
        })?;
    match &mut object.value {
        Value::Dictionary(entries) => Ok(entries),
        _ => Err(Error::Serialize {
            message: format!("the structure tree root {tree_oid} is not a dictionary"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use crate::writer::write;

    fn one_page_document() -> Document {
        let mut document = Document::default();
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Catalog")),
                (Value::name(b"Pages"), Value::Reference { oid: 2, gen: 0 }),
            ]),
            1,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Pages")),
                (
                    Value::name(b"Kids"),
                    Value::Array(vec![Value::Reference { oid: 3, gen: 0 }]),
                ),
                (Value::name(b"Count"), Value::Integer(1)),
            ]),
            2,
            0,
        ));
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Page")),
                (Value::name(b"Parent"), Value::Reference { oid: 2, gen: 0 }),
                (
                    Value::name(b"MediaBox"),
                    Value::Array(vec![
                        Value::Integer(0),
                        Value::Integer(0),
                        Value::Integer(600),
                        Value::Integer(800),
                    ]),
                ),
            ]),
            3,
            0,
        ));
        document.trailer = Some(Value::Dictionary(vec![(
            Value::name(b"Root"),
            Value::Reference { oid: 1, gen: 0 },
        )]));
        document
    }

    fn reference(value: &Value, index: usize) -> i64 {
        match &value.get(b"K").unwrap() {
            Value::Array(items) => match &items[index] {
                Value::Reference { oid, .. } => *oid,
                other => panic!("kid {index} is not a reference: {other:?}"),
            },
            other => panic!("K is not an array: {other:?}"),
        }
    }

    #[test]
    fn a_structure_tree_wires_the_parent_tree_and_namespace() {
        let mut document = one_page_document();
        let root = StructureElement::new("Document")
            .with_page(0)
            .with_child(StructureElement::new("H1").with_mcid(0))
            .with_child(StructureElement::new("P").with_mcid(1));
        let tree_oid = document.set_structure_tree(&root).unwrap();

        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let catalog = reparsed.catalog().unwrap();
        assert_eq!(
            catalog.get(b"StructTreeRoot"),
            Some(&Value::Reference {
                oid: tree_oid,
                gen: 0
            })
        );
        assert_eq!(
            catalog.get(b"MarkInfo").unwrap().get(b"Marked"),
            Some(&Value::Boolean(true))
        );
        assert_eq!(
            reparsed.page(0).unwrap().dict().get(b"StructParents"),
            Some(&Value::Integer(0))
        );

        let tree = &reparsed.object(tree_oid, 0).unwrap().value;
        assert_eq!(tree.get(b"Type"), Some(&Value::name(b"StructTreeRoot")));
        let Value::Array(namespaces) = tree.get(b"Namespaces").unwrap() else {
            panic!("Namespaces is not an array");
        };
        assert_eq!(namespaces.len(), 1);
        let Value::Reference { oid: ns_oid, .. } = namespaces[0] else {
            panic!("namespace is not a reference");
        };
        let namespace = &reparsed.object(ns_oid, 0).unwrap().value;
        assert_eq!(
            namespace.get(b"NS").and_then(Value::as_bytes),
            Some(PDF2_NAMESPACE.as_bytes())
        );

        let document_oid = reference(tree, 0);
        let document_element = &reparsed.object(document_oid, 0).unwrap().value;
        assert_eq!(document_element.get(b"S"), Some(&Value::name(b"Document")));
        assert_eq!(
            document_element.get(b"NS"),
            Some(&Value::Reference {
                oid: ns_oid,
                gen: 0
            })
        );
        assert_eq!(
            document_element.get(b"P"),
            Some(&Value::Reference {
                oid: tree_oid,
                gen: 0
            })
        );

        let heading_oid = reference(document_element, 0);
        let heading = &reparsed.object(heading_oid, 0).unwrap().value;
        assert_eq!(heading.get(b"S"), Some(&Value::name(b"H1")));
        assert_eq!(
            heading.get(b"K"),
            Some(&Value::Array(vec![Value::Integer(0)]))
        );
        assert_eq!(
            heading.get(b"Pg"),
            Some(&Value::Reference { oid: 3, gen: 0 })
        );
        assert_eq!(
            heading.get(b"P"),
            Some(&Value::Reference {
                oid: document_oid,
                gen: 0
            })
        );

        let parent_tree = tree.get(b"ParentTree").unwrap();
        let Value::Array(nums) = parent_tree.get(b"Nums").unwrap() else {
            panic!("ParentTree /Nums is not an array");
        };
        assert_eq!(nums.len(), 2);
        assert_eq!(nums[0], Value::Integer(0));
        let Value::Array(by_mcid) = &nums[1] else {
            panic!("ParentTree value is not an array");
        };
        assert_eq!(by_mcid.len(), 2);
        assert_eq!(
            by_mcid[0],
            Value::Reference {
                oid: heading_oid,
                gen: 0
            }
        );
        let paragraph_oid = reference(document_element, 1);
        assert_eq!(
            by_mcid[1],
            Value::Reference {
                oid: paragraph_oid,
                gen: 0
            }
        );
        assert_eq!(tree.get(b"ParentTreeNextKey"), Some(&Value::Integer(1)));
    }

    #[test]
    fn mathml_fenotes_and_refs_use_their_own_namespace_and_entries() {
        let mut document = one_page_document();
        let root = StructureElement::new("Document")
            .with_page(0)
            .with_child(
                StructureElement::new("P")
                    .with_mcid(0)
                    .with_ref(5)
                    .with_alt("Body paragraph"),
            )
            .with_child(
                StructureElement::new("Formula").with_child(
                    StructureElement::mathml("math")
                        .with_child(StructureElement::mathml("mrow").with_mcid(1)),
                ),
            )
            .with_child(StructureElement::new("FENote").with_mcid(2));
        document.set_structure_tree(&root).unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let catalog = reparsed.catalog().unwrap();
        let Value::Reference { oid: tree_oid, .. } = catalog.get(b"StructTreeRoot").unwrap() else {
            panic!("no StructTreeRoot");
        };
        let tree = &reparsed.object(*tree_oid, 0).unwrap().value;
        // Namespaces: pdf2 (needed by Document) and MathML.
        let Value::Array(namespaces) = tree.get(b"Namespaces").unwrap() else {
            panic!("Namespaces");
        };
        let names: Vec<Vec<u8>> = namespaces
            .iter()
            .filter_map(|reference| match reference {
                Value::Reference { oid, .. } => reparsed
                    .object(*oid, 0)
                    .and_then(|object| object.value.get(b"NS").and_then(Value::as_bytes))
                    .map(<[u8]>::to_vec),
                _ => None,
            })
            .collect();
        assert!(names.iter().any(|n| n == PDF2_NAMESPACE.as_bytes()));
        assert!(names.iter().any(|n| n == MATHML_NAMESPACE.as_bytes()));

        let document_oid = reference(tree, 0);
        let document_element = &reparsed.object(document_oid, 0).unwrap().value;
        let paragraph_oid = reference(document_element, 0);
        let paragraph = &reparsed.object(paragraph_oid, 0).unwrap().value;
        assert_eq!(
            paragraph.get(b"Alt").and_then(Value::as_bytes),
            Some(b"Body paragraph".as_slice())
        );
        let formula_oid = reference(document_element, 1);
        let formula = &reparsed.object(formula_oid, 0).unwrap().value;
        assert_eq!(formula.get(b"S"), Some(&Value::name(b"Formula")));
        let math_oid = reference(formula, 0);
        let math_element = &reparsed.object(math_oid, 0).unwrap().value;
        assert_eq!(math_element.get(b"S"), Some(&Value::name(b"math")));
        let Value::Reference { oid: mathml_ns, .. } = math_element.get(b"NS").unwrap() else {
            panic!("math NS is not a reference");
        };
        let ns_value = &reparsed.object(*mathml_ns, 0).unwrap().value;
        assert_eq!(
            ns_value.get(b"NS").and_then(Value::as_bytes),
            Some(MATHML_NAMESPACE.as_bytes())
        );

        // The paragraph's /Ref points at the FENote element (pre-order 5).
        let fenote_oid = reference(document_element, 2);
        assert_eq!(
            paragraph.get(b"Ref"),
            Some(&Value::Array(vec![Value::Reference {
                oid: fenote_oid,
                gen: 0
            }]))
        );
        let fenote = &reparsed.object(fenote_oid, 0).unwrap().value;
        assert_eq!(fenote.get(b"S"), Some(&Value::name(b"FENote")));
    }

    #[test]
    fn a_tagged_annotation_gets_a_struct_parent_key_and_an_objr() {
        let mut document = one_page_document();
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Annot")),
                (Value::name(b"Subtype"), Value::name(b"Link")),
            ]),
            4,
            0,
        ));
        let root = StructureElement::new("Document")
            .with_page(0)
            .with_child(StructureElement::new("P").with_mcid(0))
            .with_child(StructureElement::new("Link").with_annotation(4));
        document.set_structure_tree(&root).unwrap();
        let annotation = document.object(4, 0).unwrap();
        assert_eq!(
            annotation.value.get(b"StructParent"),
            Some(&Value::Integer(1))
        );

        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let Value::Reference { oid: tree_oid, .. } =
            reparsed.catalog().unwrap().get(b"StructTreeRoot").unwrap()
        else {
            panic!("no StructTreeRoot");
        };
        let tree = &reparsed.object(*tree_oid, 0).unwrap().value;
        let Value::Array(nums) = tree.get(b"ParentTree").unwrap().get(b"Nums").unwrap() else {
            panic!("Nums");
        };
        assert_eq!(nums[0], Value::Integer(0));
        assert_eq!(nums[2], Value::Integer(1));
        let document_oid = reference(tree, 0);
        let document_element = &reparsed.object(document_oid, 0).unwrap().value;
        assert_eq!(
            nums[3],
            Value::Reference {
                oid: reference(document_element, 1),
                gen: 0
            }
        );
        let link_oid = reference(document_element, 1);
        let link = &reparsed.object(link_oid, 0).unwrap().value;
        let Value::Array(kids) = link.get(b"K").unwrap() else {
            panic!("K");
        };
        assert!(
            matches!(&kids[0], Value::Dictionary(_)),
            "OBJR is a dictionary"
        );
        assert_eq!(kids[0].get(b"Type"), Some(&Value::name(b"OBJR")));
        assert_eq!(
            kids[0].get(b"Obj"),
            Some(&Value::Reference { oid: 4, gen: 0 })
        );
    }

    #[test]
    fn a_mcid_without_a_page_is_an_error() {
        let mut document = one_page_document();
        let root =
            StructureElement::new("Document").with_child(StructureElement::new("P").with_mcid(0));
        assert!(matches!(
            document.set_structure_tree(&root),
            Err(Error::Serialize { .. })
        ));
        let root = StructureElement::new("Document")
            .with_page(7)
            .with_child(StructureElement::new("P").with_mcid(0));
        assert!(matches!(
            document.set_structure_tree(&root),
            Err(Error::Serialize { .. })
        ));
        let root = StructureElement::new("Document")
            .with_page(0)
            .with_child(StructureElement::new("P").with_mcid(0))
            .with_child(StructureElement::new("P").with_mcid(0));
        assert!(matches!(
            document.set_structure_tree(&root),
            Err(Error::Serialize { .. })
        ));
    }

    #[test]
    fn marked_content_and_artifact_write_marked_content_operators() {
        assert_eq!(
            marked_content("P", 3, "0 0 m 10 10 l S"),
            "/P <</MCID 3>> BDC\n0 0 m 10 10 l S\nEMC\n"
        );
        assert_eq!(
            artifact("0 0 10 10 re f"),
            "/Artifact BMC\n0 0 10 10 re f\nEMC\n"
        );
    }
    #[test]
    fn role_maps_class_maps_and_attributes_round_trip() {
        let mut document = one_page_document();
        let root = StructureElement::new("Document").with_page(0).with_child(
            StructureElement::new("Custom")
                .with_mcid(0)
                .with_class("Body")
                .with_attributes(Value::Dictionary(vec![
                    (Value::name(b"O"), Value::name(b"Layout")),
                    (Value::name(b"TextAlign"), Value::name(b"Center")),
                ])),
        );
        let tree_oid = document.set_structure_tree(&root).unwrap();
        document.set_role_map(tree_oid, &[("Custom", "P")]).unwrap();
        document
            .set_class_map(
                tree_oid,
                &[(
                    "Body",
                    Value::Dictionary(vec![(Value::name(b"O"), Value::name(b"Layout"))]),
                )],
            )
            .unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let tree = &reparsed.object(tree_oid, 0).unwrap().value;
        assert_eq!(
            tree.get(b"RoleMap").unwrap().get(b"Custom"),
            Some(&Value::name(b"P"))
        );
        assert_eq!(
            tree.get(b"ClassMap")
                .unwrap()
                .get(b"Body")
                .unwrap()
                .get(b"O"),
            Some(&Value::name(b"Layout"))
        );
        let document_oid = reference(tree, 0);
        let document_element = &reparsed.object(document_oid, 0).unwrap().value;
        let custom = &reparsed
            .object(reference(document_element, 0), 0)
            .unwrap()
            .value;
        assert_eq!(
            custom.get(b"C"),
            Some(&Value::Array(vec![Value::name(b"Body")]))
        );
        assert_eq!(
            custom.get(b"A").unwrap().get(b"TextAlign"),
            Some(&Value::name(b"Center"))
        );
    }
}
