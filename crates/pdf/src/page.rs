//! The page model: the `/Pages` tree, inherited page attributes, and the
//! page content streams.
//!
//! Mirrors the page-tree walk of `Pdfrb::Document::Pages` and the inheritable
//! accessors of `Pdfrb::Model::Type::Page`: `/MediaBox`, `/CropBox`,
//! `/Resources`, and `/Rotate` inherit down the page tree (s7.7.3.4), and
//! `/Contents` is either one stream or an array of streams whose payloads
//! concatenate.

use std::collections::HashSet;

use crate::error::Result;
use crate::filters;
use crate::model::{Document, Value};

/// Resolve a reference through the document; pass direct values through.
pub(crate) fn deref<'a>(document: &'a Document, value: &'a Value) -> Option<&'a Value> {
    match value {
        Value::Reference { oid, gen } => document.object(*oid, *gen).map(|object| &object.value),
        other => Some(other),
    }
}

/// A borrowed view of one page of a document.
#[derive(Clone, Copy, Debug)]
pub struct Page<'a> {
    document: &'a Document,
    dict: &'a Value,
    oid: Option<i64>,
    index: usize,
    media_box: Option<[f64; 4]>,
    crop_box: Option<[f64; 4]>,
    resources: Option<&'a Value>,
    rotate: Option<i64>,
}

impl<'a> Page<'a> {
    /// The page's zero-based position in document order.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The page dictionary's object number, when the page is an
    /// indirect object (s7.7.3.2 requires page objects to be indirect).
    pub fn oid(&self) -> Option<i64> {
        self.oid
    }

    /// The owning document.
    pub fn document(&self) -> &'a Document {
        self.document
    }

    /// The page dictionary.
    pub fn dict(&self) -> &'a Value {
        self.dict
    }

    /// The inherited `/MediaBox`, when the page tree declares one.
    pub fn media_box(&self) -> Option<[f64; 4]> {
        self.media_box
    }

    /// The inherited `/CropBox`, when the page tree declares one.
    pub fn crop_box(&self) -> Option<[f64; 4]> {
        self.crop_box
    }

    /// The inherited `/Rotate` value (degrees clockwise); zero when absent.
    pub fn rotate(&self) -> i64 {
        self.rotate.unwrap_or(0)
    }

    /// The inherited `/Resources` dictionary, when present.
    pub fn resources(&self) -> Option<&'a Value> {
        self.resources
    }

    /// Resolve an entry in one category of the page resources (`Font`,
    /// `XObject`, `ColorSpace`, `ExtGState`, ...).
    pub fn resource(&self, category: &[u8], name: &[u8]) -> Option<&'a Value> {
        resource_in(self.document, self.resources, category, name)
    }

    /// A font resource by name.
    pub fn font(&self, name: &[u8]) -> Option<&'a Value> {
        self.resource(b"Font", name)
    }

    /// An XObject resource by name.
    pub fn xobject(&self, name: &[u8]) -> Option<&'a Value> {
        self.resource(b"XObject", name)
    }

    /// A colour-space resource by name.
    pub fn color_space(&self, name: &[u8]) -> Option<&'a Value> {
        self.resource(b"ColorSpace", name)
    }

    /// An extended graphics-state resource by name.
    pub fn ext_gstate(&self, name: &[u8]) -> Option<&'a Value> {
        self.resource(b"ExtGState", name)
    }

    /// The page's content-stream objects, resolved and in order. `/Contents`
    /// may be a single stream or an array of streams (s7.7.3.3).
    pub fn content_streams(&self) -> Vec<&'a Value> {
        let Some(contents) = self.dict.get(b"Contents") else {
            return Vec::new();
        };
        let Some(resolved) = deref(self.document, contents) else {
            return Vec::new();
        };
        let mut streams = Vec::new();
        match resolved {
            Value::Array(items) => {
                for item in items {
                    if let Some(stream @ Value::Stream { .. }) = deref(self.document, item) {
                        streams.push(stream);
                    }
                }
            }
            Value::Stream { .. } => streams.push(resolved),
            _ => {}
        }
        streams
    }

    /// The concatenated, filter-decoded content stream bytes.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::Filter`] when a content stream carries a
    /// filter this crate cannot decode.
    pub fn content_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for stream in self.content_streams() {
            if let Value::Stream { dict, bytes } = stream {
                out.extend(filters::decode_stream(dict, bytes)?);
            }
        }
        Ok(out)
    }
}

/// Resolve `category / name` out of a resource dictionary.
pub fn resource_in<'a>(
    document: &'a Document,
    resources: Option<&'a Value>,
    category: &[u8],
    name: &[u8],
) -> Option<&'a Value> {
    let resources = resources?;
    let category_value = resources.get(category)?;
    let category_dict = deref(document, category_value)?;
    let entry = category_dict.get(name)?;
    deref(document, entry)
}

#[derive(Clone, Copy, Default)]
struct Inherited<'a> {
    media_box: Option<[f64; 4]>,
    crop_box: Option<[f64; 4]>,
    resources: Option<&'a Value>,
    rotate: Option<i64>,
}

impl Document {
    /// The document catalog (the trailer's `/Root`), when resolvable.
    pub fn catalog(&self) -> Option<&Value> {
        let trailer = self.trailer.as_ref()?;
        let root = trailer.get(b"Root")?;
        deref(self, root)
    }

    /// Walk the page tree and collect the pages in document order.
    ///
    /// Mirrors `Pdfrb::Document::Pages#each`: `/Pages` nodes recurse into
    /// `/Kids`; every other dictionary node is treated as a page (best
    /// effort). A cycle through indirect references is cut off.
    pub fn pages(&self) -> Vec<Page<'_>> {
        let mut pages = Vec::new();
        let Some(catalog) = self.catalog() else {
            return pages;
        };
        let Some(pages_value) = catalog.get(b"Pages") else {
            return pages;
        };
        let mut seen = HashSet::new();
        walk(
            self,
            pages_value,
            Inherited::default(),
            &mut pages,
            &mut seen,
            0,
        );
        pages
    }

    /// The page at `index` in document order.
    pub fn page(&self, index: usize) -> Option<Page<'_>> {
        self.pages().into_iter().nth(index)
    }
}

fn walk<'a>(
    document: &'a Document,
    value: &'a Value,
    inherited: Inherited<'a>,
    out: &mut Vec<Page<'a>>,
    seen: &mut HashSet<i64>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let mut inserted: Option<i64> = None;
    let node = match value {
        Value::Reference { oid, gen } => {
            if !seen.insert(*oid) {
                return;
            }
            inserted = Some(*oid);
            match document.object(*oid, *gen) {
                Some(object) => &object.value,
                None => {
                    seen.remove(oid);
                    return;
                }
            }
        }
        other => other,
    };
    if !matches!(node, Value::Dictionary(_)) {
        if let Some(oid) = inserted {
            seen.remove(&oid);
        }
        return;
    }

    let mut next = inherited;
    if let Some(rect) = rect_entry(document, node, b"MediaBox") {
        next.media_box = Some(rect);
    }
    if let Some(rect) = rect_entry(document, node, b"CropBox") {
        next.crop_box = Some(rect);
    }
    if let Some(resources) = node.get(b"Resources").and_then(|v| deref(document, v)) {
        next.resources = Some(resources);
    }
    if let Some(rotate) = node
        .get(b"Rotate")
        .and_then(|v| deref(document, v))
        .and_then(integer_of)
    {
        next.rotate = Some(rotate);
    }

    let kind = node
        .get(b"Type")
        .and_then(|v| deref(document, v))
        .and_then(name_of);
    if kind == Some(b"Pages".as_slice()) {
        if let Some(Value::Array(items)) = node.get(b"Kids").and_then(|v| deref(document, v)) {
            for kid in items {
                walk(document, kid, next, out, seen, depth + 1);
            }
        }
    } else {
        let index = out.len();
        out.push(Page {
            document,
            dict: node,
            oid: inserted,
            index,
            media_box: next.media_box,
            crop_box: next.crop_box,
            resources: next.resources,
            rotate: next.rotate,
        });
    }

    if let Some(oid) = inserted {
        seen.remove(&oid);
    }
}

fn name_of(value: &Value) -> Option<&[u8]> {
    match value {
        Value::Name(name) => Some(name),
        _ => None,
    }
}

fn integer_of(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(number) => Some(*number),
        Value::Real(number) if number.fract() == 0.0 => Some(*number as i64),
        _ => None,
    }
}

fn numbers_of(document: &Document, value: &Value) -> Option<Vec<f64>> {
    let value = deref(document, value)?;
    let Value::Array(items) = value else {
        return None;
    };
    let mut numbers = Vec::with_capacity(items.len());
    for item in items {
        match deref(document, item)? {
            Value::Integer(number) => numbers.push(*number as f64),
            Value::Real(number) => numbers.push(*number),
            _ => return None,
        }
    }
    Some(numbers)
}

fn rect_entry(document: &Document, dict: &Value, key: &[u8]) -> Option<[f64; 4]> {
    let value = dict.get(key)?;
    let numbers = numbers_of(document, value)?;
    match numbers.as_slice() {
        [a, b, c, d] => Some([*a, *b, *c, *d]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Object;

    fn dict(entries: Vec<(&str, Value)>) -> Value {
        Value::Dictionary(
            entries
                .into_iter()
                .map(|(key, value)| (Value::name(key.as_bytes()), value))
                .collect(),
        )
    }

    fn document_with_pages() -> Document {
        let mut document = Document::default();
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Catalog")),
                ("Pages", Value::Reference { oid: 2, gen: 0 }),
            ]),
            1,
            0,
        ));
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Pages")),
                (
                    "MediaBox",
                    Value::Array(vec![
                        Value::Integer(0),
                        Value::Integer(0),
                        Value::Integer(400),
                        Value::Integer(600),
                    ]),
                ),
                (
                    "Kids",
                    Value::Array(vec![
                        Value::Reference { oid: 3, gen: 0 },
                        Value::Reference { oid: 4, gen: 0 },
                    ]),
                ),
                ("Count", Value::Integer(2)),
            ]),
            2,
            0,
        ));
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Page")),
                ("Contents", Value::Reference { oid: 5, gen: 0 }),
            ]),
            3,
            0,
        ));
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Page")),
                (
                    "MediaBox",
                    Value::Array(vec![
                        Value::Integer(0),
                        Value::Integer(0),
                        Value::Integer(200),
                        Value::Integer(100),
                    ]),
                ),
            ]),
            4,
            0,
        ));
        document.insert(Object::indirect(
            Value::Stream {
                dict: Vec::new(),
                bytes: b"1 0 0 1 0 0 cm".to_vec(),
            },
            5,
            0,
        ));
        document.trailer = Some(dict(vec![
            ("Root", Value::Reference { oid: 1, gen: 0 }),
            ("Size", Value::Integer(6)),
        ]));
        document
    }

    #[test]
    fn pages_walk_inherits_media_box() {
        let document = document_with_pages();
        let pages = document.pages();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].media_box(), Some([0.0, 0.0, 400.0, 600.0]));
        assert_eq!(pages[1].media_box(), Some([0.0, 0.0, 200.0, 100.0]));
        assert_eq!(pages[0].index(), 0);
        assert_eq!(pages[1].index(), 1);
    }

    #[test]
    fn content_bytes_concatenate_stream_arrays() {
        let mut document = document_with_pages();
        document.insert(Object::indirect(
            Value::Stream {
                dict: Vec::new(),
                bytes: b"second".to_vec(),
            },
            6,
            0,
        ));
        document.insert(Object::indirect(
            dict(vec![(
                "Contents",
                Value::Array(vec![
                    Value::Reference { oid: 5, gen: 0 },
                    Value::Reference { oid: 6, gen: 0 },
                ]),
            )]),
            3,
            0,
        ));
        let pages = document.pages();
        assert_eq!(pages[0].content_bytes().unwrap(), b"1 0 0 1 0 0 cmsecond");
    }

    #[test]
    fn a_cycle_in_the_page_tree_terminates() {
        let mut document = document_with_pages();
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Pages")),
                (
                    "Kids",
                    Value::Array(vec![Value::Reference { oid: 8, gen: 0 }]),
                ),
            ]),
            7,
            0,
        ));
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Pages")),
                (
                    "Kids",
                    Value::Array(vec![Value::Reference { oid: 7, gen: 0 }]),
                ),
            ]),
            8,
            0,
        ));
        document.insert(Object::indirect(
            dict(vec![
                ("Type", Value::name(b"Catalog")),
                ("Pages", Value::Reference { oid: 8, gen: 0 }),
            ]),
            1,
            0,
        ));
        assert!(document.pages().is_empty());
    }
}
