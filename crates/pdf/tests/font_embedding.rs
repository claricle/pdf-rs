//! Writer acceptance for #14: TrueType and CFF-flavoured OpenType
//! parsing and subsetting, TrueType collection face selection, the
//! Type0 / CIDFontType2 and CIDFontType0 Identity-H embedding, /W (and
//! /W2), the ToUnicode CMap, the font descriptor and the FontFile2 /
//! FontFile3 subset streams — exercised on synthesised fonts so the
//! test runs everywhere.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use eikogram_pdf::fonts::{FontOutline, TrueTypeFont};
use eikogram_pdf::writer::write;
use eikogram_pdf::{parse, Document, Object, Value};

fn u16b(value: u16) -> [u8; 2] {
    value.to_be_bytes()
}

fn u32b(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&u16b(value));
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&u32b(value));
}

fn simple_glyph(width: i16, height: i16) -> Vec<u8> {
    let mut glyph = Vec::new();
    glyph.extend_from_slice(&i16b(1)); // numberOfContours
    glyph.extend_from_slice(&i16b(0)); // xMin
    glyph.extend_from_slice(&i16b(0)); // yMin
    glyph.extend_from_slice(&i16b(width)); // xMax
    glyph.extend_from_slice(&i16b(height)); // yMax
    push_u16(&mut glyph, 3); // endPtsOfContours
    push_u16(&mut glyph, 0); // instructionLength
    glyph.extend_from_slice(&[0x01; 4]); // on-curve, 16-bit deltas
    for delta in [0i16, width, 0, -width] {
        glyph.extend_from_slice(&i16b(delta));
    }
    for delta in [0i16, 0, height, 0] {
        glyph.extend_from_slice(&i16b(delta));
    }
    glyph
}

fn i16b(value: i16) -> [u8; 2] {
    value.to_be_bytes()
}

fn head_table() -> Vec<u8> {
    let mut t = vec![0u8; 54];
    t[0..4].copy_from_slice(&u32b(0x0001_0000)); // version
    t[4..8].copy_from_slice(&u32b(0x0001_0000)); // fontRevision
    t[12..16].copy_from_slice(&u32b(0x5F0F_3CF5)); // magicNumber
    t[18..20].copy_from_slice(&u16b(1000)); // unitsPerEm
    t[40..42].copy_from_slice(&i16b(500));
    t[42..44].copy_from_slice(&i16b(700));
    t[46..48].copy_from_slice(&u16b(8));
    t[50..52].copy_from_slice(&i16b(1)); // indexToLocFormat: long
    t
}

fn hhea_table() -> Vec<u8> {
    let mut t = vec![0u8; 36];
    t[0..4].copy_from_slice(&u32b(0x0001_0000));
    t[4..6].copy_from_slice(&i16b(800));
    t[6..8].copy_from_slice(&i16b(-200));
    t[18..20].copy_from_slice(&i16b(1));
    t[34..36].copy_from_slice(&u16b(3)); // numberOfHMetrics
    t
}

fn maxp_table() -> Vec<u8> {
    let mut t = vec![0u8; 32];
    t[0..4].copy_from_slice(&u32b(0x0001_0000));
    t[4..6].copy_from_slice(&u16b(3)); // numGlyphs
    t
}

fn maxp_table_cff() -> Vec<u8> {
    let mut t = vec![0u8; 6];
    t[0..4].copy_from_slice(&u32b(0x0000_5000)); // version 0.5
    t[4..6].copy_from_slice(&u16b(3)); // numGlyphs
    t
}

fn head_table_cff() -> Vec<u8> {
    let mut t = head_table();
    t[50..52].copy_from_slice(&i16b(0)); // indexToLocFormat: short (unused by CFF)
    t
}

fn os2_table() -> Vec<u8> {
    let mut t = vec![0u8; 78];
    push_at_u16(&mut t, 4, 400); // usWeightClass
    push_at_u16(&mut t, 6, 5); // usWidthClass
    push_at_u16(&mut t, 62, 0x0040); // fsSelection: REGULAR
    push_at_u16(&mut t, 64, 0x41); // usFirstCharIndex
    push_at_u16(&mut t, 66, 0x42); // usLastCharIndex
    push_at_i16(&mut t, 68, 800); // sTypoAscender
    push_at_i16(&mut t, 70, -200); // sTypoDescender
    push_at_u16(&mut t, 74, 800); // usWinAscent
    push_at_u16(&mut t, 76, 200); // usWinDescent
    t
}

fn post_table() -> Vec<u8> {
    let mut t = vec![0u8; 32];
    t[0..4].copy_from_slice(&u32b(0x0003_0000)); // version 3.0: no glyph names
    t[8..10].copy_from_slice(&i16b(-100)); // underlinePosition
    t[10..12].copy_from_slice(&i16b(50)); // underlineThickness
    t
}

fn push_at_u16(data: &mut [u8], offset: usize, value: u16) {
    data[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn push_at_i16(data: &mut [u8], offset: usize, value: i16) {
    data[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn hmtx_table() -> Vec<u8> {
    hmtx_table_with([500, 600, 700])
}

fn hmtx_table_with(advances: [u16; 3]) -> Vec<u8> {
    let mut t = Vec::new();
    for advance in advances {
        push_u16(&mut t, advance);
        t.extend_from_slice(&i16b(0));
    }
    t
}

fn cmap_table() -> Vec<u8> {
    let mut f4 = Vec::new();
    push_u16(&mut f4, 4); // format
    push_u16(&mut f4, 32); // length
    push_u16(&mut f4, 0); // language
    push_u16(&mut f4, 4); // segCountX2
    push_u16(&mut f4, 4); // searchRange
    push_u16(&mut f4, 1); // entrySelector
    push_u16(&mut f4, 0); // rangeShift
    push_u16(&mut f4, 0x0042); // endCode[0] = 'B'
    push_u16(&mut f4, 0xFFFF); // endCode[1]
    push_u16(&mut f4, 0); // reservedPad
    push_u16(&mut f4, 0x0041); // startCode[0] = 'A'
    push_u16(&mut f4, 0xFFFF); // startCode[1]
    push_u16(&mut f4, 0xFFC0); // idDelta[0] = 1 - 0x41
    push_u16(&mut f4, 1); // idDelta[1]
    push_u16(&mut f4, 0); // idRangeOffset[0]
    push_u16(&mut f4, 0); // idRangeOffset[1]
    let mut cmap = Vec::new();
    push_u16(&mut cmap, 0); // version
    push_u16(&mut cmap, 1); // numTables
    push_u16(&mut cmap, 3); // platformID
    push_u16(&mut cmap, 1); // encodingID
    push_u32(&mut cmap, 12); // offset
    cmap.extend_from_slice(&f4);
    cmap
}

fn name_table() -> Vec<u8> {
    name_table_named("TestFont")
}

fn name_table_named(name: &str) -> Vec<u8> {
    let name: Vec<u8> = name
        .encode_utf16()
        .flat_map(|unit| unit.to_be_bytes())
        .collect();
    let mut t = Vec::new();
    push_u16(&mut t, 0); // format
    push_u16(&mut t, 1); // count
    push_u16(&mut t, 18); // stringOffset
    push_u16(&mut t, 3); // platformID
    push_u16(&mut t, 1); // encodingID
    push_u16(&mut t, 0x0409);
    push_u16(&mut t, 6); // PostScript name
    push_u16(&mut t, name.len() as u16);
    push_u16(&mut t, 0);
    t.extend_from_slice(&name);
    t
}

fn build_test_font(with_vertical: bool) -> Vec<u8> {
    build_test_font_with([500, 600, 700], with_vertical)
}

fn build_test_font_with(advances: [u16; 3], with_vertical: bool) -> Vec<u8> {
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"cmap", cmap_table()),
        (*b"glyf", Vec::new()),
        (*b"head", head_table()),
        (*b"hhea", hhea_table()),
        (*b"hmtx", hmtx_table_with(advances)),
        (*b"loca", Vec::new()),
        (*b"maxp", maxp_table()),
        (*b"name", name_table()),
    ];
    let glyph1 = simple_glyph(400, 600);
    let glyph2 = simple_glyph(400, 500);
    let mut glyf = Vec::new();
    let mut offsets: Vec<u32> = vec![0, 0];
    glyf.extend_from_slice(&glyph1);
    offsets.push(glyf.len() as u32);
    glyf.extend_from_slice(&glyph2);
    offsets.push(glyf.len() as u32);
    let mut loca = Vec::new();
    for offset in &offsets {
        push_u32(&mut loca, *offset);
    }
    for (tag, data) in &mut tables {
        if tag == b"glyf" {
            *data = glyf.clone();
        }
        if tag == b"loca" {
            *data = loca.clone();
        }
    }
    if with_vertical {
        let mut vhea = vec![0u8; 36];
        vhea[0..4].copy_from_slice(&u32b(0x0001_0000));
        vhea[34..36].copy_from_slice(&u16b(3));
        let mut vmtx = Vec::new();
        for _ in 0..3 {
            push_u16(&mut vmtx, 1000); // advanceHeight
            vmtx.extend_from_slice(&i16b(0));
        }
        let mut vorg = Vec::new();
        push_u16(&mut vorg, 1); // major
        push_u16(&mut vorg, 0); // minor
        vorg.extend_from_slice(&i16b(880)); // defaultVertOriginY
        push_u16(&mut vorg, 0); // numVertOriginYMetrics
        tables.push((*b"vhea", vhea));
        tables.push((*b"vmtx", vmtx));
        tables.push((*b"VORG", vorg));
    }
    tables.sort_by_key(|a| a.0);
    assemble_sfnt(tables)
}

fn checksum(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

fn assemble_sfnt(tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    assemble_sfnt_with_version([0x00, 0x01, 0x00, 0x00], tables)
}

fn assemble_sfnt_with_version(version: [u8; 4], tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    let count = tables.len() as u16;
    let entry_selector = 15 - count.leading_zeros() as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = count * 16 - search_range;
    let mut out = Vec::new();
    out.extend_from_slice(&version);
    push_u16(&mut out, count);
    push_u16(&mut out, search_range);
    push_u16(&mut out, entry_selector);
    push_u16(&mut out, range_shift);
    let mut offset = 12 + 16 * tables.len();
    let mut records = Vec::new();
    let mut body = Vec::new();
    for (tag, data) in &tables {
        records.push((*tag, checksum(data), offset as u32, data.len() as u32));
        let padded = (data.len() + 3) & !3;
        body.extend_from_slice(data);
        body.resize(body.len() + (padded - data.len()), 0);
        offset += padded;
    }
    for (tag, sum, table_offset, length) in records {
        out.extend_from_slice(&tag);
        push_u32(&mut out, sum);
        push_u32(&mut out, table_offset);
        push_u32(&mut out, length);
    }
    out.extend_from_slice(&body);
    out
}

/// Build a CFF INDEX from its item bytes.
fn cff_index(items: &[Vec<u8>]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0];
    }
    let mut offsets = vec![1u32];
    let mut total = 1u32;
    for item in items {
        total += item.len() as u32;
        offsets.push(total);
    }
    let off_size: usize = if total <= 0xFF {
        1
    } else if total <= 0xFFFF {
        2
    } else if total <= 0xFF_FFFF {
        3
    } else {
        4
    };
    let mut out = Vec::new();
    push_u16(&mut out, items.len() as u16);
    out.push(off_size as u8);
    for offset in offsets {
        let bytes = offset.to_be_bytes();
        out.extend_from_slice(&bytes[4 - off_size..]);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

/// A CFF DICT integer operand (the 5-byte int32 form).
fn cff_dict_int(value: i32) -> Vec<u8> {
    let mut out = vec![29];
    out.extend_from_slice(&value.to_be_bytes());
    out
}

/// A CFF DICT integer operand: small numbers in the compact 1-byte form.
fn cff_dict_small(value: i32) -> Vec<u8> {
    if (-107..=107).contains(&value) {
        vec![(value + 139) as u8]
    } else {
        cff_dict_int(value)
    }
}

/// A Type 2 charstring drawing a rectangular outline; the leading
/// operand is the glyph width in the font's charstring units.
fn cff_charstring(advance: i32, width: i32, height: i32) -> Vec<u8> {
    let mut cs = Vec::new();
    cs.extend(cff_dict_small(advance));
    cs.extend(cff_dict_small(5));
    cs.extend(cff_dict_small(5));
    cs.push(21); // rmoveto
    cs.extend(cff_dict_small(width));
    cs.push(6); // hlineto
    cs.extend(cff_dict_small(height));
    cs.push(7); // vlineto
    cs.extend(cff_dict_small(-width));
    cs.push(6); // hlineto
    cs.push(14); // endchar
    cs
}

/// A minimal CFF version 1 table with three glyphs: `.notdef`, a box and
/// a smaller box, on the predefined ISOAdobe charset (so CID == GID).
fn build_cff_table() -> Vec<u8> {
    let name_index = cff_index(&[b"TestCffFont".to_vec()]);
    let string_index = cff_index(&[]);
    let global_subrs = cff_index(&[]);
    let charstrings = cff_index(&[
        vec![14], // .notdef: endchar
        cff_charstring(600, 60, 80),
        cff_charstring(700, 40, 50),
    ]);
    // Private DICT: defaultWidthX 0 (operator 12 20).
    let private: Vec<u8> = vec![139, 12, 20];
    let make_top = |charstrings_offset: i32, private_offset: i32| -> Vec<u8> {
        let mut dict = Vec::new();
        // FontBBox [0 0 500 700] (operator 5).
        for value in [0, 0, 500, 700] {
            dict.extend(cff_dict_small(value));
        }
        dict.push(5);
        // CharStrings (operator 17).
        dict.extend(cff_dict_int(charstrings_offset));
        dict.push(17);
        // Private [size offset] (operator 18).
        dict.extend(cff_dict_small(private.len() as i32));
        dict.extend(cff_dict_int(private_offset));
        dict.push(18);
        dict
    };
    let header = vec![1u8, 0, 4, 2];
    let top_template = cff_index(&[make_top(0, 0)]);
    let prefix = header.len()
        + name_index.len()
        + top_template.len()
        + string_index.len()
        + global_subrs.len();
    let charstrings_offset = prefix;
    let private_offset = charstrings_offset + charstrings.len();
    let top_index = cff_index(&[make_top(charstrings_offset as i32, private_offset as i32)]);
    assert_eq!(top_index.len(), top_template.len());
    let mut out = Vec::new();
    out.extend(header);
    out.extend(name_index);
    out.extend(top_index);
    out.extend(string_index);
    out.extend(global_subrs);
    out.extend(charstrings);
    out.extend(private);
    out
}

/// Build a CFF-flavoured OpenType (`OTTO`) test font.
fn build_cff_test_font() -> Vec<u8> {
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"CFF ", build_cff_table()),
        (*b"OS/2", os2_table()),
        (*b"cmap", cmap_table()),
        (*b"head", head_table_cff()),
        (*b"hhea", hhea_table()),
        (*b"hmtx", hmtx_table()),
        (*b"maxp", maxp_table_cff()),
        (*b"name", name_table_named("TestCffFont")),
        (*b"post", post_table()),
    ];
    tables.sort_by_key(|a| a.0);
    assemble_sfnt_with_version(*b"OTTO", tables)
}

/// Wrap standalone sfnt faces into a TrueType collection (`ttcf`): the
/// table records' offsets become absolute from the start of the
/// collection file.
fn build_ttc(faces: &[Vec<u8>]) -> Vec<u8> {
    let header_len = 12 + 4 * faces.len();
    let mut face_offsets = Vec::new();
    let mut cursor = header_len;
    for face in faces {
        let num_tables = u16::from_be_bytes([face[4], face[5]]) as usize;
        face_offsets.push(cursor as u32);
        cursor += 12 + 16 * num_tables;
        for index in 0..num_tables {
            let record = 12 + 16 * index;
            let length = u32::from_be_bytes([
                face[record + 12],
                face[record + 13],
                face[record + 14],
                face[record + 15],
            ]) as usize;
            cursor += (length + 3) & !3;
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"ttcf");
    push_u32(&mut out, 0x0001_0000);
    push_u32(&mut out, faces.len() as u32);
    for offset in &face_offsets {
        push_u32(&mut out, *offset);
    }
    for (face_index, face) in faces.iter().enumerate() {
        let num_tables = u16::from_be_bytes([face[4], face[5]]) as usize;
        let directory_end = face_offsets[face_index] as usize + 12 + 16 * num_tables;
        let mut records = Vec::new();
        let mut table_data = Vec::new();
        let mut table_cursor = directory_end;
        for index in 0..num_tables {
            let record = 12 + 16 * index;
            let tag = face[record..record + 4].to_vec();
            let table_checksum = face[record + 4..record + 8].to_vec();
            let old_offset = u32::from_be_bytes([
                face[record + 8],
                face[record + 9],
                face[record + 10],
                face[record + 11],
            ]) as usize;
            let length = u32::from_be_bytes([
                face[record + 12],
                face[record + 13],
                face[record + 14],
                face[record + 15],
            ]) as usize;
            records.push((tag, table_checksum, table_cursor as u32, length as u32));
            table_data.extend_from_slice(&face[old_offset..old_offset + length]);
            let padded = (length + 3) & !3;
            table_data.resize(table_data.len() + (padded - length), 0);
            table_cursor += padded;
        }
        assert_eq!(out.len(), face_offsets[face_index] as usize);
        out.extend_from_slice(&face[..12]);
        for (tag, table_checksum, offset, length) in records {
            out.extend_from_slice(&tag);
            out.extend_from_slice(&table_checksum);
            push_u32(&mut out, offset);
            push_u32(&mut out, length);
        }
        out.extend_from_slice(&table_data);
        assert_eq!(out.len(), table_cursor);
    }
    out
}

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
                    Value::Integer(612),
                    Value::Integer(792),
                ]),
            ),
            (
                Value::name(b"Contents"),
                Value::Reference { oid: 4, gen: 0 },
            ),
        ]),
        3,
        0,
    ));
    document.insert(Object::indirect(
        Value::Stream {
            dict: Vec::new(),
            bytes: Vec::new(),
        },
        4,
        0,
    ));
    document.trailer = Some(Value::Dictionary(vec![(
        Value::name(b"Root"),
        Value::Reference { oid: 1, gen: 0 },
    )]));
    document
}

fn resolve<'a>(document: &'a Document, value: &'a Value) -> &'a Value {
    match value {
        Value::Reference { oid, gen } => &document.object(*oid, *gen).unwrap().value,
        other => other,
    }
}

fn embedded_document() -> (Document, eikogram_pdf::fonts::EmbeddedFont) {
    embedded_document_for(&build_test_font(true), "AB")
}

fn embedded_document_for(font: &[u8], text: &str) -> (Document, eikogram_pdf::fonts::EmbeddedFont) {
    let mut document = one_page_document();
    let embedded = document.embed_true_type_font(0, "F1", font, text).unwrap();
    finish_with_text(document, &embedded)
}

fn embedded_collection_document(
    ttc: &[u8],
    face: usize,
    text: &str,
) -> (Document, eikogram_pdf::fonts::EmbeddedFont) {
    let mut document = one_page_document();
    let embedded = document.embed_font_face(0, "F1", ttc, face, text).unwrap();
    finish_with_text(document, &embedded)
}

fn finish_with_text(
    mut document: Document,
    embedded: &eikogram_pdf::fonts::EmbeddedFont,
) -> (Document, eikogram_pdf::fonts::EmbeddedFont) {
    let content = format!("BT /F1 12 Tf 72 700 Td {} Tj ET", embedded.hex());
    document.insert(Object::indirect(
        Value::Stream {
            dict: Vec::new(),
            bytes: content.into_bytes(),
        },
        4,
        0,
    ));
    (document, embedded.clone())
}

fn pdfjs_text(document: &Document, stem: &str) -> String {
    let Some(module) = std::env::var_os("PDFJS_MODULE") else {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return String::new();
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
        .join("pdfjs_text.mjs");
    let path = std::env::temp_dir().join(format!("eikogram-pdf-{stem}-{}.pdf", std::process::id()));
    fs::write(&path, write(document).unwrap()).unwrap();
    let output = Command::new("node")
        .arg(&script)
        .arg(&path)
        .env("PDFJS_MODULE", &module)
        .output()
        .expect("node runs the PDF.js text probe");
    fs::remove_file(&path).ok();
    assert!(
        output.status.success(),
        "PDF.js probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the probe prints JSON");
    observed["texts"][0].as_str().unwrap_or("").to_string()
}

fn verapdf_pdfa4(document: &Document, stem: &str) -> Option<String> {
    let home = std::env::var_os("VERAPDF_HOME")?;
    use eikogram_pdf::writer::{write_conforming, Conformance, PdfA4Level};
    let bytes = write_conforming(
        document,
        Conformance {
            pdfa4: Some(PdfA4Level::Basic),
            ..Conformance::default()
        },
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!(
        "eikogram-pdf-{stem}-verapdf-{}.pdf",
        std::process::id()
    ));
    fs::write(&path, &bytes).unwrap();
    let classpath = format!("{}/bin/*", std::path::Path::new(&home).display());
    let output = Command::new("java")
        .arg("-Djava.awt.headless=true")
        .arg("-classpath")
        .arg(&classpath)
        .arg("-Dfile.encoding=UTF8")
        .arg("--add-exports=java.base/sun.security.pkcs=ALL-UNNAMED")
        .arg("org.verapdf.apps.GreenfieldCliWrapper")
        .arg("-f")
        .arg("4")
        .arg("--format")
        .arg("text")
        .arg(&path)
        .output()
        .expect("java runs veraPDF");
    fs::remove_file(&path).ok();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stdout.contains("PASS") && !stdout.contains("FAIL"),
        "veraPDF did not pass: {stdout}{stderr}"
    );
    Some(stdout)
}

#[test]
fn the_true_type_parser_reads_the_core_tables() {
    let font = build_test_font(false);
    let parsed = TrueTypeFont::parse(&font).unwrap();
    assert_eq!(parsed.units_per_em(), 1000);
    assert_eq!(parsed.num_glyphs(), 3);
    assert_eq!(parsed.postscript_name(), Some("TestFont"));
    assert_eq!(parsed.glyph_id('A'), Some(1));
    assert_eq!(parsed.glyph_id('B'), Some(2));
    assert_eq!(parsed.glyph_id('C'), None);
    assert_eq!(parsed.advance_width(0), 500);
    assert_eq!(parsed.advance_width(1), 600);
    assert_eq!(parsed.advance_width(2), 700);
    assert!(!parsed.glyph_data(1).is_empty());
    assert!(parsed.glyph_data(0).is_empty());

    let vertical = TrueTypeFont::parse(&build_test_font(true)).unwrap();
    assert_eq!(vertical.advance_height(1), Some(1000));
    assert_eq!(vertical.vertical_origin(1), Some(880));
}

#[test]
fn subsetting_drops_unused_glyphs_and_keeps_glyph_ids() {
    let font = build_test_font(false);
    let parsed = TrueTypeFont::parse(&font).unwrap();
    let subset_bytes = parsed.subset(&BTreeSet::from([1])).unwrap();
    assert!(subset_bytes.len() < font.len(), "the subset is smaller");
    let subset = TrueTypeFont::parse(&subset_bytes).unwrap();
    assert_eq!(subset.num_glyphs(), 3);
    assert_eq!(subset.advance_width(1), 600);
    let trimmed = |data: &[u8]| {
        let mut end = data.len();
        while end > 0 && data[end - 1] == 0 {
            end -= 1;
        }
        data[..end].to_vec()
    };
    assert_eq!(trimmed(subset.glyph_data(1)), trimmed(parsed.glyph_data(1)));
    assert!(subset.glyph_data(2).is_empty());
    assert!(subset.glyph_data(0).is_empty());
    let again = subset.subset(&BTreeSet::from([1])).unwrap();
    assert_eq!(again, subset_bytes);
}

#[test]
fn an_embedded_true_type_font_writes_the_type0_pipeline() {
    let (document, embedded) = embedded_document();
    assert_eq!(embedded.encoded, vec![0x00, 0x01, 0x00, 0x02]);
    assert_eq!(embedded.hex(), "<00010002>");
    assert_eq!(embedded.tag.len(), 6);
    assert!(embedded.tag.chars().all(|c| c.is_ascii_uppercase()));
    assert_eq!(embedded.glyphs, vec![('A', 1), ('B', 2)]);

    let bytes = write(&document).unwrap();
    let reparsed = parse(&bytes).unwrap();
    let page = reparsed.page(0).unwrap();
    let resources = resolve(&reparsed, page.dict().get(b"Resources").unwrap());
    let fonts = resources.get(b"Font").unwrap();
    let type0 = resolve(&reparsed, fonts.get(b"F1").unwrap());
    assert_eq!(type0.get(b"Subtype"), Some(&Value::name(b"Type0")));
    assert_eq!(type0.get(b"Encoding"), Some(&Value::name(b"Identity-H")));

    let descendants = type0
        .get(b"Descendants")
        .or_else(|| type0.get(b"DescendantFonts"))
        .unwrap();
    let Value::Array(descendants) = descendants else {
        panic!("DescendantFonts is not an array");
    };
    let cid = resolve(&reparsed, &descendants[0]);
    assert_eq!(cid.get(b"Subtype"), Some(&Value::name(b"CIDFontType2")));
    assert_eq!(cid.get(b"DW"), Some(&Value::Integer(1000)));
    assert_eq!(cid.get(b"CIDToGIDMap"), Some(&Value::name(b"Identity")));
    assert_eq!(
        cid.get(b"W"),
        Some(&Value::Array(vec![
            Value::Integer(1),
            Value::Array(vec![Value::Integer(600), Value::Integer(700)]),
        ]))
    );
    assert_eq!(
        cid.get(b"DW2"),
        Some(&Value::Array(vec![
            Value::Integer(880),
            Value::Integer(-1000)
        ]))
    );
    assert_eq!(
        cid.get(b"W2"),
        Some(&Value::Array(vec![
            Value::Integer(1),
            Value::Array(vec![
                Value::Integer(-1000),
                Value::Integer(0),
                Value::Integer(880)
            ]),
            Value::Integer(2),
            Value::Array(vec![
                Value::Integer(-1000),
                Value::Integer(0),
                Value::Integer(880)
            ]),
        ]))
    );

    let descriptor = resolve(&reparsed, cid.get(b"FontDescriptor").unwrap());
    let font_name = descriptor.get(b"FontName").unwrap();
    assert!(matches!(font_name, Value::Name(name) if name.len() > 6 && name[6] == b'+'));
    let font_file = resolve(&reparsed, descriptor.get(b"FontFile2").unwrap());
    let Value::Stream { bytes: subset, .. } = font_file else {
        panic!("FontFile2 is not a stream");
    };
    let subset = TrueTypeFont::parse(subset).unwrap();
    assert_eq!(subset.num_glyphs(), 3);
    let original = TrueTypeFont::parse(&build_test_font(true)).unwrap();
    let mut expected = original.glyph_data(1).to_vec();
    let mut actual = subset.glyph_data(1).to_vec();
    while expected.last() == Some(&0) {
        expected.pop();
    }
    while actual.last() == Some(&0) {
        actual.pop();
    }
    assert_eq!(actual, expected);

    let to_unicode = resolve(&reparsed, type0.get(b"ToUnicode").unwrap());
    let Value::Stream { bytes: cmap, .. } = to_unicode else {
        panic!("ToUnicode is not a stream");
    };
    let cmap = String::from_utf8_lossy(cmap);
    assert!(cmap.contains("<0001> <0041>"), "{cmap}");
    assert!(cmap.contains("<0002> <0042>"), "{cmap}");
    assert!(cmap.contains("begincmap") && cmap.contains("endcmap"));
}

#[test]
fn pdfjs_extracts_the_text_of_an_embedded_font() {
    let Some(module) = std::env::var_os("PDFJS_MODULE") else {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
        .join("pdfjs_text.mjs");
    let (document, _) = embedded_document();
    let path = std::env::temp_dir().join(format!("eikogram-pdf-font-{}.pdf", std::process::id()));
    fs::write(&path, write(&document).unwrap()).unwrap();
    let output = Command::new("node")
        .arg(&script)
        .arg(&path)
        .env("PDFJS_MODULE", &module)
        .output()
        .expect("node runs the PDF.js text probe");
    fs::remove_file(&path).ok();
    assert!(
        output.status.success(),
        "PDF.js probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the probe prints JSON");
    assert_eq!(observed["texts"][0], "AB");
}

#[test]
fn the_embedded_font_passes_verapdf_pdfa4() {
    let Some(home) = std::env::var_os("VERAPDF_HOME") else {
        eprintln!("skipping: VERAPDF_HOME is not set");
        return;
    };
    use eikogram_pdf::writer::{write_conforming, Conformance, PdfA4Level};
    let (document, _) = embedded_document();
    let bytes = write_conforming(
        &document,
        Conformance {
            pdfa4: Some(PdfA4Level::Basic),
            ..Conformance::default()
        },
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!(
        "eikogram-pdf-font-verapdf-{}.pdf",
        std::process::id()
    ));
    fs::write(&path, &bytes).unwrap();
    let classpath = format!("{}/bin/*", std::path::Path::new(&home).display());
    let output = Command::new("java")
        .arg("-Djava.awt.headless=true")
        .arg("-classpath")
        .arg(&classpath)
        .arg("-Dfile.encoding=UTF8")
        .arg("--add-exports=java.base/sun.security.pkcs=ALL-UNNAMED")
        .arg("org.verapdf.apps.GreenfieldCliWrapper")
        .arg("-f")
        .arg("4")
        .arg("--format")
        .arg("text")
        .arg(&path)
        .output()
        .expect("java runs veraPDF");
    fs::remove_file(&path).ok();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("PASS") && !stdout.contains("FAIL"),
        "veraPDF did not pass: {stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn the_cff_open_type_parser_reads_the_core_tables() {
    let font = build_cff_test_font();
    let parsed = TrueTypeFont::parse(&font).unwrap();
    assert_eq!(parsed.outline(), FontOutline::Cff);
    assert!(parsed.is_cff());
    assert_eq!(parsed.units_per_em(), 1000);
    assert_eq!(parsed.num_glyphs(), 3);
    assert_eq!(parsed.postscript_name(), Some("TestCffFont"));
    assert_eq!(parsed.glyph_id('A'), Some(1));
    assert_eq!(parsed.glyph_id('B'), Some(2));
    assert_eq!(parsed.glyph_id('C'), None);
    assert_eq!(parsed.advance_width(0), 500);
    assert_eq!(parsed.advance_width(1), 600);
    assert_eq!(parsed.advance_width(2), 700);
}

#[test]
fn cff_subsetting_compacts_the_glyphs() {
    let font = build_cff_test_font();
    let parsed = TrueTypeFont::parse(&font).unwrap();
    let subset_bytes = parsed.subset(&BTreeSet::from([1])).unwrap();
    assert!(subset_bytes.len() < font.len(), "the subset is smaller");
    let subset = TrueTypeFont::parse(&subset_bytes).unwrap();
    assert!(subset.is_cff());
    assert_eq!(subset.outline(), FontOutline::Cff);
    assert_eq!(subset.num_glyphs(), 2);
    assert_eq!(subset.glyph_id('A'), Some(1));
    assert_eq!(subset.glyph_id('B'), None);
    assert_eq!(subset.advance_width(1), 600);

    let keep_two_bytes = parsed.subset(&BTreeSet::from([2])).unwrap();
    let keep_two = TrueTypeFont::parse(&keep_two_bytes).unwrap();
    assert_eq!(keep_two.num_glyphs(), 2);
    assert_eq!(keep_two.glyph_id('B'), Some(1));
    assert_eq!(keep_two.advance_width(1), 700);

    let again = subset.subset(&BTreeSet::from([1])).unwrap();
    let again_parsed = TrueTypeFont::parse(&again).unwrap();
    assert_eq!(again_parsed.glyph_id('A'), Some(1));
}

#[test]
fn an_embedded_cff_open_type_font_writes_cidfont_type0_and_fontfile3() {
    let (document, embedded) = embedded_document_for(&build_cff_test_font(), "AB");
    assert_eq!(embedded.encoded, vec![0x00, 0x01, 0x00, 0x02]);
    assert_eq!(embedded.hex(), "<00010002>");
    assert_eq!(embedded.tag.len(), 6);
    assert!(embedded.tag.chars().all(|c| c.is_ascii_uppercase()));
    assert_eq!(embedded.glyphs, vec![('A', 1), ('B', 2)]);

    let bytes = write(&document).unwrap();
    let reparsed = parse(&bytes).unwrap();
    let page = reparsed.page(0).unwrap();
    let resources = resolve(&reparsed, page.dict().get(b"Resources").unwrap());
    let fonts = resources.get(b"Font").unwrap();
    let type0 = resolve(&reparsed, fonts.get(b"F1").unwrap());
    assert_eq!(type0.get(b"Subtype"), Some(&Value::name(b"Type0")));
    assert_eq!(type0.get(b"Encoding"), Some(&Value::name(b"Identity-H")));

    let Value::Array(descendants) = type0.get(b"DescendantFonts").unwrap() else {
        panic!("DescendantFonts is not an array");
    };
    let cid = resolve(&reparsed, &descendants[0]);
    assert_eq!(cid.get(b"Subtype"), Some(&Value::name(b"CIDFontType0")));
    assert!(cid.get(b"CIDToGIDMap").is_none());
    assert_eq!(cid.get(b"DW"), Some(&Value::Integer(1000)));
    assert_eq!(
        cid.get(b"W"),
        Some(&Value::Array(vec![
            Value::Integer(1),
            Value::Array(vec![Value::Integer(600), Value::Integer(700)]),
        ]))
    );
    let info = cid.get(b"CIDSystemInfo").unwrap();
    assert_eq!(
        info.get(b"Registry").unwrap().as_bytes(),
        Some(b"Adobe".as_slice())
    );
    assert_eq!(
        info.get(b"Ordering").unwrap().as_bytes(),
        Some(b"Identity".as_slice())
    );
    assert_eq!(info.get(b"Supplement"), Some(&Value::Integer(0)));

    let descriptor = resolve(&reparsed, cid.get(b"FontDescriptor").unwrap());
    let font_name = descriptor.get(b"FontName").unwrap();
    assert!(matches!(font_name, Value::Name(name) if name.len() > 6 && name[6] == b'+'));
    assert!(descriptor.get(b"FontFile2").is_none());
    let font_file = resolve(&reparsed, descriptor.get(b"FontFile3").unwrap());
    assert_eq!(font_file.get(b"Subtype"), Some(&Value::name(b"OpenType")));
    let Value::Stream { bytes: subset, .. } = font_file else {
        panic!("FontFile3 is not a stream");
    };
    let subset = TrueTypeFont::parse(subset).unwrap();
    assert!(subset.is_cff());
    assert_eq!(subset.num_glyphs(), 3);
    assert_eq!(subset.glyph_id('A'), Some(1));
    assert_eq!(subset.glyph_id('B'), Some(2));
    assert_eq!(subset.advance_width(1), 600);

    let to_unicode = resolve(&reparsed, type0.get(b"ToUnicode").unwrap());
    let Value::Stream { bytes: cmap, .. } = to_unicode else {
        panic!("ToUnicode is not a stream");
    };
    let cmap = String::from_utf8_lossy(cmap);
    assert!(cmap.contains("<0001> <0041>"), "{cmap}");
    assert!(cmap.contains("<0002> <0042>"), "{cmap}");
    assert!(cmap.contains("begincmap") && cmap.contains("endcmap"));
}

#[test]
fn a_true_type_collection_selects_faces() {
    let face_zero = build_test_font_with([500, 600, 700], false);
    let face_one = build_test_font_with([510, 610, 710], false);
    let ttc = build_ttc(&[face_zero.clone(), face_one.clone()]);

    assert!(TrueTypeFont::parse(&ttc).is_err());
    let parsed_zero = TrueTypeFont::parse_face(&ttc, 0).unwrap();
    assert_eq!(parsed_zero.advance_width(1), 600);
    let parsed_one = TrueTypeFont::parse_face(&ttc, 1).unwrap();
    assert_eq!(parsed_one.advance_width(1), 610);
    assert!(TrueTypeFont::parse_face(&ttc, 2).is_err());

    let collection = TrueTypeFont::parse_collection(&ttc).unwrap();
    assert_eq!(collection.len(), 2);
    assert_eq!(collection[0].advance_width(1), 600);
    assert_eq!(collection[1].advance_width(2), 710);

    let subset_bytes = parsed_one.subset(&BTreeSet::from([1])).unwrap();
    let subset = TrueTypeFont::parse(&subset_bytes).unwrap();
    assert_eq!(subset.advance_width(1), 610);

    let plain = TrueTypeFont::parse_face(&face_one, 0).unwrap();
    assert_eq!(plain.advance_width(1), 610);
    assert!(TrueTypeFont::parse_face(&face_one, 1).is_err());
    assert_eq!(TrueTypeFont::parse_collection(&face_one).unwrap().len(), 1);
}

#[test]
fn an_embedded_collection_face_uses_the_selected_face() {
    let ttc = build_ttc(&[
        build_test_font_with([500, 600, 700], false),
        build_test_font_with([510, 610, 710], false),
    ]);
    let (document, embedded) = embedded_collection_document(&ttc, 1, "AB");
    assert_eq!(embedded.encoded, vec![0x00, 0x01, 0x00, 0x02]);
    assert_eq!(embedded.glyphs, vec![('A', 1), ('B', 2)]);

    let bytes = write(&document).unwrap();
    let reparsed = parse(&bytes).unwrap();
    let page = reparsed.page(0).unwrap();
    let resources = resolve(&reparsed, page.dict().get(b"Resources").unwrap());
    let fonts = resources.get(b"Font").unwrap();
    let type0 = resolve(&reparsed, fonts.get(b"F1").unwrap());
    let Value::Array(descendants) = type0.get(b"DescendantFonts").unwrap() else {
        panic!("DescendantFonts is not an array");
    };
    let cid = resolve(&reparsed, &descendants[0]);
    assert_eq!(cid.get(b"Subtype"), Some(&Value::name(b"CIDFontType2")));
    assert_eq!(
        cid.get(b"W"),
        Some(&Value::Array(vec![
            Value::Integer(1),
            Value::Array(vec![Value::Integer(610), Value::Integer(710)]),
        ]))
    );
}

#[test]
fn pdfjs_extracts_the_text_of_an_embedded_cff_font() {
    if std::env::var_os("PDFJS_MODULE").is_none() {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    }
    let (document, _) = embedded_document_for(&build_cff_test_font(), "AB");
    assert_eq!(pdfjs_text(&document, "font-cff"), "AB");
}

#[test]
fn pdfjs_extracts_the_text_of_a_collection_face() {
    if std::env::var_os("PDFJS_MODULE").is_none() {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    }
    let ttc = build_ttc(&[
        build_test_font_with([500, 600, 700], false),
        build_test_font_with([510, 610, 710], false),
    ]);
    let (document, _) = embedded_collection_document(&ttc, 1, "AB");
    assert_eq!(pdfjs_text(&document, "font-ttc"), "AB");
}

#[test]
fn the_embedded_cff_font_passes_verapdf_pdfa4() {
    if std::env::var_os("VERAPDF_HOME").is_none() {
        eprintln!("skipping: VERAPDF_HOME is not set");
        return;
    }
    let (document, _) = embedded_document_for(&build_cff_test_font(), "AB");
    assert!(verapdf_pdfa4(&document, "font-cff").is_some());
}
