//! Font embedding for the writer (s9.5–s9.9): TrueType (`glyf`) and
//! CFF-flavoured OpenType (`OTTO`) parsing and subsetting, TrueType
//! collections (`ttcf`) face selection, the Type0 / CIDFontType2 or
//! CIDFontType0 Identity-H embedding, the widths (`/W`, `/DW`, `W2` from
//! `vmtx`/`VORG`), the `/ToUnicode` CMap and the font descriptor with
//! the `FontFile2` or `FontFile3` (`/Subtype /OpenType`) subset stream.
//!
//! Font metadata, collection face selection and CFF subsetting come
//! from the `fontisan` crate; the TrueType `glyf` subsetter here keeps
//! sparse glyph ids (so Identity-H CIDs stay valid without a
//! CIDToGIDMap stream), while `fontisan`'s CFF subsetter compacts them
//! and callers map text through the subset's cmap.

use std::collections::{BTreeMap, BTreeSet};

use fontisan::convert::SourceType;
use fontisan::sfnt::{
    detect_format, face_count, Font as SfntFont, Format as SfntFormat, LoadingMode,
    Options as SfntOptions,
};
use fontisan::subset as fontisan_subset;
use md5::{Digest, Md5};

use crate::error::{Error, Result};
use crate::model::{Document, Object, Value};

fn font_error(message: impl Into<String>) -> Error {
    Error::Serialize {
        message: message.into(),
    }
}

fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn be_i16(data: &[u8], offset: usize) -> Option<i16> {
    data.get(offset..offset + 2)
        .map(|bytes| i16::from_be_bytes([bytes[0], bytes[1]]))
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn table<'a>(
    data: &'a [u8],
    tables: &BTreeMap<[u8; 4], (usize, usize)>,
    tag: &[u8; 4],
) -> Result<&'a [u8]> {
    let (offset, length) = *tables
        .get(tag)
        .ok_or_else(|| font_error(format!("missing table {}", String::from_utf8_lossy(tag))))?;
    data.get(offset..offset + length)
        .ok_or_else(|| font_error("table extends past the end of the font"))
}

/// Vertical metrics from `vmtx` (+ optional `VORG`).
#[derive(Debug, Clone)]
struct VerticalMetrics {
    num_metrics: u16,
    default_vert_origin: i16,
    origins: BTreeMap<u16, i16>,
}

/// How the glyph outlines of a parsed sfnt font are represented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontOutline {
    /// TrueType outlines (`glyf` / `loca` tables).
    TrueType,
    /// CFF outlines (`CFF ` table in an OpenType `OTTO` wrapper).
    Cff,
}

/// A TrueType or OpenType (sfnt) font parsed for embedding.
#[derive(Debug, Clone)]
pub struct TrueTypeFont {
    data: Vec<u8>,
    tables: BTreeMap<[u8; 4], (usize, usize)>,
    units_per_em: u16,
    num_glyphs: u16,
    index_to_loc_format: i16,
    num_h_metrics: u16,
    ascent: i16,
    descent: i16,
    bbox: [i16; 4],
    cmap: BTreeMap<u32, u16>,
    postscript_name: Option<String>,
    vertical: Option<VerticalMetrics>,
    outline: FontOutline,
}

impl TrueTypeFont {
    /// Parse an sfnt font (TrueType or OpenType) and the tables the
    /// embedder reads (`head`, `hhea`, `maxp`, `hmtx`, `loca`, `glyf`,
    /// `CFF `, `cmap`, `name`, and `vmtx`/`VORG` when present).
    ///
    /// Font metadata, cmap and table directory come from the `fontisan`
    /// crate. For a TrueType collection (`ttcf`) use
    /// [`TrueTypeFont::parse_face`] to select a face or
    /// [`TrueTypeFont::parse_collection`] for every face.
    pub fn parse(data: &[u8]) -> Result<Self> {
        match detect_format(data) {
            Some(SfntFormat::Ttf) | Some(SfntFormat::Otf) => Self::parse_loaded(data),
            Some(SfntFormat::Ttc) | Some(SfntFormat::Otc) => Err(font_error(
                "font collections (ttcf): use TrueTypeFont::parse_face(data, index) \
                 or TrueTypeFont::parse_collection(data) to select a face",
            )),
            _ => Err(font_error("not a TrueType or OpenType (sfnt) font")),
        }
    }

    /// Parse face `index` of a font file: a face of a TrueType collection
    /// (`ttcf`), or the single face of a plain sfnt font when `index` is
    /// 0. Collection faces are extracted as standalone sfnt fonts with
    /// `fontisan`.
    pub fn parse_face(data: &[u8], index: usize) -> Result<Self> {
        let format = detect_format(data);
        match format {
            Some(SfntFormat::Ttc) | Some(SfntFormat::Otc) => {
                let source = if matches!(format, Some(SfntFormat::Otc)) {
                    SourceType::Otc
                } else {
                    SourceType::Ttc
                };
                let extracted =
                    fontisan::convert::extract(data, index, source).map_err(|error| {
                        font_error(format!("cannot select font face {index}: {error}"))
                    })?;
                Self::parse(&extracted.data)
            }
            Some(SfntFormat::Ttf) | Some(SfntFormat::Otf) => {
                if index == 0 {
                    Self::parse(data)
                } else {
                    Err(font_error(format!(
                        "font face index {index} is out of range: the font is not a collection"
                    )))
                }
            }
            _ => Err(font_error("not a TrueType or OpenType (sfnt) font")),
        }
    }

    /// Parse every face of a TrueType collection (`ttcf`); a plain sfnt
    /// font yields its single face.
    pub fn parse_collection(data: &[u8]) -> Result<Vec<Self>> {
        match detect_format(data) {
            Some(SfntFormat::Ttc) | Some(SfntFormat::Otc) => {
                let count =
                    face_count(data).ok_or_else(|| font_error("not a font collection (ttcf)"))?;
                (0..count)
                    .map(|index| Self::parse_face(data, index))
                    .collect()
            }
            _ => Ok(vec![Self::parse(data)?]),
        }
    }

    fn parse_loaded(data: &[u8]) -> Result<Self> {
        let font = SfntFont::load(
            data,
            0,
            SfntOptions {
                mode: LoadingMode::Full,
                lazy: false,
            },
        )
        .map_err(|error| font_error(format!("cannot parse the sfnt font: {error}")))?;
        let outline = if font.has_table("CFF ") {
            FontOutline::Cff
        } else if font.has_table("CFF2") {
            return Err(font_error(
                "CFF2-flavoured OpenType fonts are not supported yet",
            ));
        } else if font.has_table("glyf") {
            FontOutline::TrueType
        } else {
            return Err(font_error(
                "the sfnt font has neither a glyf nor a CFF table",
            ));
        };
        let head = font
            .head()
            .map_err(|error| font_error(format!("bad head table: {error}")))?
            .ok_or_else(|| font_error("missing head table"))?;
        let hhea = font
            .hhea()
            .map_err(|error| font_error(format!("bad hhea table: {error}")))?
            .ok_or_else(|| font_error("missing hhea table"))?;
        let maxp = font
            .maxp()
            .map_err(|error| font_error(format!("bad maxp table: {error}")))?
            .ok_or_else(|| font_error("missing maxp table"))?;
        let cmap: BTreeMap<u32, u16> = match font
            .cmap()
            .map_err(|error| font_error(format!("bad cmap table: {error}")))?
        {
            Some(cmap) => cmap
                .mappings()
                .into_iter()
                .filter_map(|(codepoint, gid)| {
                    u16::try_from(gid)
                        .ok()
                        .filter(|gid| *gid != 0)
                        .map(|gid| (codepoint, gid))
                })
                .collect(),
            None => BTreeMap::new(),
        };
        let postscript_name = font
            .name()
            .ok()
            .flatten()
            .and_then(|name| name.english_name(6));
        let tables: BTreeMap<[u8; 4], (usize, usize)> = font
            .entries()
            .iter()
            .map(|entry| (entry.tag, (entry.offset as usize, entry.length as usize)))
            .collect();
        let vertical = parse_vertical(data, &tables);
        Ok(Self {
            data: data.to_vec(),
            tables,
            units_per_em: if head.units_per_em == 0 {
                1000
            } else {
                head.units_per_em
            },
            num_glyphs: maxp.num_glyphs,
            index_to_loc_format: head.index_to_loc_format,
            num_h_metrics: hhea.number_of_h_metrics.max(1),
            ascent: hhea.ascent,
            descent: hhea.descent,
            bbox: [head.x_min, head.y_min, head.x_max, head.y_max],
            cmap,
            postscript_name,
            vertical,
            outline,
        })
    }

    /// How the glyph outlines are represented (`glyf` or `CFF `).
    pub fn outline(&self) -> FontOutline {
        self.outline
    }

    /// Whether the font's glyph outlines are CFF (OpenType `OTTO`).
    pub fn is_cff(&self) -> bool {
        self.outline == FontOutline::Cff
    }

    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    pub fn postscript_name(&self) -> Option<&str> {
        self.postscript_name.as_deref()
    }

    fn table_slice(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        let (offset, length) = *self.tables.get(tag)?;
        self.data.get(offset..offset + length)
    }

    /// The glyph id for a Unicode code point, from the `cmap`.
    pub fn glyph_id(&self, codepoint: char) -> Option<u16> {
        self.cmap.get(&(codepoint as u32)).copied()
    }

    /// The advance width of `gid` in font units (`hmtx`).
    pub fn advance_width(&self, gid: u16) -> u16 {
        let Some(hmtx) = self.table_slice(b"hmtx") else {
            return 0;
        };
        let index = gid.min(self.num_h_metrics.saturating_sub(1)) as usize;
        be_u16(hmtx, index * 4).unwrap_or(0)
    }

    /// The advance height of `gid` in font units (`vmtx`), when vertical.
    pub fn advance_height(&self, gid: u16) -> Option<u16> {
        let vertical = self.vertical.as_ref()?;
        let vmtx = self.table_slice(b"vmtx")?;
        let index = gid.min(vertical.num_metrics.saturating_sub(1)) as usize;
        be_u16(vmtx, index * 4)
    }

    /// The vertical origin of `gid` in font units (`VORG`, else the
    /// default).
    pub fn vertical_origin(&self, gid: u16) -> Option<i16> {
        let vertical = self.vertical.as_ref()?;
        Some(
            vertical
                .origins
                .get(&gid)
                .copied()
                .unwrap_or(vertical.default_vert_origin),
        )
    }

    /// The raw `glyf` record of `gid` (empty when the glyph is absent).
    pub fn glyph_data(&self, gid: u16) -> &[u8] {
        let Some(loca) = self.table_slice(b"loca") else {
            return &[];
        };
        let Some(glyf) = self.table_slice(b"glyf") else {
            return &[];
        };
        let (start, end) = if self.index_to_loc_format == 0 {
            match (
                be_u16(loca, gid as usize * 2),
                be_u16(loca, gid as usize * 2 + 2),
            ) {
                (Some(start), Some(end)) => (start as usize * 2, end as usize * 2),
                _ => return &[],
            }
        } else {
            match (
                be_u32(loca, gid as usize * 4),
                be_u32(loca, gid as usize * 4 + 4),
            ) {
                (Some(start), Some(end)) => (start as usize, end as usize),
                _ => return &[],
            }
        };
        if end <= glyf.len() && start <= end {
            &glyf[start..end]
        } else {
            &[]
        }
    }

    /// The component glyph ids of a composite glyph (`numberOfContours < 0`).
    fn composite_components(glyph: &[u8]) -> Vec<u16> {
        let mut components = Vec::new();
        if glyph.len() < 10 || be_i16(glyph, 0).unwrap_or(0) >= 0 {
            return components;
        }
        let mut offset = 10usize;
        while let Some(flags) = be_u16(glyph, offset) {
            let Some(component) = be_u16(glyph, offset + 2) else {
                break;
            };
            components.push(component);
            offset += 4;
            offset += if flags & 0x0001 != 0 { 4 } else { 2 };
            if flags & 0x0008 != 0 {
                offset += 2;
            } else if flags & 0x0040 != 0 {
                offset += 4;
            } else if flags & 0x0080 != 0 {
                offset += 8;
            }
            if flags & 0x0020 == 0 {
                break;
            }
        }
        components
    }

    /// A subset font keeping only `gids` (plus `.notdef` and, for TrueType
    /// outlines, composite components). For TrueType outlines the glyph
    /// numbering is preserved (unused glyphs are emptied), so Identity-H
    /// CIDs stay valid. For CFF-flavoured OpenType fonts the
    /// `fontisan` crate subsets and compacts the glyphs (see
    /// `fontisan::subset::subset`), so callers re-read the subset's cmap.
    /// Returns the sfnt bytes.
    pub fn subset(&self, gids: &BTreeSet<u16>) -> Result<Vec<u8>> {
        let mut used: BTreeSet<u16> = BTreeSet::new();
        used.insert(0);
        if self.outline == FontOutline::Cff {
            // The `fontisan` CFF subsetter compacts the glyph ids (and
            // rebuilds the CFF/CharStrings via its Type 2 interpreter);
            // callers map characters through the subset's cmap.
            let mut glyph_ids: Vec<u32> = gids
                .iter()
                .copied()
                .filter(|gid| *gid < self.num_glyphs)
                .map(u32::from)
                .collect();
            glyph_ids.push(0);
            glyph_ids.sort_unstable();
            glyph_ids.dedup();
            let sfnt = SfntFont::load(
                &self.data,
                0,
                SfntOptions {
                    mode: LoadingMode::Full,
                    lazy: false,
                },
            )
            .map_err(|error| font_error(format!("cannot reload the sfnt font: {error}")))?;
            // A CID-keyed CFF keeps its Private DICTs per FD in the
            // FDArray; the fontisan CFF subsetter reads only the Top DICT
            // Private DICT and would emit blank glyphs for it. Refuse
            // clearly rather than corrupt the embedded font.
            let missing_private = sfnt
                .outlines()
                .ok()
                .flatten()
                .and_then(|outlines| outlines.cff)
                .is_some_and(|state| state.private.is_none());
            if missing_private {
                return Err(font_error(
                    "CFF fonts without a Top DICT Private DICT (CID-keyed CFF) \
                     are not supported by the fontisan CFF subsetter",
                ));
            }
            // fontisan's CFF subsetter takes glyph names from the post table
            // and moves glyph 0 (`.notdef`) to the end when the font has no
            // glyph names (a post 3.0 table). Give it a temporary format-2
            // post table naming glyph 0 `.notdef` in that case.
            let has_notdef_name = sfnt
                .post()
                .ok()
                .flatten()
                .map(|post| {
                    post.glyph_names()
                        .first()
                        .is_some_and(|name| name == ".notdef")
                })
                .unwrap_or(false);
            let prepared;
            let input: &[u8] = if has_notdef_name {
                &self.data
            } else {
                prepared = prepare_subset_post(&sfnt, self.num_glyphs);
                &prepared
            };
            return fontisan_subset::subset(input, &glyph_ids, "web")
                .map_err(|error| font_error(format!("cannot subset the CFF font: {error}")));
        }
        let mut queue: Vec<u16> = gids
            .iter()
            .copied()
            .filter(|gid| *gid < self.num_glyphs)
            .collect();
        used.extend(queue.iter().copied());
        while let Some(gid) = queue.pop() {
            for component in Self::composite_components(self.glyph_data(gid)) {
                if component < self.num_glyphs && used.insert(component) {
                    queue.push(component);
                }
            }
        }

        let mut glyf = Vec::new();
        let mut loca: Vec<u32> = Vec::with_capacity(self.num_glyphs as usize + 1);
        for gid in 0..self.num_glyphs {
            loca.push(glyf.len() as u32);
            if used.contains(&gid) {
                glyf.extend_from_slice(self.glyph_data(gid));
                while glyf.len() % 4 != 0 {
                    glyf.push(0);
                }
            }
        }
        loca.push(glyf.len() as u32);

        let mut head = self
            .table_slice(b"head")
            .ok_or_else(|| font_error("missing head table"))?
            .to_vec();
        if head.len() < 54 {
            return Err(font_error("short head table"));
        }
        head[8..12].fill(0); // checkSumAdjustment, recomputed by build_sfnt
        head[50..52].copy_from_slice(&1i16.to_be_bytes()); // long loca

        let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        tables.insert(*b"head", head);
        for tag in [
            b"hhea", b"maxp", b"hmtx", b"cmap", b"name", b"OS/2", b"post", b"vhea", b"vmtx",
            b"VORG", b"cvt ", b"fpgm", b"prep",
        ] {
            if let Some(data) = self.table_slice(tag) {
                tables.insert(*tag, data.to_vec());
            }
        }
        let mut loca_bytes = Vec::with_capacity(loca.len() * 4);
        for offset in &loca {
            loca_bytes.extend_from_slice(&offset.to_be_bytes());
        }
        tables.insert(*b"loca", loca_bytes);
        tables.insert(*b"glyf", glyf);
        Ok(build_sfnt([0x00, 0x01, 0x00, 0x00], tables))
    }
}

fn parse_vertical(
    data: &[u8],
    tables: &BTreeMap<[u8; 4], (usize, usize)>,
) -> Option<VerticalMetrics> {
    let vhea = table(data, tables, b"vhea").ok()?;
    let num_metrics = be_u16(vhea, 34)?;
    let mut default_vert_origin = 880i16;
    let mut origins = BTreeMap::new();
    if let Ok(vorg) = table(data, tables, b"VORG") {
        if let Some(value) = be_i16(vorg, 4) {
            default_vert_origin = value;
        }
        let count = be_u16(vorg, 6).unwrap_or(0) as usize;
        for index in 0..count {
            let record = 8 + index * 4;
            if let (Some(gid), Some(origin)) = (be_u16(vorg, record), be_i16(vorg, record + 2)) {
                origins.insert(gid, origin);
            }
        }
    }
    Some(VerticalMetrics {
        num_metrics,
        default_vert_origin,
        origins,
    })
}

fn table_checksum(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

fn build_sfnt(version: [u8; 4], tables: BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
    let num_tables = tables.len() as u16;
    let entry_selector = if num_tables > 0 {
        15 - num_tables.leading_zeros() as u16
    } else {
        0
    };
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = num_tables * 16 - search_range;
    let header_len = 12 + 16 * tables.len();
    let mut out = Vec::new();
    out.extend_from_slice(&version);
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    let mut offset = header_len;
    let mut head_offset = None;
    let mut records = Vec::new();
    let mut body = Vec::new();
    for (tag, data) in &tables {
        let padded = (data.len() + 3) & !3;
        records.push((tag, table_checksum(data), offset, data.len() as u32));
        if tag == b"head" {
            head_offset = Some(offset);
        }
        body.extend_from_slice(data);
        body.resize(body.len() + (padded - data.len()), 0);
        offset += padded;
    }
    for (tag, checksum, table_offset, length) in records {
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(table_offset as u32).to_be_bytes());
        out.extend_from_slice(&length.to_be_bytes());
    }
    out.extend_from_slice(&body);
    if let Some(head_offset) = head_offset {
        let total = table_checksum(&out);
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(total);
        out[head_offset + 8..head_offset + 12].copy_from_slice(&adjustment.to_be_bytes());
    }
    out
}

/// A font embedded as a Type0 font with an Identity-H encoding: the
/// character code of a glyph is its glyph id (TrueType outlines and
/// name-keyed CFF) or its charset CID (CID-keyed CFF).
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedFont {
    /// The Type0 font object number.
    pub font_oid: i64,
    /// The 2-byte big-endian character codes for the text passed to
    /// [`Document::embed_true_type_font`].
    pub encoded: Vec<u8>,
    /// The six-letter subset tag.
    pub tag: String,
    /// The `(character, character code)` pairs the font covers.
    pub glyphs: Vec<(char, u16)>,
}

impl EmbeddedFont {
    /// The encoded text as a PDF hex string (`<00010002>`).
    pub fn hex(&self) -> String {
        let mut out = String::with_capacity(self.encoded.len() * 2 + 2);
        out.push('<');
        for byte in &self.encoded {
            out.push_str(&format!("{byte:02X}"));
        }
        out.push('>');
        out
    }
}

fn to_unicode_cmap(glyphs: &[(char, u16)]) -> String {
    let mut out = String::new();
    out.push_str("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n");
    out.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n");
    out.push_str("/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n");
    out.push_str("1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    for chunk in glyphs.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (character, gid) in chunk {
            let mut units = [0u16; 2];
            let mut hex = String::new();
            for unit in character.encode_utf16(&mut units) {
                hex.push_str(&format!("{unit:04X}"));
            }
            out.push_str(&format!("<{gid:04X}> <{hex}>\n"));
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

fn scaled(value: i64, units_per_em: u16) -> i64 {
    (value * 1000 + (units_per_em as i64) / 2) / units_per_em as i64
}

fn sanitized_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '+'))
        .collect();
    if cleaned.is_empty() {
        "EmbeddedFont".to_string()
    } else {
        cleaned
    }
}

fn subset_tag(data: &[u8]) -> String {
    let digest = Md5::digest(data);
    digest
        .iter()
        .take(6)
        .map(|byte| char::from(b'A' + (byte % 26)))
        .collect()
}

/// A post format 2 table naming glyph 0 `.notdef` (and every other glyph a
/// distinct standard/custom name), for the fontisan CFF subsetter.
fn subset_post_table(num_glyphs: u16) -> Vec<u8> {
    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0002_0000u32.to_be_bytes());
    post[8..10].copy_from_slice(&(-100i16).to_be_bytes());
    post[10..12].copy_from_slice(&50i16.to_be_bytes());
    post.extend_from_slice(&num_glyphs.to_be_bytes());
    let glyphs = usize::from(num_glyphs);
    for gid in 0..glyphs {
        // 0..258 are the standard Macintosh names (0 is `.notdef`); 258..
        // index the custom names below in order.
        post.extend_from_slice(&(gid as u16).to_be_bytes());
    }
    for gid in 258..glyphs {
        let name = format!("g{gid}");
        post.push(name.len() as u8);
        post.extend_from_slice(name.as_bytes());
    }
    post
}

/// Rebuild the sfnt with a synthesized `post` table for the fontisan CFF
/// subsetter, which needs a `.notdef` glyph name to keep glyph 0 first.
fn prepare_subset_post(font: &SfntFont<'_>, num_glyphs: u16) -> Vec<u8> {
    let post_table = subset_post_table(num_glyphs);
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut replaced = false;
    for entry in font.entries() {
        let tag = entry.tag;
        let bytes = if tag == *b"post" {
            replaced = true;
            post_table.clone()
        } else {
            font.table_data(&entry.tag_str()).unwrap_or(&[]).to_vec()
        };
        tables.push((tag, bytes));
    }
    if !replaced {
        tables.push((*b"post", post_table));
    }
    fontisan::convert::write_font(&tables, font.sfnt_version)
}

/// Build the `/W` array from `(character code, glyph id)` pairs sorted by
/// code. Consecutive codes share one sub-array of widths.
fn widths_array(font: &TrueTypeFont, codes: &[(u16, u16)]) -> Value {
    let mut items: Vec<Value> = Vec::new();
    let mut index = 0usize;
    while index < codes.len() {
        let start = codes[index].0;
        let mut widths = vec![Value::Integer(scaled(
            font.advance_width(codes[index].1) as i64,
            font.units_per_em(),
        ))];
        let mut next = index + 1;
        while next < codes.len()
            && u32::from(codes[next].0) == u32::from(start) + (next - index) as u32
        {
            widths.push(Value::Integer(scaled(
                font.advance_width(codes[next].1) as i64,
                font.units_per_em(),
            )));
            next += 1;
        }
        items.push(Value::Integer(start as i64));
        items.push(Value::Array(widths));
        index = next;
    }
    Value::Array(items)
}

fn vertical_arrays(font: &TrueTypeFont, codes: &[(u16, u16)]) -> Option<Vec<(Value, Value)>> {
    font.vertical.as_ref()?;
    let mut items: Vec<Value> = Vec::new();
    for (code, gid) in codes {
        let advance = font.advance_height(*gid)? as i64;
        let origin = font.vertical_origin(*gid)? as i64;
        let w1y = -scaled(advance, font.units_per_em());
        let vy = scaled(origin, font.units_per_em());
        items.push(Value::Integer(*code as i64));
        items.push(Value::Array(vec![
            Value::Integer(w1y),
            Value::Integer(0),
            Value::Integer(vy),
        ]));
    }
    Some(vec![
        (
            Value::name(b"DW2"),
            Value::Array(vec![Value::Integer(880), Value::Integer(-1000)]),
        ),
        (Value::name(b"W2"), Value::Array(items)),
    ])
}

enum ResourceLocation {
    Direct,
    Missing,
    Reference(i64),
}

fn ensure_resource_dictionary(
    document: &mut Document,
    page_oid: i64,
    category: &[u8],
) -> Result<()> {
    let location = {
        let page = document
            .objects
            .get(&page_oid)
            .ok_or_else(|| font_error("page is missing"))?;
        let Value::Dictionary(entries) = &page.value else {
            return Err(font_error("the page is not a dictionary"));
        };
        match entries
            .iter()
            .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Resources"))
        {
            Some((_, Value::Reference { oid, .. })) => ResourceLocation::Reference(*oid),
            Some((_, Value::Dictionary(_))) => ResourceLocation::Direct,
            Some(_) => return Err(font_error("the page /Resources is malformed")),
            None => ResourceLocation::Missing,
        }
    };
    let target = match location {
        ResourceLocation::Reference(oid) => oid,
        ResourceLocation::Direct => page_oid,
        ResourceLocation::Missing => {
            let page = document
                .objects
                .get_mut(&page_oid)
                .ok_or_else(|| font_error("page is missing"))?;
            let Value::Dictionary(entries) = &mut page.value else {
                return Err(font_error("the page is not a dictionary"));
            };
            entries.push((Value::name(b"Resources"), Value::Dictionary(Vec::new())));
            page_oid
        }
    };
    if matches!(location, ResourceLocation::Reference(_)) {
        return add_category_entry(document, target, category);
    }
    add_category_entry(document, target, category)
}

fn add_category_entry(document: &mut Document, resources_oid: i64, category: &[u8]) -> Result<()> {
    let is_page = document.objects.get(&resources_oid).is_some_and(|object| {
        matches!(&object.value, Value::Dictionary(entries)
                if entries.iter().any(|(key, value)|
                    matches!(key, Value::Name(name) if name == b"Resources")
                    && matches!(value, Value::Dictionary(_))))
    });
    let entries: &mut Vec<(Value, Value)> = if is_page {
        let page = document
            .objects
            .get_mut(&resources_oid)
            .ok_or_else(|| font_error("page is missing"))?;
        let Value::Dictionary(entries) = &mut page.value else {
            return Err(font_error("the page is not a dictionary"));
        };
        match entries
            .iter_mut()
            .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Resources"))
        {
            Some((_, Value::Dictionary(resources))) => resources,
            _ => return Err(font_error("the page /Resources is malformed")),
        }
    } else {
        let object = document
            .objects
            .get_mut(&resources_oid)
            .ok_or_else(|| font_error("resources object is missing"))?;
        let Value::Dictionary(entries) = &mut object.value else {
            return Err(font_error("the resources object is not a dictionary"));
        };
        entries
    };
    match entries
        .iter_mut()
        .find(|(key, _)| matches!(key, Value::Name(name) if name == category))
    {
        Some((_, Value::Dictionary(_))) => {}
        Some(_) => return Err(font_error("the resource category is not a dictionary")),
        None => entries.push((
            Value::name(category.to_vec()),
            Value::Dictionary(Vec::new()),
        )),
    }
    Ok(())
}

impl Document {
    /// Embed the TrueType (`glyf`) or CFF-flavoured OpenType (`OTTO`)
    /// `font_data` on the page at `page` as the resource `resource_name`
    /// (in `/Resources /Font`) and encode `text` for it: a Type0 font
    /// with Identity-H encoding, `/W` widths from `hmtx` (and `W2` from
    /// `vmtx`/`VORG` when present), a subset stream tagged with the
    /// six-letter subset tag, a font descriptor and a ToUnicode CMap.
    ///
    /// A TrueType-outlined font becomes a CIDFontType2 descendant with a
    /// `FontFile2` stream (the `glyf` subset) and
    /// `/CIDToGIDMap /Identity`; a CFF-flavoured OpenType font becomes a
    /// CIDFontType0 descendant with a `FontFile3` stream
    /// (`/Subtype /OpenType`, the subset `OTTO`).
    pub fn embed_true_type_font(
        &mut self,
        page: usize,
        resource_name: &str,
        font_data: &[u8],
        text: &str,
    ) -> Result<EmbeddedFont> {
        let font = TrueTypeFont::parse(font_data)?;
        self.embed_parsed_font(page, resource_name, &font, text)
    }

    /// Embed face `face_index` of `font_data` — a face of a TrueType
    /// collection (`ttcf`), or a plain sfnt font when `face_index` is 0 —
    /// on the page at `page`. The embedding pipeline is the one of
    /// [`Document::embed_true_type_font`].
    pub fn embed_font_face(
        &mut self,
        page: usize,
        resource_name: &str,
        font_data: &[u8],
        face_index: usize,
        text: &str,
    ) -> Result<EmbeddedFont> {
        let font = TrueTypeFont::parse_face(font_data, face_index)?;
        self.embed_parsed_font(page, resource_name, &font, text)
    }

    fn embed_parsed_font(
        &mut self,
        page: usize,
        resource_name: &str,
        font: &TrueTypeFont,
        text: &str,
    ) -> Result<EmbeddedFont> {
        // Map each distinct character to its glyph id in the source font.
        let mut old_gids: BTreeMap<char, u16> = BTreeMap::new();
        for character in text.chars() {
            if let std::collections::btree_map::Entry::Vacant(entry) = old_gids.entry(character) {
                let gid = font.glyph_id(character).ok_or_else(|| {
                    font_error(format!(
                        "the font has no glyph for {character:?} (U+{:04X})",
                        character as u32
                    ))
                })?;
                entry.insert(gid);
            }
        }
        let old_gid_set: BTreeSet<u16> = old_gids.values().copied().collect();
        let subset = font.subset(&old_gid_set)?;
        let tag = subset_tag(&subset);
        let name = sanitized_name(font.postscript_name().unwrap_or("EmbeddedFont"));
        let base_font = format!("{tag}+{name}");
        let is_cff = font.is_cff();
        // The fontisan CFF subsetter compacts the glyph ids, so re-read the
        // subset's cmap and hmtx: text is encoded with the subset's glyph
        // ids (which are the CIDFontType0 CIDs, CID == GID for this CFF).
        let cff_subset = if is_cff {
            Some(TrueTypeFont::parse(&subset)?)
        } else {
            None
        };
        let metrics: &TrueTypeFont = cff_subset.as_ref().unwrap_or(font);
        let mut codes: BTreeMap<char, (u16, u16, u16)> = BTreeMap::new();
        for (character, old_gid) in &old_gids {
            let new_gid = match &cff_subset {
                Some(subset_font) => subset_font.glyph_id(*character).ok_or_else(|| {
                    font_error(format!(
                        "the CFF subset lost the glyph for {character:?} (U+{:04X})",
                        *character as u32
                    ))
                })?,
                None => *old_gid,
            };
            codes.insert(*character, (new_gid, *old_gid, new_gid));
        }
        let mut encoded = Vec::with_capacity(text.len() * 2);
        for character in text.chars() {
            let (code, _, _) = codes[&character];
            encoded.extend_from_slice(&code.to_be_bytes());
        }
        let glyphs: Vec<(char, u16)> = codes
            .iter()
            .map(|(character, (code, _, _))| (*character, *code))
            .collect();
        let mut sorted_codes: BTreeMap<u16, (u16, u16)> = BTreeMap::new();
        for (code, old_gid, metrics_gid) in codes.values() {
            sorted_codes
                .entry(*code)
                .or_insert((*old_gid, *metrics_gid));
        }
        let sorted_codes: Vec<(u16, u16, u16)> = sorted_codes
            .into_iter()
            .map(|(code, (old_gid, metrics_gid))| (code, old_gid, metrics_gid))
            .collect();
        let width_codes: Vec<(u16, u16)> = sorted_codes
            .iter()
            .map(|(code, _, metrics_gid)| (*code, *metrics_gid))
            .collect();
        let vertical_codes: Vec<(u16, u16)> = sorted_codes
            .iter()
            .map(|(code, old_gid, _)| (*code, *old_gid))
            .collect();

        let base_oid = self.objects.keys().copied().max().unwrap_or(0) + 1;
        let font_file_oid = base_oid;
        let descriptor_oid = base_oid + 1;
        let descendant_oid = base_oid + 2;
        let to_unicode_oid = base_oid + 3;
        let type0_oid = base_oid + 4;

        let reference = |oid: i64| Value::Reference { oid, gen: 0 };

        let subset_len = subset.len() as i64;
        let font_file = if is_cff {
            Value::Stream {
                dict: vec![(Value::name(b"Subtype"), Value::name(b"OpenType"))],
                bytes: subset,
            }
        } else {
            Value::Stream {
                dict: vec![(Value::name(b"Length1"), Value::Integer(subset_len))],
                bytes: subset,
            }
        };
        self.insert(Object::indirect(font_file, font_file_oid, 0));
        let mut descriptor_entries = vec![
            (Value::name(b"Type"), Value::name(b"FontDescriptor")),
            (
                Value::name(b"FontName"),
                Value::name(base_font.as_bytes().to_vec()),
            ),
            (Value::name(b"Flags"), Value::Integer(4)),
            (
                Value::name(b"FontBBox"),
                Value::Array(
                    font.bbox
                        .iter()
                        .map(|value| Value::Integer(scaled(i64::from(*value), font.units_per_em())))
                        .collect(),
                ),
            ),
            (Value::name(b"ItalicAngle"), Value::Integer(0)),
            (
                Value::name(b"Ascent"),
                Value::Integer(scaled(i64::from(font.ascent), font.units_per_em())),
            ),
            (
                Value::name(b"Descent"),
                Value::Integer(scaled(i64::from(font.descent), font.units_per_em())),
            ),
            (
                Value::name(b"CapHeight"),
                Value::Integer(scaled(i64::from(font.ascent), font.units_per_em())),
            ),
            (Value::name(b"StemV"), Value::Integer(80)),
        ];
        descriptor_entries.push(if is_cff {
            (Value::name(b"FontFile3"), reference(font_file_oid))
        } else {
            (Value::name(b"FontFile2"), reference(font_file_oid))
        });
        self.insert(Object::indirect(
            Value::Dictionary(descriptor_entries),
            descriptor_oid,
            0,
        ));
        let mut descendant_entries = vec![
            (Value::name(b"Type"), Value::name(b"Font")),
            (
                Value::name(b"Subtype"),
                Value::name(if is_cff {
                    b"CIDFontType0".as_slice()
                } else {
                    b"CIDFontType2".as_slice()
                }),
            ),
            (
                Value::name(b"BaseFont"),
                Value::name(base_font.as_bytes().to_vec()),
            ),
            (
                Value::name(b"CIDSystemInfo"),
                Value::Dictionary(vec![
                    (Value::name(b"Registry"), Value::string(b"Adobe")),
                    (Value::name(b"Ordering"), Value::string(b"Identity")),
                    (Value::name(b"Supplement"), Value::Integer(0)),
                ]),
            ),
            (Value::name(b"FontDescriptor"), reference(descriptor_oid)),
            (Value::name(b"DW"), Value::Integer(1000)),
            (Value::name(b"W"), widths_array(metrics, &width_codes)),
        ];
        if !is_cff {
            descendant_entries.push((Value::name(b"CIDToGIDMap"), Value::name(b"Identity")));
        }
        if let Some(vertical) = vertical_arrays(font, &vertical_codes) {
            descendant_entries.extend(vertical);
        }
        self.insert(Object::indirect(
            Value::Dictionary(descendant_entries),
            descendant_oid,
            0,
        ));
        self.insert(Object::indirect(
            Value::Stream {
                dict: Vec::new(),
                bytes: to_unicode_cmap(&glyphs).into_bytes(),
            },
            to_unicode_oid,
            0,
        ));
        self.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Font")),
                (Value::name(b"Subtype"), Value::name(b"Type0")),
                (
                    Value::name(b"BaseFont"),
                    Value::name(base_font.as_bytes().to_vec()),
                ),
                (Value::name(b"Encoding"), Value::name(b"Identity-H")),
                (
                    Value::name(b"DescendantFonts"),
                    Value::Array(vec![reference(descendant_oid)]),
                ),
                (Value::name(b"ToUnicode"), reference(to_unicode_oid)),
            ]),
            type0_oid,
            0,
        ));

        let page_oid = self
            .page(page)
            .and_then(|page| page.oid())
            .ok_or_else(|| font_error("the page has no indirect page object"))?;
        ensure_resource_dictionary(self, page_oid, b"Font")?;
        // Attach the font to the page's /Resources /Font dictionary.
        attach_font(self, page_oid, resource_name, type0_oid)?;

        Ok(EmbeddedFont {
            font_oid: type0_oid,
            encoded,
            tag,
            glyphs,
        })
    }
}

fn attach_font(
    document: &mut Document,
    page_oid: i64,
    resource_name: &str,
    font_oid: i64,
) -> Result<()> {
    let page = document
        .objects
        .get(&page_oid)
        .ok_or_else(|| font_error("page is missing"))?;
    let Value::Dictionary(entries) = &page.value else {
        return Err(font_error("the page is not a dictionary"));
    };
    let resources: Option<i64> = match entries
        .iter()
        .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Resources"))
    {
        Some((_, Value::Reference { oid, .. })) => Some(*oid),
        _ => None,
    };
    let resources_entries: &mut Vec<(Value, Value)> = if let Some(oid) = resources {
        match &mut document
            .objects
            .get_mut(&oid)
            .ok_or_else(|| font_error("the resources object is missing"))?
            .value
        {
            Value::Dictionary(entries) => entries,
            _ => return Err(font_error("the resources object is not a dictionary")),
        }
    } else {
        let page = document
            .objects
            .get_mut(&page_oid)
            .ok_or_else(|| font_error("page is missing"))?;
        let Value::Dictionary(entries) = &mut page.value else {
            return Err(font_error("the page is not a dictionary"));
        };
        match entries
            .iter_mut()
            .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Resources"))
        {
            Some((_, Value::Dictionary(resources))) => resources,
            _ => return Err(font_error("the page /Resources is malformed")),
        }
    };
    let font_entries: &mut Vec<(Value, Value)> = match resources_entries
        .iter_mut()
        .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Font"))
    {
        Some((_, Value::Dictionary(fonts))) => fonts,
        Some(_) => return Err(font_error("the /Resources /Font entry is malformed")),
        None => {
            resources_entries.push((Value::name(b"Font"), Value::Dictionary(Vec::new())));
            match resources_entries.last_mut() {
                Some((_, Value::Dictionary(fonts))) => fonts,
                _ => unreachable!(),
            }
        }
    };
    font_entries.retain(
        |(key, _)| !matches!(key, Value::Name(name) if name.as_slice() == resource_name.as_bytes()),
    );
    font_entries.push((
        Value::name(resource_name.as_bytes().to_vec()),
        Value::Reference {
            oid: font_oid,
            gen: 0,
        },
    ));
    Ok(())
}
