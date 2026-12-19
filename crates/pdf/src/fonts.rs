//! Font embedding for the writer (s9.5–s9.9): TrueType (`glyf`) parsing
//! and subsetting, the Type0 / CIDFontType2 Identity-H embedding, the
//! widths (`/W`, `/DW`, `W2` from `vmtx`/`VORG`), the `/ToUnicode` CMap
//! and the font descriptor with the `FontFile2` subset stream.
//!
//! The CID of a glyph is its glyph id (Identity-H with `/CIDToGIDMap
//! /Identity`); subsetting keeps the glyph numbering sparse, so the CIDs
//! stay valid without a CIDToGIDMap stream.

use std::collections::{BTreeMap, BTreeSet};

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

/// A TrueType (sfnt with a `glyf` table) font parsed for embedding.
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
}

impl TrueTypeFont {
    /// Parse the sfnt directory and the tables the embedder reads
    /// (`head`, `hhea`, `maxp`, `hmtx`, `loca`, `glyf`, `cmap`, `name`,
    /// and `vmtx`/`VORG` when present).
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 12 {
            return Err(font_error("not an sfnt font: too short"));
        }
        match &data[0..4] {
            b"OTTO" => {
                return Err(font_error(
                    "CFF-flavoured OpenType fonts are not supported yet",
                ))
            }
            b"ttcf" => return Err(font_error("font collections (ttcf) are not supported")),
            b"\x00\x01\x00\x00" | b"true" => {}
            _ => return Err(font_error("not a TrueType (sfnt) font")),
        }
        let num_tables = be_u16(data, 4).ok_or_else(|| font_error("bad sfnt header"))? as usize;
        let mut tables = BTreeMap::new();
        for index in 0..num_tables {
            let record = 12 + index * 16;
            let tag: [u8; 4] = data
                .get(record..record + 4)
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(|| font_error("truncated table directory"))?;
            let offset =
                be_u32(data, record + 8).ok_or_else(|| font_error("truncated directory"))? as usize;
            let length = be_u32(data, record + 12)
                .ok_or_else(|| font_error("truncated directory"))?
                as usize;
            if offset
                .checked_add(length)
                .is_none_or(|end| end > data.len())
            {
                return Err(font_error("table extends past the end of the font"));
            }
            tables.insert(tag, (offset, length));
        }
        let head = table(data, &tables, b"head")?;
        let units_per_em = be_u16(head, 18).ok_or_else(|| font_error("bad head table"))?;
        let index_to_loc_format = be_i16(head, 50).ok_or_else(|| font_error("bad head table"))?;
        let bbox = [
            be_i16(head, 36).ok_or_else(|| font_error("bad head table"))?,
            be_i16(head, 38).ok_or_else(|| font_error("bad head table"))?,
            be_i16(head, 40).ok_or_else(|| font_error("bad head table"))?,
            be_i16(head, 42).ok_or_else(|| font_error("bad head table"))?,
        ];
        let hhea = table(data, &tables, b"hhea")?;
        let ascent = be_i16(hhea, 4).ok_or_else(|| font_error("bad hhea table"))?;
        let descent = be_i16(hhea, 6).ok_or_else(|| font_error("bad hhea table"))?;
        let num_h_metrics = be_u16(hhea, 34).ok_or_else(|| font_error("bad hhea table"))?;
        let maxp = table(data, &tables, b"maxp")?;
        let num_glyphs = be_u16(maxp, 4).ok_or_else(|| font_error("bad maxp table"))?;
        let cmap = parse_cmap(table(data, &tables, b"cmap").ok());
        let postscript_name = parse_postscript_name(table(data, &tables, b"name").ok());
        let vertical = parse_vertical(data, &tables);
        Ok(Self {
            data: data.to_vec(),
            tables,
            units_per_em: if units_per_em == 0 {
                1000
            } else {
                units_per_em
            },
            num_glyphs,
            index_to_loc_format,
            num_h_metrics: num_h_metrics.max(1),
            ascent,
            descent,
            bbox,
            cmap,
            postscript_name,
            vertical,
        })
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

    /// A subset font keeping only `gids` (plus `.notdef` and composite
    /// components): the `glyf` and `loca` tables hold the kept glyphs at
    /// their original glyph ids (unused glyph ids are empty), so
    /// Identity-H CIDs stay valid. Returns the sfnt bytes.
    pub fn subset(&self, gids: &BTreeSet<u16>) -> Result<Vec<u8>> {
        let mut used: BTreeSet<u16> = BTreeSet::new();
        used.insert(0);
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
        Ok(build_sfnt(tables))
    }
}

fn parse_cmap(cmap: Option<&[u8]>) -> BTreeMap<u32, u16> {
    let mut map = BTreeMap::new();
    let Some(cmap) = cmap else {
        return map;
    };
    let Some(num_tables) = be_u16(cmap, 2) else {
        return map;
    };
    let mut best: Option<(u32, usize)> = None;
    for index in 0..num_tables as usize {
        let record = 4 + index * 8;
        let Some(platform) = be_u16(cmap, record) else {
            break;
        };
        let Some(encoding) = be_u16(cmap, record + 2) else {
            break;
        };
        let Some(offset) = be_u32(cmap, record + 4).map(|v| v as usize) else {
            break;
        };
        let Some(format) = be_u16(cmap, offset) else {
            continue;
        };
        let rank = match (platform, encoding, format) {
            (3, 10, 12) | (0, 4, 12) | (0, 6, 12) => 100,
            (3, 1, 4) | (0, 3, 4) | (0, 2, 4) | (0, 1, 4) => 50,
            _ => 0,
        };
        if rank > 0 && best.is_none_or(|(best_rank, _)| rank > best_rank) {
            best = Some((rank, offset));
        }
    }
    let Some((_, offset)) = best else {
        return map;
    };
    let Some(format) = be_u16(cmap, offset) else {
        return map;
    };
    if format == 4 {
        parse_cmap_format4(cmap, offset, &mut map);
    } else if format == 12 {
        parse_cmap_format12(cmap, offset, &mut map);
    }
    map
}

fn parse_cmap_format4(cmap: &[u8], offset: usize, map: &mut BTreeMap<u32, u16>) {
    let Some(seg_count) = be_u16(cmap, offset + 6).map(|v| (v / 2) as usize) else {
        return;
    };
    let end_codes = offset + 14;
    let start_codes = end_codes + seg_count * 2 + 2;
    let id_deltas = start_codes + seg_count * 2;
    let id_range_offsets = id_deltas + seg_count * 2;
    for segment in 0..seg_count {
        let Some(end) = be_u16(cmap, end_codes + segment * 2) else {
            return;
        };
        let Some(start) = be_u16(cmap, start_codes + segment * 2) else {
            return;
        };
        let Some(delta) = be_i16(cmap, id_deltas + segment * 2) else {
            return;
        };
        let Some(range_offset) = be_u16(cmap, id_range_offsets + segment * 2) else {
            return;
        };
        if start > end {
            continue;
        }
        for codepoint in start..=end {
            if codepoint == 0xFFFF {
                continue;
            }
            let glyph = if range_offset == 0 {
                codepoint.wrapping_add(delta as u16)
            } else {
                let position = id_range_offsets
                    + segment * 2
                    + range_offset as usize
                    + 2 * (codepoint - start) as usize;
                match be_u16(cmap, position) {
                    Some(0) | None => 0,
                    Some(value) => value.wrapping_add(delta as u16),
                }
            };
            if glyph != 0 {
                map.insert(u32::from(codepoint), glyph);
            }
        }
    }
}

fn parse_cmap_format12(cmap: &[u8], offset: usize, map: &mut BTreeMap<u32, u16>) {
    let Some(groups) = be_u32(cmap, offset + 12) else {
        return;
    };
    for group in 0..groups as usize {
        let record = offset + 16 + group * 12;
        let (Some(start), Some(end), Some(glyph)) = (
            be_u32(cmap, record),
            be_u32(cmap, record + 4),
            be_u32(cmap, record + 8),
        ) else {
            return;
        };
        for codepoint in start..=end.min(0x10FFFF) {
            let gid = glyph.wrapping_add(codepoint - start) as u16;
            if gid != 0 {
                map.insert(codepoint, gid);
            }
        }
    }
}

fn parse_postscript_name(name: Option<&[u8]>) -> Option<String> {
    let name = name?;
    let count = be_u16(name, 2)? as usize;
    let strings = be_u16(name, 4)? as usize;
    let mut best: Option<String> = None;
    for index in 0..count {
        let record = 6 + index * 12;
        let platform = be_u16(name, record)?;
        let name_id = be_u16(name, record + 6)?;
        if name_id != 6 {
            continue;
        }
        let length = be_u16(name, record + 8)? as usize;
        let offset = be_u16(name, record + 10)? as usize;
        let bytes = name.get(strings + offset..strings + offset + length)?;
        let text = if platform == 3 || platform == 0 {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            bytes.iter().map(|byte| char::from(*byte)).collect()
        };
        best = Some(text);
        if platform == 3 {
            break;
        }
    }
    best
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

fn build_sfnt(tables: BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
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
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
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

/// A font embedded as a Type0 / CIDFontType2 (Identity-H) font: the
/// CID of a glyph is its glyph id.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedFont {
    /// The Type0 font object number.
    pub font_oid: i64,
    /// The 2-byte big-endian glyph ids for the text passed to
    /// [`Document::embed_true_type_font`].
    pub encoded: Vec<u8>,
    /// The six-letter subset tag.
    pub tag: String,
    /// The `(character, glyph id)` pairs the font covers.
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

fn widths_array(font: &TrueTypeFont, gids: &[u16]) -> Value {
    let mut items: Vec<Value> = Vec::new();
    let mut index = 0usize;
    while index < gids.len() {
        let start = gids[index];
        let mut widths = vec![Value::Integer(scaled(
            font.advance_width(start) as i64,
            font.units_per_em(),
        ))];
        let mut next = index + 1;
        while next < gids.len() && gids[next] == start + (next - index) as u16 {
            widths.push(Value::Integer(scaled(
                font.advance_width(gids[next]) as i64,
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

fn vertical_arrays(font: &TrueTypeFont, gids: &[u16]) -> Option<Vec<(Value, Value)>> {
    font.vertical.as_ref()?;
    let mut items: Vec<Value> = Vec::new();
    for gid in gids {
        let advance = font.advance_height(*gid)? as i64;
        let origin = font.vertical_origin(*gid)? as i64;
        let w1y = -scaled(advance, font.units_per_em());
        let vy = scaled(origin, font.units_per_em());
        items.push(Value::Integer(*gid as i64));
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
    /// Embed the TrueType `font_data` on the page at `page` as the
    /// resource `resource_name` (in `/Resources /Font`) and encode `text`
    /// to glyph ids: a Type0 font with a CIDFontType2 descendant,
    /// Identity-H encoding, `/W` widths from `hmtx` (and `W2` from
    /// `vmtx`/`VORG` when present), the FontFile2 subset (six-letter
    /// tag), a font descriptor and a ToUnicode CMap.
    pub fn embed_true_type_font(
        &mut self,
        page: usize,
        resource_name: &str,
        font_data: &[u8],
        text: &str,
    ) -> Result<EmbeddedFont> {
        let font = TrueTypeFont::parse(font_data)?;
        let mut glyphs: Vec<(char, u16)> = Vec::new();
        let mut seen: BTreeMap<char, u16> = BTreeMap::new();
        let mut encoded = Vec::with_capacity(text.len() * 2);
        for character in text.chars() {
            let gid = seen.get(&character).copied().or_else(|| {
                let gid = font.glyph_id(character)?;
                seen.insert(character, gid);
                Some(gid)
            });
            let gid = gid.ok_or_else(|| {
                font_error(format!(
                    "the font has no glyph for {character:?} (U+{:04X})",
                    character as u32
                ))
            })?;
            encoded.extend_from_slice(&gid.to_be_bytes());
        }
        for (character, gid) in &seen {
            glyphs.push((*character, *gid));
        }
        let gid_set: BTreeSet<u16> = seen.values().copied().collect();
        let subset = font.subset(&gid_set)?;
        let tag = subset_tag(&subset);
        let name = sanitized_name(font.postscript_name().unwrap_or("EmbeddedFont"));
        let base_font = format!("{tag}+{name}");

        let base_oid = self.objects.keys().copied().max().unwrap_or(0) + 1;
        let font_file_oid = base_oid;
        let descriptor_oid = base_oid + 1;
        let descendant_oid = base_oid + 2;
        let to_unicode_oid = base_oid + 3;
        let type0_oid = base_oid + 4;

        let reference = |oid: i64| Value::Reference { oid, gen: 0 };
        let sorted_gids: Vec<u16> = seen
            .values()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        self.insert(Object::indirect(
            Value::Stream {
                dict: vec![(Value::name(b"Length1"), Value::Integer(subset.len() as i64))],
                bytes: subset,
            },
            font_file_oid,
            0,
        ));
        self.insert(Object::indirect(
            Value::Dictionary(vec![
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
                            .map(|value| {
                                Value::Integer(scaled(i64::from(*value), font.units_per_em()))
                            })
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
                (Value::name(b"FontFile2"), reference(font_file_oid)),
            ]),
            descriptor_oid,
            0,
        ));
        let mut descendant_entries = vec![
            (Value::name(b"Type"), Value::name(b"Font")),
            (Value::name(b"Subtype"), Value::name(b"CIDFontType2")),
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
            (Value::name(b"W"), widths_array(&font, &sorted_gids)),
            (Value::name(b"CIDToGIDMap"), Value::name(b"Identity")),
        ];
        if let Some(vertical) = vertical_arrays(&font, &sorted_gids) {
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
