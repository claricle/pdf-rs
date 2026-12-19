//! Document-level navigation for the writer: destinations (s12.3.2),
//! named destinations (s12.3.2.4), link annotations (s12.5.6.5) and the
//! document outline (s12.3.3).
//!
//! Every entry point edits a [`Document`]'s object graph in place — the
//! new objects land in `document.objects` and the catalog / page
//! dictionaries point at them — so [`crate::writer::write`] serializes
//! the result like any other document.

use crate::error::{Error, Result};
use crate::model::{Document, Object, Value};

/// A destination fit: the second element of an explicit destination
/// array (s12.3.2, Table 149) and the view parameters that follow it.
#[derive(Debug, Clone, PartialEq)]
pub enum Fit {
    /// `/XYZ left top zoom` — position (left, top) at the upper-left
    /// corner and magnify by `zoom`. `None` is `null` in the file: keep
    /// the current value unchanged.
    Xyz {
        left: Option<f64>,
        top: Option<f64>,
        zoom: Option<f64>,
    },
    /// `/Fit` — fit the whole page in the window.
    Fit,
    /// `/FitH top` — fit the page width, top edge at `top`.
    FitH { top: Option<f64> },
    /// `/FitV left` — fit the page height, left edge at `left`.
    FitV { left: Option<f64> },
    /// `/FitR left bottom right top` — fit the rectangle in the window.
    FitR {
        left: f64,
        bottom: f64,
        right: f64,
        top: f64,
    },
    /// `/FitB` — fit the page's bounding box in the window.
    FitB,
    /// `/FitBH top` — fit the bounding box width, top edge at `top`.
    FitBH { top: Option<f64> },
    /// `/FitBV left` — fit the bounding box height, left edge at `left`.
    FitBV { left: Option<f64> },
}

impl Fit {
    /// The fit name and its parameters, as they follow the page
    /// reference in the destination array.
    fn elements(&self) -> Vec<Value> {
        let name = |text: &[u8]| Value::name(text.to_vec());
        let number = |value: Option<f64>| value.map_or(Value::Null, Value::Real);
        match self {
            Fit::Xyz { left, top, zoom } => {
                vec![name(b"XYZ"), number(*left), number(*top), number(*zoom)]
            }
            Fit::Fit => vec![name(b"Fit")],
            Fit::FitH { top } => vec![name(b"FitH"), number(*top)],
            Fit::FitV { left } => vec![name(b"FitV"), number(*left)],
            Fit::FitR {
                left,
                bottom,
                right,
                top,
            } => vec![
                name(b"FitR"),
                number(Some(*left)),
                number(Some(*bottom)),
                number(Some(*right)),
                number(Some(*top)),
            ],
            Fit::FitB => vec![name(b"FitB")],
            Fit::FitBH { top } => vec![name(b"FitBH"), number(*top)],
            Fit::FitBV { left } => vec![name(b"FitBV"), number(*left)],
        }
    }
}

/// An explicit destination (s12.3.2.2): a page plus the view fit.
#[derive(Debug, Clone, PartialEq)]
pub struct Destination {
    /// Zero-based page index in document order.
    pub page: usize,
    /// How the page is fitted in the window.
    pub fit: Fit,
}

impl Destination {
    /// A destination on page `page` (zero-based) with fit `fit`.
    pub fn new(page: usize, fit: Fit) -> Self {
        Self { page, fit }
    }

    /// A destination that fits the whole page (`/Fit`).
    pub fn page(page: usize) -> Self {
        Self::new(page, Fit::Fit)
    }

    /// A destination that fits the page width (`/FitH`).
    pub fn fit_h(page: usize, top: impl Into<Option<f64>>) -> Self {
        Self::new(page, Fit::FitH { top: top.into() })
    }

    /// A destination that fits the page height (`/FitV`).
    pub fn fit_v(page: usize, left: impl Into<Option<f64>>) -> Self {
        Self::new(page, Fit::FitV { left: left.into() })
    }

    /// A destination at position (left, top) with a zoom (`/XYZ`).
    pub fn xyz(
        page: usize,
        left: impl Into<Option<f64>>,
        top: impl Into<Option<f64>>,
        zoom: impl Into<Option<f64>>,
    ) -> Self {
        Self::new(
            page,
            Fit::Xyz {
                left: left.into(),
                top: top.into(),
                zoom: zoom.into(),
            },
        )
    }

    /// The destination array with `page_ref` as its first element.
    pub fn array(&self, page_ref: Value) -> Value {
        let mut items = vec![page_ref];
        items.extend(self.fit.elements());
        Value::Array(items)
    }

    /// The destination array resolved against `document`: the page index
    /// becomes an indirect reference to the page object.
    pub fn to_value(&self, document: &Document) -> Option<Value> {
        let page = document.page(self.page)?;
        let oid = page.oid()?;
        let gen = document.object(oid, 0).map_or(0, |object| object.gen);
        Some(self.array(Value::Reference { oid, gen }))
    }
}

/// A text string (s7.9.2.2): literal for ASCII, UTF-16BE with a byte
/// order mark otherwise.
pub fn text_string(text: &str) -> Value {
    if text.is_ascii() {
        Value::LiteralString(text.as_bytes().to_vec())
    } else {
        let mut bytes = Vec::with_capacity(2 + text.len() * 2);
        bytes.extend_from_slice(&[0xFE, 0xFF]);
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        Value::HexString(bytes)
    }
}

/// A link annotation highlight mode (`/H`, s12.5.6.5 Table 176).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    /// `N` — no highlighting.
    None,
    /// `I` — invert the annotation rectangle (the default).
    Invert,
    /// `O` — invert the border.
    Outline,
    /// `P` — display the annotation pushed below the page.
    Push,
}

impl Highlight {
    fn name(self) -> Value {
        let raw: &[u8] = match self {
            Highlight::None => b"N",
            Highlight::Invert => b"I",
            Highlight::Outline => b"O",
            Highlight::Push => b"P",
        };
        Value::name(raw.to_vec())
    }
}

/// The page tab order (`/Tabs`, s12.5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabOrder {
    /// `R` — row order.
    Row,
    /// `C` — column order.
    Column,
    /// `S` — structure order.
    Structure,
    /// `A` — annotation array order (PDF 2.0).
    Array,
    /// `W` — widget order (PDF 2.0).
    Widget,
}

impl TabOrder {
    fn name(self) -> Value {
        let raw: &[u8] = match self {
            TabOrder::Row => b"R",
            TabOrder::Column => b"C",
            TabOrder::Structure => b"S",
            TabOrder::Array => b"A",
            TabOrder::Widget => b"W",
        };
        Value::name(raw.to_vec())
    }
}

/// What happens when a link annotation or outline item is activated.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget {
    /// An explicit destination in this document (`/Dest [page /Fit ...]`).
    Destination(Destination),
    /// A named destination resolved through the catalog `/Names /Dests`
    /// name tree (`/Dest (name)`).
    NamedDestination(Vec<u8>),
    /// A URI action (`/A << /S /URI /URI (...) >>`).
    Uri(String),
}

impl LinkTarget {
    /// The `/Dest` or `/A` entries for this target, resolved against
    /// `document`.
    fn entries(&self, document: &Document) -> Result<Vec<(Value, Value)>> {
        match self {
            LinkTarget::Destination(destination) => {
                let array = destination
                    .to_value(document)
                    .ok_or_else(|| Error::Serialize {
                        message: format!(
                            "destination page {} is out of range or direct",
                            destination.page
                        ),
                    })?;
                Ok(vec![(Value::name(b"Dest"), array)])
            }
            LinkTarget::NamedDestination(name) => Ok(vec![(
                Value::name(b"Dest"),
                Value::LiteralString(name.clone()),
            )]),
            LinkTarget::Uri(uri) => Ok(vec![(
                Value::name(b"A"),
                Value::Dictionary(vec![
                    (Value::name(b"Type"), Value::name(b"Action")),
                    (Value::name(b"S"), Value::name(b"URI")),
                    (Value::name(b"URI"), Value::string(uri.as_bytes())),
                ]),
            )]),
        }
    }
}

/// A link annotation (s12.5.6.5).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkAnnotation {
    /// `/Rect` — `[llx lly urx ury]` in default user space.
    pub rect: [f64; 4],
    /// What activation does.
    pub target: LinkTarget,
    /// `/Contents` — the alternative description.
    pub contents: Option<String>,
    /// `/Border` — horizontal radius, vertical radius, border width.
    pub border: Option<[f64; 3]>,
    /// `/H` — highlighting mode (default `Invert`).
    pub highlight: Option<Highlight>,
    /// `/StructParent` — the key of the annotation in the structure
    /// tree's parent tree (s12.5.2 Table 166).
    pub struct_parent: Option<i64>,
    /// `/QuadPoints` — 8×n numbers, one quadrilateral per four points.
    pub quad_points: Option<Vec<f64>>,
}

impl LinkAnnotation {
    /// A link annotation over `rect` (a rectangle `[llx lly urx ury]`).
    pub fn new(rect: [f64; 4], target: LinkTarget) -> Self {
        Self {
            rect,
            target,
            contents: None,
            border: None,
            highlight: None,
            struct_parent: None,
            quad_points: None,
        }
    }

    /// Set `/Contents`.
    pub fn with_contents(mut self, contents: impl Into<String>) -> Self {
        self.contents = Some(contents.into());
        self
    }

    /// Set `/Border` to `[horizontal vertical width]`.
    pub fn with_border(mut self, border: [f64; 3]) -> Self {
        self.border = Some(border);
        self
    }

    /// Set `/H`.
    pub fn with_highlight(mut self, highlight: Highlight) -> Self {
        self.highlight = Some(highlight);
        self
    }

    /// Set `/StructParent`.
    pub fn with_struct_parent(mut self, struct_parent: i64) -> Self {
        self.struct_parent = Some(struct_parent);
        self
    }

    /// Set `/QuadPoints`.
    pub fn with_quad_points(mut self, quad_points: Vec<f64>) -> Self {
        self.quad_points = Some(quad_points);
        self
    }

    /// The annotation dictionary (without the page `/P` entry, which
    /// [`Document::add_link_annotation`] supplies).
    fn dictionary(&self, document: &Document) -> Result<Vec<(Value, Value)>> {
        let mut entries = vec![
            (Value::name(b"Type"), Value::name(b"Annot")),
            (Value::name(b"Subtype"), Value::name(b"Link")),
            (
                Value::name(b"Rect"),
                Value::Array(self.rect.iter().map(|v| Value::Real(*v)).collect()),
            ),
        ];
        entries.extend(self.target.entries(document)?);
        if let Some(contents) = &self.contents {
            entries.push((Value::name(b"Contents"), text_string(contents)));
        }
        if let Some(border) = self.border {
            entries.push((
                Value::name(b"Border"),
                Value::Array(border.iter().map(|v| Value::Real(*v)).collect()),
            ));
        }
        if let Some(highlight) = self.highlight {
            entries.push((Value::name(b"H"), highlight.name()));
        }
        if let Some(struct_parent) = self.struct_parent {
            entries.push((Value::name(b"StructParent"), Value::Integer(struct_parent)));
        }
        if let Some(quad_points) = &self.quad_points {
            entries.push((
                Value::name(b"QuadPoints"),
                Value::Array(quad_points.iter().map(|v| Value::Real(*v)).collect()),
            ));
        }
        Ok(entries)
    }
}

/// One outline item of the document outline tree (s12.3.3).
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineItem {
    /// `/Title` — the text shown in the outline pane.
    pub title: String,
    /// `/Dest` or `/A` — what activation does.
    pub target: Option<LinkTarget>,
    /// Immediate children in display order.
    pub children: Vec<OutlineItem>,
    /// Whether the item starts open (its children visible).
    pub open: bool,
}

impl OutlineItem {
    /// A leaf outline item with no destination.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            target: None,
            children: Vec::new(),
            open: true,
        }
    }

    /// Set the destination or action.
    pub fn with_target(mut self, target: LinkTarget) -> Self {
        self.target = Some(target);
        self
    }

    /// Append a child item.
    pub fn with_child(mut self, child: OutlineItem) -> Self {
        self.children.push(child);
        self
    }

    /// Start the item closed.
    pub fn closed(mut self) -> Self {
        self.open = false;
        self
    }

    /// The item's `/Count` when it has children (s12.3.3 Table 151):
    /// positive when open — the sum of the visible descendants — and the
    /// negative of that value when closed.
    fn count(&self) -> Option<i64> {
        if self.children.is_empty() {
            return None;
        }
        let mut visible: i64 = self.children.len() as i64;
        for child in &self.children {
            if let Some(count) = child.count() {
                if count > 0 {
                    visible += count;
                }
            }
        }
        Some(if self.open { visible } else { -visible })
    }
}

fn next_oid(document: &Document) -> i64 {
    document.objects.keys().copied().max().unwrap_or(0) + 1
}

fn catalog_oid(document: &Document) -> Result<i64> {
    match document.trailer.as_ref().and_then(|t| t.get(b"Root")) {
        Some(Value::Reference { oid, .. }) => Ok(*oid),
        _ => Err(Error::Serialize {
            message: "the document has no trailer /Root reference".into(),
        }),
    }
}

fn catalog_entries_mut(document: &mut Document) -> Result<&mut Vec<(Value, Value)>> {
    let oid = catalog_oid(document)?;
    match document
        .objects
        .get_mut(&oid)
        .map(|object| &mut object.value)
    {
        Some(Value::Dictionary(entries)) => Ok(entries),
        _ => Err(Error::Serialize {
            message: "the document catalog is missing or not a dictionary".into(),
        }),
    }
}

fn push_unique(entries: &mut Vec<(Value, Value)>, key: &[u8], value: Value) {
    entries.retain(|(existing, _)| !matches!(existing, Value::Name(name) if name == key));
    entries.push((Value::name(key.to_vec()), value));
}

impl Document {
    /// Append a link annotation to the page at `page` (zero-based) and
    /// return the annotation's object number (s12.5.6.5).
    ///
    /// The annotation is added to the page's `/Annots` array and its
    /// `/P` entry references the page object.
    pub fn add_link_annotation(&mut self, page: usize, link: &LinkAnnotation) -> Result<i64> {
        let oid = self
            .page(page)
            .and_then(|page| page.oid())
            .ok_or_else(|| Error::Serialize {
                message: format!("page {page} is out of range or is not an indirect object"),
            })?;
        let gen = self.object(oid, 0).map_or(0, |object| object.gen);
        let mut entries = link.dictionary(self)?;
        entries.push((Value::name(b"P"), Value::Reference { oid, gen }));
        let annotation_oid = next_oid(self);
        self.insert(Object::indirect(
            Value::Dictionary(entries),
            annotation_oid,
            0,
        ));
        let reference = Value::Reference {
            oid: annotation_oid,
            gen: 0,
        };

        let page_object = self.objects.get_mut(&oid).ok_or_else(|| Error::Serialize {
            message: format!("page object {oid} disappeared"),
        })?;
        let Value::Dictionary(page_entries) = &mut page_object.value else {
            return Err(Error::Serialize {
                message: format!("page object {oid} is not a dictionary"),
            });
        };
        match page_entries
            .iter_mut()
            .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Annots"))
        {
            Some((_, Value::Array(annotations))) => annotations.push(reference),
            Some((
                _,
                Value::Reference {
                    oid: annots_oid, ..
                },
            )) => {
                let annots_oid = *annots_oid;
                match self
                    .objects
                    .get_mut(&annots_oid)
                    .map(|object| &mut object.value)
                {
                    Some(Value::Array(annotations)) => annotations.push(reference),
                    _ => {
                        return Err(Error::Serialize {
                            message: format!("/Annots object {annots_oid} is not an array"),
                        })
                    }
                }
            }
            Some(_) => {
                return Err(Error::Serialize {
                    message: "the page's /Annots is neither an array nor a reference".into(),
                })
            }
            None => page_entries.push((Value::name(b"Annots"), Value::Array(vec![reference]))),
        }
        Ok(annotation_oid)
    }

    /// Set the page's `/Tabs` tab order (s12.5.1).
    pub fn set_page_tab_order(&mut self, page: usize, order: TabOrder) -> Result<()> {
        let oid = self
            .page(page)
            .and_then(|page| page.oid())
            .ok_or_else(|| Error::Serialize {
                message: format!("page {page} is out of range or is not an indirect object"),
            })?;
        let object = self.objects.get_mut(&oid).ok_or_else(|| Error::Serialize {
            message: format!("page object {oid} disappeared"),
        })?;
        match &mut object.value {
            Value::Dictionary(entries) => {
                push_unique(entries, b"Tabs", order.name());
                Ok(())
            }
            _ => Err(Error::Serialize {
                message: format!("page object {oid} is not a dictionary"),
            }),
        }
    }

    /// Register named destinations in the catalog's `/Names /Dests`
    /// name tree (s12.3.2.4, s7.9.6). Entries are stored in byte order
    /// as the name tree requires. Returns the name tree's object number.
    pub fn set_named_destinations(
        &mut self,
        entries: &[(String, Destination)],
    ) -> Result<Option<i64>> {
        if entries.is_empty() {
            return Ok(None);
        }
        let mut resolved: Vec<(Vec<u8>, Value)> = Vec::with_capacity(entries.len());
        for (name, destination) in entries {
            let value = destination.to_value(self).ok_or_else(|| Error::Serialize {
                message: format!(
                    "named destination {name:?}: page {} is out of range or direct",
                    destination.page
                ),
            })?;
            resolved.push((name.as_bytes().to_vec(), value));
        }
        resolved.sort_by(|a, b| a.0.cmp(&b.0));

        let mut names = Vec::with_capacity(resolved.len() * 2);
        for (name, destination) in resolved {
            names.push(Value::LiteralString(name));
            names.push(destination);
        }
        let tree_oid = next_oid(self);
        self.insert(Object::indirect(
            Value::Dictionary(vec![(Value::name(b"Names"), Value::Array(names))]),
            tree_oid,
            0,
        ));

        let catalog = catalog_entries_mut(self)?;
        let mut names_entries = match catalog
            .iter()
            .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Names"))
            .map(|(_, value)| value)
        {
            Some(Value::Dictionary(entries)) => entries.clone(),
            _ => Vec::new(),
        };
        push_unique(
            &mut names_entries,
            b"Dests",
            Value::Reference {
                oid: tree_oid,
                gen: 0,
            },
        );
        push_unique(catalog, b"Names", Value::Dictionary(names_entries));
        Ok(Some(tree_oid))
    }

    /// Write the document outline (s12.3.3) into the catalog and return
    /// the outline dictionary's object number (`None` when `items` is
    /// empty, in which case no `/Outlines` entry is written).
    pub fn set_outline(&mut self, items: &[OutlineItem]) -> Result<Option<i64>> {
        if items.is_empty() {
            return Ok(None);
        }
        let root_oid = next_oid(self);
        let mut next = root_oid + 1;
        let (first, last) = self.build_outline_level(root_oid, items, &mut next)?;
        let mut root = vec![(Value::name(b"Type"), Value::name(b"Outlines"))];
        root.push((
            Value::name(b"First"),
            Value::Reference { oid: first, gen: 0 },
        ));
        root.push((Value::name(b"Last"), Value::Reference { oid: last, gen: 0 }));
        let count: i64 = items
            .iter()
            .map(|item| 1 + item.count().filter(|count| *count > 0).unwrap_or(0))
            .sum();
        if count > 0 {
            root.push((Value::name(b"Count"), Value::Integer(count)));
        }
        self.insert(Object::indirect(Value::Dictionary(root), root_oid, 0));
        let catalog = catalog_entries_mut(self)?;
        push_unique(
            catalog,
            b"Outlines",
            Value::Reference {
                oid: root_oid,
                gen: 0,
            },
        );
        Ok(Some(root_oid))
    }

    /// Emit one outline level: a doubly-linked list of items under
    /// `parent` (an outline or outline item object number). Returns the
    /// object numbers of the first and last items.
    fn build_outline_level(
        &mut self,
        parent: i64,
        items: &[OutlineItem],
        next_oid: &mut i64,
    ) -> Result<(i64, i64)> {
        let oids: Vec<i64> = (0..items.len())
            .map(|_| {
                let oid = *next_oid;
                *next_oid += 1;
                oid
            })
            .collect();
        for (index, item) in items.iter().enumerate() {
            let mut entries = vec![
                (Value::name(b"Title"), text_string(&item.title)),
                (
                    Value::name(b"Parent"),
                    Value::Reference {
                        oid: parent,
                        gen: 0,
                    },
                ),
            ];
            if index > 0 {
                entries.push((
                    Value::name(b"Prev"),
                    Value::Reference {
                        oid: oids[index - 1],
                        gen: 0,
                    },
                ));
            }
            if index + 1 < items.len() {
                entries.push((
                    Value::name(b"Next"),
                    Value::Reference {
                        oid: oids[index + 1],
                        gen: 0,
                    },
                ));
            }
            if let Some(target) = &item.target {
                entries.extend(target.entries(self)?);
            }
            if !item.children.is_empty() {
                let (first, last) =
                    self.build_outline_level(oids[index], &item.children, next_oid)?;
                entries.push((
                    Value::name(b"First"),
                    Value::Reference { oid: first, gen: 0 },
                ));
                entries.push((Value::name(b"Last"), Value::Reference { oid: last, gen: 0 }));
            }
            if let Some(count) = item.count() {
                entries.push((Value::name(b"Count"), Value::Integer(count)));
            }
            self.insert(Object::indirect(Value::Dictionary(entries), oids[index], 0));
        }
        Ok((oids[0], oids[oids.len() - 1]))
    }
}

/// The numbering style of a page-label range (`/S`, s12.4.2 Table 161).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLabelStyle {
    /// `D` — decimal Arabic numerals.
    Decimal,
    /// `R` — uppercase Roman numerals.
    RomanUpper,
    /// `r` — lowercase Roman numerals.
    RomanLower,
    /// `A` — uppercase letters.
    LettersUpper,
    /// `a` — lowercase letters.
    LettersLower,
    /// No `/S` entry: the label is the prefix alone.
    PrefixOnly,
}

impl PageLabelStyle {
    fn name(self) -> Option<Value> {
        let raw: &[u8] = match self {
            PageLabelStyle::Decimal => b"D",
            PageLabelStyle::RomanUpper => b"R",
            PageLabelStyle::RomanLower => b"r",
            PageLabelStyle::LettersUpper => b"A",
            PageLabelStyle::LettersLower => b"a",
            PageLabelStyle::PrefixOnly => return None,
        };
        Some(Value::name(raw.to_vec()))
    }
}

/// One labelling range (s12.4.2): the pages from `start` (a zero-based
/// page index) up to the next range use `style`, `prefix` and
/// `start_number`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLabelRange {
    /// The zero-based index of the first page in the range.
    pub start: usize,
    /// The numbering style of the numeric portion.
    pub style: PageLabelStyle,
    /// The label prefix.
    pub prefix: String,
    /// `/St` — the first numeric value; `None` means the default 1.
    pub start_number: Option<i64>,
}

impl PageLabelRange {
    /// A range starting at page `start` with numbering `style`.
    pub fn new(start: usize, style: PageLabelStyle) -> Self {
        Self {
            start,
            style,
            prefix: String::new(),
            start_number: None,
        }
    }

    /// Set the label prefix (`/P`).
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// Set the first numeric value (`/St`, at least 1).
    pub fn with_start_number(mut self, start_number: i64) -> Self {
        self.start_number = Some(start_number);
        self
    }

    fn dictionary(&self) -> Value {
        let mut entries = vec![(Value::name(b"Type"), Value::name(b"PageLabel"))];
        if let Some(style) = self.style.name() {
            entries.push((Value::name(b"S"), style));
        }
        if !self.prefix.is_empty() {
            entries.push((Value::name(b"P"), text_string(&self.prefix)));
        }
        if let Some(start_number) = self.start_number {
            entries.push((Value::name(b"St"), Value::Integer(start_number)));
        }
        Value::Dictionary(entries)
    }
}

impl Document {
    /// Set the catalog `/PageLabels` number tree (s12.4.2): each range
    /// starts at its zero-based page index. The ranges are sorted by
    /// start; a range must begin at page 0 and `/St` values must be at
    /// least 1.
    pub fn set_page_labels(&mut self, ranges: &[PageLabelRange]) -> Result<()> {
        if ranges.is_empty() {
            return Err(Error::Serialize {
                message: "page labels need at least a range beginning at page 0".into(),
            });
        }
        if !ranges.iter().any(|range| range.start == 0) {
            return Err(Error::Serialize {
                message: "the page-label number tree needs a range at page 0".into(),
            });
        }
        if ranges
            .iter()
            .any(|range| range.start_number.is_some_and(|number| number < 1))
        {
            return Err(Error::Serialize {
                message: "a page-label /St value must be at least 1".into(),
            });
        }
        let mut sorted: Vec<&PageLabelRange> = ranges.iter().collect();
        sorted.sort_by_key(|range| range.start);
        let mut nums = Vec::with_capacity(sorted.len() * 2);
        for range in sorted {
            nums.push(Value::Integer(range.start as i64));
            nums.push(range.dictionary());
        }
        let catalog = catalog_entries_mut(self)?;
        push_unique(
            catalog,
            b"PageLabels",
            Value::Dictionary(vec![(Value::name(b"Nums"), Value::Array(nums))]),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use crate::writer::write;

    fn two_page_document() -> Document {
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
                    Value::Array(vec![
                        Value::Reference { oid: 3, gen: 0 },
                        Value::Reference { oid: 4, gen: 0 },
                    ]),
                ),
                (Value::name(b"Count"), Value::Integer(2)),
            ]),
            2,
            0,
        ));
        for oid in [3, 4] {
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
                oid,
                0,
            ));
        }
        document.trailer = Some(Value::Dictionary(vec![(
            Value::name(b"Root"),
            Value::Reference { oid: 1, gen: 0 },
        )]));
        document
    }

    #[test]
    fn destination_arrays_follow_table_149() {
        let document = two_page_document();
        let xyz = Destination::xyz(1, Some(0.0), Some(800.0), None);
        assert_eq!(
            xyz.to_value(&document),
            Some(Value::Array(vec![
                Value::Reference { oid: 4, gen: 0 },
                Value::name(b"XYZ"),
                Value::Real(0.0),
                Value::Real(800.0),
                Value::Null,
            ]))
        );
        let fit = Destination::page(0);
        assert_eq!(
            fit.to_value(&document),
            Some(Value::Array(vec![
                Value::Reference { oid: 3, gen: 0 },
                Value::name(b"Fit"),
            ]))
        );
        let fit_r = Destination::new(
            0,
            Fit::FitR {
                left: 1.0,
                bottom: 2.0,
                right: 3.0,
                top: 4.0,
            },
        );
        assert_eq!(
            fit_r.to_value(&document),
            Some(Value::Array(vec![
                Value::Reference { oid: 3, gen: 0 },
                Value::name(b"FitR"),
                Value::Real(1.0),
                Value::Real(2.0),
                Value::Real(3.0),
                Value::Real(4.0),
            ]))
        );
        let out_of_range = Destination::page(9);
        assert_eq!(out_of_range.to_value(&document), None);
    }

    #[test]
    fn a_link_annotation_lands_in_the_page_annots_array() {
        let mut document = two_page_document();
        let link = LinkAnnotation::new(
            [50.0, 700.0, 200.0, 720.0],
            LinkTarget::Uri("https://example.org/".into()),
        )
        .with_contents("Example")
        .with_highlight(Highlight::None);
        let oid = document.add_link_annotation(0, &link).unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let page = reparsed.page(0).unwrap();
        let Value::Array(annots) = page.dict().get(b"Annots").unwrap() else {
            panic!("page has no Annots array");
        };
        let Value::Reference { oid: annot_oid, .. } = annots[0] else {
            panic!("Annots entry is not a reference");
        };
        assert_eq!(annot_oid, oid);
        let annotation = reparsed.object(annot_oid, 0).unwrap();
        assert_eq!(
            annotation.value.get(b"Subtype"),
            Some(&Value::name(b"Link"))
        );
        assert_eq!(
            annotation.value.get(b"Contents"),
            Some(&Value::LiteralString(b"Example".to_vec()))
        );
        let action = annotation.value.get(b"A").unwrap();
        assert_eq!(action.get(b"S"), Some(&Value::name(b"URI")));
        assert_eq!(
            action.get(b"URI"),
            Some(&Value::LiteralString(b"https://example.org/".to_vec()))
        );
        assert_eq!(
            annotation.value.get(b"P"),
            Some(&Value::Reference { oid: 3, gen: 0 })
        );
        assert_eq!(annotation.value.get(b"H"), Some(&Value::name(b"N")));
    }

    #[test]
    fn a_go_to_link_carries_an_explicit_destination() {
        let mut document = two_page_document();
        let link = LinkAnnotation::new(
            [10.0, 10.0, 100.0, 30.0],
            LinkTarget::Destination(Destination::xyz(1, None, Some(780.0), Some(1.5))),
        );
        document.add_link_annotation(0, &link).unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let page = reparsed.page(0).unwrap();
        let Value::Array(annots) = page.dict().get(b"Annots").unwrap() else {
            panic!("page has no Annots array");
        };
        let Value::Reference { oid, .. } = annots[0] else {
            panic!("Annots entry is not a reference");
        };
        let annotation = reparsed.object(oid, 0).unwrap();
        assert_eq!(
            annotation.value.get(b"Dest"),
            Some(&Value::Array(vec![
                Value::Reference { oid: 4, gen: 0 },
                Value::name(b"XYZ"),
                Value::Null,
                Value::Integer(780),
                Value::Real(1.5),
            ]))
        );
        assert!(annotation.value.get(b"A").is_none());
    }

    #[test]
    fn a_named_destination_link_resolves_through_the_dests_tree() {
        let mut document = two_page_document();
        document
            .set_named_destinations(&[
                ("z-last".to_string(), Destination::page(1)),
                ("a-first".to_string(), Destination::page(0)),
            ])
            .unwrap();
        let link = LinkAnnotation::new(
            [0.0, 0.0, 10.0, 10.0],
            LinkTarget::NamedDestination(b"a-first".to_vec()),
        );
        document.add_link_annotation(0, &link).unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let catalog = reparsed.catalog().unwrap();
        let names = catalog.get(b"Names").unwrap();
        let Value::Reference { oid, .. } = names.get(b"Dests").unwrap() else {
            panic!("Names /Dests is not a reference");
        };
        let tree = reparsed.object(*oid, 0).unwrap();
        assert_eq!(
            tree.value.get(b"Names"),
            Some(&Value::Array(vec![
                Value::LiteralString(b"a-first".to_vec()),
                Value::Array(vec![
                    Value::Reference { oid: 3, gen: 0 },
                    Value::name(b"Fit")
                ]),
                Value::LiteralString(b"z-last".to_vec()),
                Value::Array(vec![
                    Value::Reference { oid: 4, gen: 0 },
                    Value::name(b"Fit")
                ]),
            ]))
        );
        let Value::Reference { oid: annot_oid, .. } = reparsed
            .page(0)
            .unwrap()
            .dict()
            .get(b"Annots")
            .and_then(|annots| match annots {
                Value::Array(items) => Some(items[0].clone()),
                _ => None,
            })
            .unwrap()
        else {
            panic!("Annots entry is not a reference");
        };
        assert_eq!(
            reparsed.object(annot_oid, 0).unwrap().value.get(b"Dest"),
            Some(&Value::LiteralString(b"a-first".to_vec()))
        );
    }

    #[test]
    fn the_outline_tree_is_linked_and_counted_per_table_151() {
        let mut document = two_page_document();
        let items =
            vec![
                OutlineItem::new("Chapter 1")
                    .with_target(LinkTarget::Destination(Destination::page(0)))
                    .with_child(OutlineItem::new("Section 1.1").with_target(
                        LinkTarget::Destination(Destination::xyz(0, None, Some(700.0), None)),
                    ))
                    .with_child(
                        OutlineItem::new("Section 1.2")
                            .with_target(LinkTarget::NamedDestination(b"a-first".to_vec())),
                    ),
                OutlineItem::new("Chapter 2")
                    .with_target(LinkTarget::Destination(Destination::page(1)))
                    .closed(),
            ];
        let root_oid = document.set_outline(&items).unwrap().unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let Value::Reference {
            oid: outlines_oid, ..
        } = reparsed.catalog().unwrap().get(b"Outlines").unwrap()
        else {
            panic!("catalog /Outlines is not a reference");
        };
        assert_eq!(*outlines_oid, root_oid);
        let root = reparsed.object(*outlines_oid, 0).unwrap();
        assert_eq!(root.value.get(b"Type"), Some(&Value::name(b"Outlines")));
        assert_eq!(root.value.get(b"Count"), Some(&Value::Integer(4)));
        let Value::Reference { oid: first_oid, .. } = root.value.get(b"First").unwrap() else {
            panic!("root /First is not a reference");
        };
        let first = reparsed.object(*first_oid, 0).unwrap();
        assert_eq!(
            first.value.get(b"Title"),
            Some(&Value::LiteralString(b"Chapter 1".to_vec()))
        );
        assert_eq!(first.value.get(b"Count"), Some(&Value::Integer(2)));
        assert_eq!(
            first.value.get(b"Parent"),
            Some(&Value::Reference {
                oid: *outlines_oid,
                gen: 0
            })
        );
        let Value::Reference { oid: next_oid, .. } = first.value.get(b"Next").unwrap() else {
            panic!("Chapter 1 /Next is not a reference");
        };
        let second = reparsed.object(*next_oid, 0).unwrap();
        assert_eq!(
            second.value.get(b"Title"),
            Some(&Value::LiteralString(b"Chapter 2".to_vec()))
        );
        assert_eq!(second.value.get(b"Count"), None);
        assert!(second.value.get(b"Next").is_none());
        assert_eq!(
            second.value.get(b"Prev"),
            Some(&Value::Reference {
                oid: *first_oid,
                gen: 0
            })
        );
        let Value::Reference { oid: child_oid, .. } = first.value.get(b"First").unwrap() else {
            panic!("Chapter 1 /First is not a reference");
        };
        let child = reparsed.object(*child_oid, 0).unwrap();
        assert_eq!(
            child.value.get(b"Title"),
            Some(&Value::LiteralString(b"Section 1.1".to_vec()))
        );
        assert_eq!(
            child.value.get(b"Parent"),
            Some(&Value::Reference {
                oid: *first_oid,
                gen: 0
            })
        );
        assert_eq!(
            child.value.get(b"Dest"),
            Some(&Value::Array(vec![
                Value::Reference { oid: 3, gen: 0 },
                Value::name(b"XYZ"),
                Value::Null,
                Value::Integer(700),
                Value::Null,
            ]))
        );
    }

    #[test]
    fn page_labels_build_the_number_tree() {
        let mut document = two_page_document();
        document
            .set_page_labels(&[
                PageLabelRange::new(1, PageLabelStyle::Decimal)
                    .with_prefix("A-")
                    .with_start_number(8),
                PageLabelRange::new(0, PageLabelStyle::RomanLower),
            ])
            .unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        assert_eq!(
            reparsed.catalog().unwrap().get(b"PageLabels"),
            Some(&Value::Dictionary(vec![(
                Value::name(b"Nums"),
                Value::Array(vec![
                    Value::Integer(0),
                    Value::Dictionary(vec![
                        (Value::name(b"Type"), Value::name(b"PageLabel")),
                        (Value::name(b"S"), Value::name(b"r")),
                    ]),
                    Value::Integer(1),
                    Value::Dictionary(vec![
                        (Value::name(b"Type"), Value::name(b"PageLabel")),
                        (Value::name(b"S"), Value::name(b"D")),
                        (Value::name(b"P"), Value::LiteralString(b"A-".to_vec())),
                        (Value::name(b"St"), Value::Integer(8)),
                    ]),
                ])
            )]))
        );
    }

    #[test]
    fn page_labels_need_a_range_at_page_zero() {
        let mut document = two_page_document();
        assert!(matches!(
            document.set_page_labels(&[PageLabelRange::new(1, PageLabelStyle::Decimal)]),
            Err(Error::Serialize { .. })
        ));
        assert!(matches!(
            document.set_page_labels(&[]),
            Err(Error::Serialize { .. })
        ));
        assert!(matches!(
            document.set_page_labels(&[
                PageLabelRange::new(0, PageLabelStyle::Decimal).with_start_number(0)
            ]),
            Err(Error::Serialize { .. })
        ));
    }

    #[test]
    fn unicode_outline_titles_are_utf16be_text_strings() {
        assert_eq!(
            text_string("Grüße"),
            Value::HexString(vec![
                0xFE, 0xFF, 0x00, 0x47, 0x00, 0x72, 0x00, 0xFC, 0x00, 0xDF, 0x00, 0x65
            ])
        );
    }
}
