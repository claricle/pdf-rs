//! Document metadata and presentation entries for the writer: the
//! document information dictionary (s14.3.3), the viewer preferences
//! dictionary (s12.2) and the catalog's page mode and page layout.

use crate::error::{Error, Result};
use crate::model::{Document, Object, Value};
use crate::navigation::text_string;

/// The document information dictionary (s14.3.3, Table 349).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentInfo {
    /// `/Title` — the document title.
    pub title: Option<String>,
    /// `/Author` — the person who created the document.
    pub author: Option<String>,
    /// `/Subject` — the subject of the document.
    pub subject: Option<String>,
    /// `/Keywords` — keywords associated with the document.
    pub keywords: Option<String>,
    /// `/Creator` — the application that created the original document.
    pub creator: Option<String>,
    /// `/Producer` — the application that converted it to PDF.
    pub producer: Option<String>,
    /// `/CreationDate` — a PDF date string (`D:YYYYMMDDHHmmSSOHH'mm`).
    pub creation_date: Option<String>,
    /// `/ModDate` — a PDF date string.
    pub mod_date: Option<String>,
    /// `/Trapped` — whether the document has been trapped.
    pub trapped: Option<Trapped>,
}

/// The `/Trapped` value of the document information dictionary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trapped {
    /// The document has been trapped.
    True,
    /// The document has not been trapped.
    False,
    /// Unknown or not specified by the creator.
    Unknown,
}

impl Trapped {
    fn name(self) -> Value {
        let raw: &[u8] = match self {
            Trapped::True => b"True",
            Trapped::False => b"False",
            Trapped::Unknown => b"Unknown",
        };
        Value::name(raw.to_vec())
    }
}

impl DocumentInfo {
    /// The entries this struct specifies, in the Table 349 key order.
    fn entries(&self) -> Vec<(Value, Value)> {
        let mut entries = Vec::new();
        let text_fields: [(&[u8], &Option<String>); 8] = [
            (b"Title", &self.title),
            (b"Author", &self.author),
            (b"Subject", &self.subject),
            (b"Keywords", &self.keywords),
            (b"Creator", &self.creator),
            (b"Producer", &self.producer),
            (b"CreationDate", &self.creation_date),
            (b"ModDate", &self.mod_date),
        ];
        for (key, value) in text_fields {
            if let Some(value) = value {
                entries.push((Value::name(key.to_vec()), text_string(value)));
            }
        }
        if let Some(trapped) = self.trapped {
            entries.push((Value::name(b"Trapped"), trapped.name()));
        }
        entries
    }
}

/// The catalog `/PageMode` entry (s7.7.2, Table 28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageMode {
    /// Neither document outline nor thumbnails visible.
    UseNone,
    /// Document outline visible.
    UseOutlines,
    /// Thumbnail images visible.
    UseThumbs,
    /// Full-screen mode.
    FullScreen,
    /// Optional content group panel visible.
    UseOC,
    /// Attachments panel visible.
    UseAttachments,
}

/// The catalog `/PageLayout` entry (s7.7.2, Table 28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLayout {
    /// Display one page at a time.
    SinglePage,
    /// Display the pages in one column.
    OneColumn,
    /// Display the pages in two columns, odd-numbered pages on the left.
    TwoColumnLeft,
    /// Display the pages in two columns, odd-numbered pages on the right.
    TwoColumnRight,
    /// Display two pages side by side (odd page on the left).
    TwoPageLeft,
    /// Display two pages side by side (odd page on the right).
    TwoPageRight,
}

/// The predominant reading direction (`/Direction`, s12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Left to right.
    LeftToRight,
    /// Right to left.
    RightToLeft,
}

/// The print dialogue's page scaling (`/PrintScaling`, s12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintScaling {
    /// The viewer's default.
    AppDefault,
    /// No page scaling.
    None,
}

/// The paper handling option (`/Duplex`, s12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplex {
    /// Print single-sided.
    Simplex,
    /// Duplex, flip on the short edge.
    DuplexFlipShortEdge,
    /// Duplex, flip on the long edge.
    DuplexFlipLongEdge,
}

/// The viewer preferences dictionary (s12.2, Table 147).
///
/// Every field is optional; `None` leaves the entry out, so the key's
/// default applies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewerPreferences {
    pub hide_toolbar: Option<bool>,
    pub hide_menubar: Option<bool>,
    pub hide_window_ui: Option<bool>,
    pub fit_window: Option<bool>,
    pub center_window: Option<bool>,
    pub display_doc_title: Option<bool>,
    /// `/NonFullScreenPageMode` — the page mode on leaving full screen.
    pub non_full_screen_page_mode: Option<PageMode>,
    /// `/Direction` — the predominant reading direction.
    pub direction: Option<Direction>,
    /// `/PrintScaling` — the print dialogue's page scaling.
    pub print_scaling: Option<PrintScaling>,
    /// `/Duplex` — the paper handling option.
    pub duplex: Option<Duplex>,
    pub pick_tray_by_pdf_size: Option<bool>,
    /// `/PrintPageRange` — 1-based page ranges, as (first, last) pairs.
    pub print_page_range: Option<Vec<(i64, i64)>>,
    /// `/NumCopies` — the number of copies to print.
    pub num_copies: Option<i64>,
}

fn name(raw: &[u8]) -> Value {
    Value::name(raw.to_vec())
}

impl PageMode {
    fn name(self) -> Value {
        let raw: &[u8] = match self {
            PageMode::UseNone => b"UseNone",
            PageMode::UseOutlines => b"UseOutlines",
            PageMode::UseThumbs => b"UseThumbs",
            PageMode::FullScreen => b"FullScreen",
            PageMode::UseOC => b"UseOC",
            PageMode::UseAttachments => b"UseAttachments",
        };
        name(raw)
    }
}

impl PageLayout {
    fn name(self) -> Value {
        let raw: &[u8] = match self {
            PageLayout::SinglePage => b"SinglePage",
            PageLayout::OneColumn => b"OneColumn",
            PageLayout::TwoColumnLeft => b"TwoColumnLeft",
            PageLayout::TwoColumnRight => b"TwoColumnRight",
            PageLayout::TwoPageLeft => b"TwoPageLeft",
            PageLayout::TwoPageRight => b"TwoPageRight",
        };
        name(raw)
    }
}

impl ViewerPreferences {
    /// The viewer preferences dictionary value.
    pub fn to_value(&self) -> Value {
        let mut entries = Vec::new();
        let flags: [(&[u8], Option<bool>); 6] = [
            (b"HideToolbar", self.hide_toolbar),
            (b"HideMenubar", self.hide_menubar),
            (b"HideWindowUI", self.hide_window_ui),
            (b"FitWindow", self.fit_window),
            (b"CenterWindow", self.center_window),
            (b"DisplayDocTitle", self.display_doc_title),
        ];
        for (key, value) in flags {
            if let Some(value) = value {
                entries.push((name(key), Value::Boolean(value)));
            }
        }
        if let Some(mode) = self.non_full_screen_page_mode {
            entries.push((name(b"NonFullScreenPageMode"), mode.name()));
        }
        if let Some(direction) = self.direction {
            entries.push((
                name(b"Direction"),
                name(match direction {
                    Direction::LeftToRight => b"L2R",
                    Direction::RightToLeft => b"R2L",
                }),
            ));
        }
        if let Some(scaling) = self.print_scaling {
            entries.push((
                name(b"PrintScaling"),
                name(match scaling {
                    PrintScaling::AppDefault => b"AppDefault",
                    PrintScaling::None => b"None",
                }),
            ));
        }
        if let Some(duplex) = self.duplex {
            entries.push((
                name(b"Duplex"),
                name(match duplex {
                    Duplex::Simplex => b"Simplex",
                    Duplex::DuplexFlipShortEdge => b"DuplexFlipShortEdge",
                    Duplex::DuplexFlipLongEdge => b"DuplexFlipLongEdge",
                }),
            ));
        }
        if let Some(value) = self.pick_tray_by_pdf_size {
            entries.push((name(b"PickTrayByPDFSize"), Value::Boolean(value)));
        }
        if let Some(ranges) = &self.print_page_range {
            entries.push((
                name(b"PrintPageRange"),
                Value::Array(
                    ranges
                        .iter()
                        .flat_map(|(first, last)| [Value::Integer(*first), Value::Integer(*last)])
                        .collect(),
                ),
            ));
        }
        if let Some(copies) = self.num_copies {
            entries.push((name(b"NumCopies"), Value::Integer(copies)));
        }
        Value::Dictionary(entries)
    }
}

fn catalog_entries_mut(document: &mut Document) -> Result<&mut Vec<(Value, Value)>> {
    let oid = match document
        .trailer
        .as_ref()
        .and_then(|trailer| trailer.get(b"Root"))
    {
        Some(Value::Reference { oid, .. }) => *oid,
        _ => {
            return Err(Error::Serialize {
                message: "the document has no trailer /Root reference".into(),
            })
        }
    };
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

fn replace_entry(entries: &mut Vec<(Value, Value)>, key: &[u8], value: Value) {
    entries.retain(|(existing, _)| !matches!(existing, Value::Name(name) if name == key));
    entries.push((Value::name(key.to_vec()), value));
}

impl Document {
    /// Write the document information dictionary (s14.3.3) and point the
    /// trailer `/Info` at it. The fields given replace the same-named
    /// entries of an existing dictionary; other entries are preserved.
    /// Returns the information dictionary's object number.
    pub fn set_info(&mut self, info: &DocumentInfo) -> Result<i64> {
        if !matches!(self.trailer, Some(Value::Dictionary(_))) {
            return Err(Error::Serialize {
                message: "the document has no trailer dictionary".into(),
            });
        }
        let existing_oid = match self.trailer.as_ref().and_then(|t| t.get(b"Info")) {
            Some(Value::Reference { oid, .. }) => Some(*oid),
            _ => None,
        };
        let entries = info.entries();
        let info_oid = match existing_oid {
            Some(oid) => {
                let object = self.objects.get_mut(&oid).ok_or_else(|| Error::Serialize {
                    message: format!("the trailer /Info object {oid} is missing"),
                })?;
                let Value::Dictionary(existing) = &mut object.value else {
                    return Err(Error::Serialize {
                        message: format!("the /Info object {oid} is not a dictionary"),
                    });
                };
                for (key, value) in entries {
                    let Value::Name(name) = key else { continue };
                    let mut existing_entries = std::mem::take(existing);
                    replace_entry(&mut existing_entries, &name, value);
                    *existing = existing_entries;
                }
                oid
            }
            None => {
                let oid = self.objects.keys().copied().max().unwrap_or(0) + 1;
                self.insert(Object::indirect(Value::Dictionary(entries), oid, 0));
                if let Some(Value::Dictionary(trailer)) = self.trailer.as_mut() {
                    replace_entry(trailer, b"Info", Value::Reference { oid, gen: 0 });
                }
                oid
            }
        };
        Ok(info_oid)
    }

    /// Set the catalog `/ViewerPreferences` dictionary (s12.2).
    pub fn set_viewer_preferences(&mut self, preferences: &ViewerPreferences) -> Result<()> {
        let catalog = catalog_entries_mut(self)?;
        replace_entry(catalog, b"ViewerPreferences", preferences.to_value());
        Ok(())
    }

    /// Set the catalog `/PageMode` entry (s7.7.2, Table 28).
    pub fn set_page_mode(&mut self, mode: PageMode) -> Result<()> {
        let catalog = catalog_entries_mut(self)?;
        replace_entry(catalog, b"PageMode", mode.name());
        Ok(())
    }

    /// Set the catalog `/PageLayout` entry (s7.7.2, Table 28).
    pub fn set_page_layout(&mut self, layout: PageLayout) -> Result<()> {
        let catalog = catalog_entries_mut(self)?;
        replace_entry(catalog, b"PageLayout", layout.name());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Object;
    use crate::parse;
    use crate::writer::write;

    fn document() -> Document {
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
                        Value::Integer(612),
                        Value::Integer(792),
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

    #[test]
    fn the_info_dictionary_is_written_and_referenced_from_the_trailer() {
        let mut document = document();
        let oid = document
            .set_info(&DocumentInfo {
                title: Some("Grüße".into()),
                author: Some("Ada Lovelace".into()),
                creator: Some("claricle-pdf".into()),
                creation_date: Some("D:20261219000000Z".into()),
                trapped: Some(Trapped::False),
                ..DocumentInfo::default()
            })
            .unwrap();
        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let info = reparsed.trailer.as_ref().unwrap().get(b"Info").unwrap();
        assert_eq!(info, &Value::Reference { oid, gen: 0 });
        let object = reparsed.object(oid, 0).unwrap();
        assert_eq!(
            object.value.get(b"Author"),
            Some(&Value::LiteralString(b"Ada Lovelace".to_vec()))
        );
        // Non-ASCII text strings are UTF-16BE with a byte order mark.
        assert_eq!(
            object.value.get(b"Title").and_then(Value::as_bytes),
            Some(
                [0xFEu8, 0xFF, 0x00, 0x47, 0x00, 0x72, 0x00, 0xFC, 0x00, 0xDF, 0x00, 0x65]
                    .as_slice()
            )
        );
        assert_eq!(object.value.get(b"Trapped"), Some(&Value::name(b"False")));
        assert_eq!(
            object.value.get(b"CreationDate"),
            Some(&Value::LiteralString(b"D:20261219000000Z".to_vec()))
        );
        assert!(object.value.get(b"Subject").is_none());
    }

    #[test]
    fn setting_info_twice_updates_the_same_object() {
        let mut document = document();
        let first = document
            .set_info(&DocumentInfo {
                title: Some("First".into()),
                author: Some("Author".into()),
                ..DocumentInfo::default()
            })
            .unwrap();
        let second = document
            .set_info(&DocumentInfo {
                title: Some("Second".into()),
                ..DocumentInfo::default()
            })
            .unwrap();
        assert_eq!(first, second);
        let object = document.object(first, 0).unwrap();
        assert_eq!(
            object.value.get(b"Title"),
            Some(&Value::LiteralString(b"Second".to_vec()))
        );
        assert_eq!(
            object.value.get(b"Author"),
            Some(&Value::LiteralString(b"Author".to_vec()))
        );
    }

    #[test]
    fn viewer_preferences_and_page_mode_round_trip() {
        let mut document = document();
        document
            .set_viewer_preferences(&ViewerPreferences {
                hide_toolbar: Some(true),
                display_doc_title: Some(true),
                non_full_screen_page_mode: Some(PageMode::UseOutlines),
                direction: Some(Direction::RightToLeft),
                print_scaling: Some(PrintScaling::None),
                duplex: Some(Duplex::DuplexFlipLongEdge),
                print_page_range: Some(vec![(1, 2), (5, 6)]),
                num_copies: Some(2),
                ..ViewerPreferences::default()
            })
            .unwrap();
        document.set_page_mode(PageMode::FullScreen).unwrap();
        document.set_page_layout(PageLayout::TwoColumnLeft).unwrap();

        let bytes = write(&document).unwrap();
        let reparsed = parse(&bytes).unwrap();
        let catalog = reparsed.catalog().unwrap();
        assert_eq!(catalog.get(b"PageMode"), Some(&Value::name(b"FullScreen")));
        assert_eq!(
            catalog.get(b"PageLayout"),
            Some(&Value::name(b"TwoColumnLeft"))
        );
        let preferences = catalog.get(b"ViewerPreferences").unwrap();
        assert_eq!(preferences.get(b"HideToolbar"), Some(&Value::Boolean(true)));
        assert_eq!(
            preferences.get(b"DisplayDocTitle"),
            Some(&Value::Boolean(true))
        );
        assert_eq!(
            preferences.get(b"NonFullScreenPageMode"),
            Some(&Value::name(b"UseOutlines"))
        );
        assert_eq!(preferences.get(b"Direction"), Some(&Value::name(b"R2L")));
        assert_eq!(
            preferences.get(b"PrintScaling"),
            Some(&Value::name(b"None"))
        );
        assert_eq!(
            preferences.get(b"Duplex"),
            Some(&Value::name(b"DuplexFlipLongEdge"))
        );
        assert_eq!(
            preferences.get(b"PrintPageRange"),
            Some(&Value::Array(vec![
                Value::Integer(1),
                Value::Integer(2),
                Value::Integer(5),
                Value::Integer(6),
            ]))
        );
        assert_eq!(preferences.get(b"NumCopies"), Some(&Value::Integer(2)));
        assert!(preferences.get(b"HideMenubar").is_none());
    }
}
