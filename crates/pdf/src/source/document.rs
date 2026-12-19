//! File-level assembly: header, startxref, cross-reference section
//! (classic table s7.5.4 or cross-reference stream s7.5.8), the /Prev
//! chain, object streams (s7.5.7) and indirect objects. The Source slice
//! of `Pdfrb::Source`.

use std::collections::HashSet;

use crate::encryption::StandardSecurityHandler;
use crate::error::{Error, Result};
use crate::model::{Document, Linearization, Object, Value, XrefEntry, XrefEntryKind, XrefSection};
use crate::source::{Parser, Tokenizer};

/// The assembled result of walking one file's bytes.
pub struct Source;

impl Source {
    /// Read the file structure out of `bytes`, using the empty password
    /// for encrypted files.
    pub fn parse(bytes: &[u8]) -> Result<Document> {
        Self::parse_with_password(bytes, b"")
    }

    /// Read the file structure out of `bytes`, decrypting an encrypted
    /// document with `password` (s7.6.3).
    pub fn parse_with_password(bytes: &[u8], password: &[u8]) -> Result<Document> {
        let mut document = Document {
            version: header_version(bytes),
            linearization: detect_linearization(bytes),
            ..Document::default()
        };

        let startxref = find_startxref(bytes).ok_or(Error::MalformedPdf {
            position: bytes.len().saturating_sub(1),
            message: "missing startxref".into(),
            recovered: false,
        })?;
        let number_position = skip_whitespace(bytes, startxref + b"startxref".len());
        let xref_offset = parse_decimal_at(bytes, number_position).ok_or(Error::MalformedPdf {
            position: number_position,
            message: "startxref is not a number".into(),
            recovered: false,
        })?;

        // A cross-reference section is the classic `xref` table with its
        // trailer, or a cross-reference stream object (PDF 1.5+) whose
        // dictionary serves as the trailer. From here the two forms are
        // one walk.
        let (mut latest, first_trailer) =
            read_xref_section(bytes, xref_offset).ok_or(Error::MalformedPdf {
                position: xref_offset,
                message: format!("cannot locate xref at {xref_offset}"),
                recovered: false,
            })?;
        let mut trailer = first_trailer.unwrap_or(Value::Null);
        document.trailer = Some(trailer.clone());

        // Hybrid-reference files: the classic trailer names a
        // cross-reference stream (/XRefStm) whose entries fill gaps in
        // this section before /Prev is followed (s7.5.8.4).
        merge_hybrid_section(bytes, &trailer, &mut latest);

        // A /Prev chain that loops back to a section already read ends
        // the walk there, so a cycle cannot spin forever. Earlier
        // revisions fill gaps; the latest keeps precedence.
        let mut visited = HashSet::from([xref_offset]);
        while let Some(prev) = prev_offset(&trailer) {
            if !visited.insert(prev) {
                break;
            }
            let Some((mut earlier, earlier_trailer)) = read_xref_section(bytes, prev) else {
                break;
            };
            let earlier_trailer = earlier_trailer.unwrap_or(Value::Null);
            merge_hybrid_section(bytes, &earlier_trailer, &mut earlier);
            latest.merge_gaps(&earlier);
            trailer = earlier_trailer;
        }
        document.xref = Some(latest);

        read_objects(bytes, &mut document)?;
        decrypt_document(&mut document, password)?;
        expand_object_streams(&mut document)?;
        Ok(document)
    }

    /// Parse a file the strict reader rejects: rebuild the cross-reference
    /// section by scanning for `N G obj` headers and recover `/Root` (and
    /// `/Info`) from the bytes — pdfrb's `recover_malformed` mode.
    pub fn parse_recovering(bytes: &[u8]) -> Result<Document> {
        match Self::parse(bytes) {
            Ok(document) => Ok(document),
            Err(strict) => {
                let section = recover_xref(bytes);
                if section.entries.is_empty() {
                    return Err(strict);
                }
                let mut document = Document {
                    version: header_version(bytes),
                    linearization: detect_linearization(bytes),
                    xref: Some(section),
                    trailer: recover_trailer(bytes),
                    ..Document::default()
                };
                read_objects(bytes, &mut document)?;
                decrypt_document(&mut document, b"")?;
                expand_object_streams(&mut document)?;
                Ok(document)
            }
        }
    }

    /// Assemble file bytes back from a document: header, objects in
    /// number order, xref table, trailer, startxref. This is the writer
    /// slice in miniature — full incremental writing is a follow-up.
    pub fn to_bytes(document: &Document) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(version) = &document.version {
            out.extend_from_slice(format!("%PDF-{version}\n").as_bytes());
        }
        let mut offsets: Vec<(i64, usize)> = Vec::new();
        for oid in sorted_object_numbers(document) {
            if let Some(object) = document.objects.get(&oid) {
                offsets.push((oid, out.len()));
                out.extend(crate::serialize_indirect(object));
            }
        }
        let xref_position = out.len();
        out.extend_from_slice(b"xref\n");
        if !offsets.is_empty() {
            out.extend_from_slice(format!("0 {}\n", offsets.len()).as_bytes());
            out.extend_from_slice(b"0000000000 65535 f\n");
            for (oid, offset) in &offsets {
                let object = &document.objects[oid];
                out.extend_from_slice(format!("{offset:010} {:05} n\n", object.gen).as_bytes());
            }
        }
        out.extend_from_slice(b"trailer\n");
        let trailer = document.trailer.clone().unwrap_or_else(|| {
            Value::Dictionary(vec![(
                Value::name(b"Size"),
                Value::Integer(offsets.len() as i64),
            )])
        });
        out.extend(crate::serialize(&trailer).unwrap_or_default());
        out.extend_from_slice(b"\nstartxref\n");
        out.extend_from_slice(format!("{xref_position}\n%%EOF\n").as_bytes());
        out
    }
}

fn sorted_object_numbers(document: &Document) -> Vec<i64> {
    let mut numbers: Vec<i64> = document.objects.keys().copied().collect();
    numbers.sort_unstable();
    numbers
}

/// The `%PDF-m.n` header, allowing up to a kilobyte of leading garbage
/// per Acrobat tolerance, mirroring `Pdfrb::Source::HeaderReader`.
fn header_version(bytes: &[u8]) -> Option<String> {
    let window = &bytes[..bytes.len().min(1024)];
    let position = find_subslice(window, b"%PDF-")?;
    let text = &window[position + 5..];
    let end = text
        .iter()
        .position(|b| !b.is_ascii_digit() && *b != b'.')
        .unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&text[..end]).into_owned())
}

/// The `startxref` offset near EOF — the LAST keyword in the file is
/// authoritative (s7.5.5), mirroring `Pdfrb::Source::TrailerReader` and
/// its 1024-byte scan window.
fn find_startxref(bytes: &[u8]) -> Option<usize> {
    let start = bytes.len().saturating_sub(1024);
    find_last_subslice(&bytes[start..], b"startxref").map(|relative| start + relative)
}

/// Search for the `xref` keyword near `offset`, mirroring pdfrb's
/// `find_xref_keyword`: the exact offset first, then a backwards search
/// for a newline-anchored `xref` (so the `xref` inside `startxref`
/// never matches), within two kilobytes.
fn find_xref_keyword(bytes: &[u8], offset: usize) -> Option<usize> {
    if let Some(first) = LineReader::new(bytes, offset).next() {
        if first.trim_ascii() == b"xref" {
            return Some(offset);
        }
    }
    // An offset past the end of the file leaves an empty window.
    let end = offset.saturating_add(10).min(bytes.len());
    let search_start = offset.saturating_sub(2048).min(end);
    let chunk = &bytes[search_start..end];
    if let Some(pos) = find_last_subslice(chunk, b"\nxref\n") {
        return Some(search_start + pos + 1);
    }
    if let Some(pos) = find_last_subslice(chunk, b"xref\n") {
        if pos > 4 && &chunk[pos - 4..pos] == b"start" {
            return find_last_subslice(&chunk[..pos], b"xref\n")
                .map(|earlier| search_start + earlier);
        }
        return Some(search_start + pos);
    }
    None
}

/// The `/Prev` offset in a trailer dictionary, when it is a direct
/// non-negative integer.
fn prev_offset(trailer: &Value) -> Option<usize> {
    match trailer.get(b"Prev")? {
        Value::Integer(offset) if *offset >= 0 => Some(*offset as usize),
        _ => None,
    }
}

fn parse_decimal_at(bytes: &[u8], offset: usize) -> Option<usize> {
    let text = &bytes[offset..];
    let end = text
        .iter()
        .position(|b| b.is_ascii_whitespace())
        .unwrap_or(text.len());
    std::str::from_utf8(&text[..end]).ok()?.parse().ok()
}

fn skip_whitespace(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes.get(cursor).is_some_and(|b| b.is_ascii_whitespace()) {
        cursor += 1;
    }
    cursor
}

/// Read a classic cross-reference section (s7.5.4), a port of
/// `Pdfrb::Source::XrefTableReader`:
///
/// ```text
/// xref
/// <start_oid> <count>
/// <10-digit offset> <5-digit gen> <n|f>
/// ...
/// trailer
/// << dict >>
/// ```
///
/// Lines outside the three shapes end the table, tolerantly. Returns the
/// section and the trailer dictionary that followed it (when parsed).
fn read_xref_table(bytes: &[u8], offset: usize) -> Option<(XrefSection, Option<Value>)> {
    let mut lines = LineReader::new(bytes, offset);
    let first = lines.next()?;
    if first.trim_ascii() != b"xref" {
        return None;
    }

    let mut section = XrefSection::default();
    let mut next_oid = 0i64;
    while let Some(line) = lines.next() {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        if line == b"trailer" {
            // The trailer dictionary follows on the next tokens.
            let mut parser = Parser::new(Tokenizer::at(bytes, lines.position()));
            let trailer = match parser.parse_value() {
                Ok(Some(value @ Value::Dictionary(_))) => Some(value),
                _ => None,
            };
            return Some((section, trailer));
        }
        if let Some((start_oid, count)) = parse_subheader(line) {
            next_oid = start_oid;
            for index in 0..count {
                match lines.next() {
                    Some(row) => {
                        // A row whose number would pass i64::MAX names no
                        // object: it is read and dropped.
                        if let Some(oid) = next_oid.checked_add(index) {
                            add_entry(&mut section, oid, row.trim_ascii());
                        }
                    }
                    None => break,
                }
            }
        } else if let Some((offset, gen, in_use)) = parse_entry(line) {
            let _ = (offset, gen, in_use);
            add_entry(&mut section, next_oid, line);
            next_oid = next_oid.saturating_add(1);
        } else {
            break;
        }
    }
    Some((section, None))
}

/// Read the cross-reference section named by an offset: the classic xref
/// table when the keyword is there (with pdfrb's tolerance for drifting
/// startxref values), otherwise a cross-reference stream object (s7.5.8).
fn read_xref_section(bytes: &[u8], offset: usize) -> Option<(XrefSection, Option<Value>)> {
    if let Some((section, trailer)) = read_xref_table(bytes, offset) {
        return Some((section, trailer));
    }
    if let Some((section, trailer)) = read_xref_stream(bytes, offset) {
        return Some((section, Some(trailer)));
    }
    // A classic `xref` keyword can drift from the startxref value
    // (19-byte entries, generator bugs); search backwards for it the way
    // pdfrb does.
    let cursor = find_xref_keyword(bytes, offset)?;
    if cursor == offset {
        return None;
    }
    read_xref_table(bytes, cursor)
}

/// Read a cross-reference stream (s7.5.8): an indirect stream object
/// whose dictionary has `/Type /XRef`. The decoded stream data holds the
/// entries; the dictionary serves as the trailer.
fn read_xref_stream(bytes: &[u8], offset: usize) -> Option<(XrefSection, Value)> {
    let mut parser = Parser::new(Tokenizer::at(bytes, offset));
    let (_, _, value) = parser.parse_indirect_object().ok()??;
    let Value::Stream {
        dict,
        bytes: payload,
    } = value
    else {
        return None;
    };
    let is_xref = matches!(
        dict.iter()
            .find(|(key, _)| matches!(key, Value::Name(name) if name == b"Type")),
        Some((_, Value::Name(name))) if name == b"XRef"
    );
    if !is_xref {
        return None;
    }
    let decoded = crate::filters::decode_stream(&dict, &payload).ok()?;
    let section = parse_xref_stream_entries(&dict, &decoded)?;
    Some((section, Value::Dictionary(dict)))
}

fn dict_integer(dict: &[(Value, Value)], key: &[u8]) -> Option<i64> {
    dict.iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == key))
        .and_then(|(_, value)| match value {
            Value::Integer(number) => Some(*number),
            _ => None,
        })
}

/// Read one big-endian field of `width` bytes at `*position`. A zero
/// width means the field is absent and the caller applies the default.
fn read_field(bytes: &[u8], position: &mut usize, width: usize) -> Option<i64> {
    if width == 0 {
        return None;
    }
    let mut value: i64 = 0;
    for index in 0..width {
        let byte = bytes.get(*position + index).copied().unwrap_or(0);
        value = value.wrapping_shl(8) | i64::from(byte);
    }
    *position += width;
    Some(value)
}

/// Read the cross-reference stream's entries (s7.5.8, table 18): three
/// fields per entry sized by `/W`, the type field first.
fn parse_xref_stream_entries(dict: &[(Value, Value)], data: &[u8]) -> Option<XrefSection> {
    let widths = match dict
        .iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == b"W"))
        .map(|(_, value)| value)
    {
        Some(Value::Array(items)) if items.len() == 3 => {
            let mut widths = [0usize; 3];
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::Integer(width) if *width >= 0 && *width <= 8 => {
                        widths[index] = *width as usize;
                    }
                    _ => return None,
                }
            }
            widths
        }
        _ => return None,
    };
    if widths.iter().sum::<usize>() == 0 {
        return None;
    }

    let size = dict_integer(dict, b"Size")?;
    let index: Vec<i64> = match dict
        .iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == b"Index"))
    {
        Some((_, Value::Array(items))) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::Integer(value) => values.push(*value),
                    _ => return None,
                }
            }
            values
        }
        _ => vec![0, size],
    };

    let mut section = XrefSection::default();
    let mut position = 0usize;
    for pair in index.chunks(2) {
        if pair.len() < 2 {
            break;
        }
        let start_oid = pair[0];
        let count = pair[1];
        if count < 0 {
            continue;
        }
        for offset_in_section in 0..count {
            if position >= data.len() {
                return Some(section);
            }
            let entry_type = read_field(data, &mut position, widths[0]).unwrap_or(1);
            let field2 = read_field(data, &mut position, widths[1]).unwrap_or(0);
            let field3 = read_field(data, &mut position, widths[2]).unwrap_or(0);
            let Some(oid) = start_oid.checked_add(offset_in_section) else {
                continue;
            };
            match entry_type {
                0 => section.add_free(oid, field3, field2),
                1 => section.add_in_use(oid, field3, field2 as usize),
                2 => section.add_compressed(oid, field2, field3),
                // Unknown entry types name the null object (s7.5.8).
                _ => {}
            }
        }
    }
    Some(section)
}

/// A hybrid-reference file's classic trailer carries `/XRefStm`, the
/// offset of a cross-reference stream whose entries fill gaps in this
/// section (s7.5.8.4): the table wins, the stream fills in what the
/// table leaves out.
fn merge_hybrid_section(bytes: &[u8], trailer: &Value, section: &mut XrefSection) {
    let Some(offset) = trailer.get(b"XRefStm").and_then(integer_offset) else {
        return;
    };
    if let Some((stream_section, _)) = read_xref_section(bytes, offset) {
        section.merge_gaps(&stream_section);
    }
}

fn integer_offset(value: &Value) -> Option<usize> {
    match value {
        Value::Integer(offset) if *offset >= 0 => usize::try_from(*offset).ok(),
        _ => None,
    }
}

fn add_entry(section: &mut XrefSection, oid: i64, row: &[u8]) {
    if let Some((offset, gen, in_use)) = parse_entry(row) {
        section.add(oid, gen, offset, in_use);
    }
}

/// `<start_oid> <count>`
fn parse_subheader(line: &[u8]) -> Option<(i64, i64)> {
    let text = std::str::from_utf8(line).ok()?;
    let (first, second) = text.split_once(' ')?;
    if !is_decimal(first) || !is_decimal(second) {
        return None;
    }
    Some((first.parse().ok()?, second.parse().ok()?))
}

/// `<10-digit offset> <5-digit gen> <n|f>`
fn parse_entry(line: &[u8]) -> Option<(usize, i64, bool)> {
    let text = std::str::from_utf8(line).ok()?;
    let (offset, rest) = text.split_once(' ')?;
    let (gen, flag) = rest.split_once(' ')?;
    if !is_decimal(offset) || !is_decimal(gen) {
        return None;
    }
    match flag {
        "n" => Some((offset.parse().ok()?, gen.parse().ok()?, true)),
        "f" => Some((offset.parse().ok()?, gen.parse().ok()?, false)),
        _ => None,
    }
}

fn is_decimal(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn read_objects(bytes: &[u8], document: &mut Document) -> Result<()> {
    let mut position = 0usize;
    while position < bytes.len() {
        let Some(relative) = find_object_header(&bytes[position..]) else {
            break;
        };
        let start = position + relative;
        let mut parser = Parser::new(Tokenizer::at(bytes, start));
        match parser.parse_indirect_object() {
            Ok(Some((oid, gen, value))) => {
                document.insert(Object::indirect(value, oid, gen));
                position = parser.tokenizer_position().min(bytes.len());
            }
            Ok(None) => break,
            Err(_) => {
                // Skip past this header and keep walking: full recovery
                // is the Source::recovery slice, but the object walk must
                // not wedge on one malformed object.
                position = start + 3;
            }
        }
    }
    Ok(())
}

/// Decrypt the object graph when the trailer carries `/Encrypt` (s7.6.3):
/// verify the password and decrypt every string and stream payload except
/// the encryption dictionary, cross-reference streams and (when
/// `/EncryptMetadata` is false) the XMP metadata stream.
fn decrypt_document(document: &mut Document, password: &[u8]) -> Result<()> {
    let Some(trailer) = document.trailer.clone() else {
        return Ok(());
    };
    let Some(encrypt_value) = trailer.get(b"Encrypt").cloned() else {
        return Ok(());
    };
    let (encrypt_dict, encrypt_oid) = match &encrypt_value {
        Value::Reference { oid, .. } => {
            let Some(object) = document.object(*oid, 0) else {
                return Err(Error::Encryption {
                    message: format!("the /Encrypt object {oid} is missing"),
                });
            };
            (object.value.clone(), Some(*oid))
        }
        other => (other.clone(), None),
    };
    let handler = StandardSecurityHandler::new(&encrypt_dict, &trailer, password)?;
    for (oid, object) in document.objects.iter_mut() {
        if Some(*oid) == encrypt_oid {
            continue;
        }
        decrypt_value(&mut object.value, &handler, *oid, object.gen)?;
    }
    Ok(())
}

fn decrypt_value(
    value: &mut Value,
    handler: &StandardSecurityHandler,
    oid: i64,
    gen: i64,
) -> Result<()> {
    match value {
        Value::LiteralString(bytes) | Value::HexString(bytes) => {
            *bytes = handler.decrypt_string(bytes, oid, gen)?;
        }
        Value::Array(items) => {
            for item in items {
                decrypt_value(item, handler, oid, gen)?;
            }
        }
        Value::Dictionary(entries) => {
            for (_, item) in entries {
                decrypt_value(item, handler, oid, gen)?;
            }
        }
        Value::Stream { dict, bytes } => {
            if is_type(dict, b"XRef") {
                return Ok(());
            }
            for (_, item) in dict.iter_mut() {
                decrypt_value(item, handler, oid, gen)?;
            }
            if is_type(dict, b"Metadata") && !handler.encrypts_metadata() {
                return Ok(());
            }
            *bytes = handler.decrypt_stream(bytes, oid, gen)?;
        }
        _ => {}
    }
    Ok(())
}

fn is_type(dict: &[(Value, Value)], name: &[u8]) -> bool {
    dict.iter().any(|(key, value)| {
        matches!(key, Value::Name(key) if key == b"Type")
            && matches!(value, Value::Name(value) if value == name)
    })
}

/// Expand object streams (s7.5.7): for every compressed cross-reference
/// entry, decode its `/Type /ObjStm` stream and pull the value at the
/// entry's index into the object table.
fn expand_object_streams(document: &mut Document) -> Result<()> {
    let Some(xref) = document.xref.clone() else {
        return Ok(());
    };
    let mut groups: std::collections::BTreeMap<i64, Vec<(i64, i64)>> =
        std::collections::BTreeMap::new();
    for entry in &xref.entries {
        if let XrefEntryKind::Compressed { objstm_oid, index } = entry.kind {
            groups
                .entry(objstm_oid)
                .or_default()
                .push((index, entry.oid));
        }
    }
    for (objstm_oid, members) in groups {
        let Some(object) = document.objects.get(&objstm_oid) else {
            continue;
        };
        let Value::Stream { dict, bytes } = &object.value else {
            continue;
        };
        let (dict, payload) = (dict.clone(), bytes.clone());
        let Ok(decoded) = crate::filters::decode_stream(&dict, &payload) else {
            continue;
        };
        let Some(values) = parse_object_stream(&dict, &decoded) else {
            continue;
        };
        for (index, oid) in members {
            if let Some(value) = values.get(index as usize) {
                document.insert(Object::indirect(value.clone(), oid, 0));
            }
        }
    }
    Ok(())
}

/// Parse an object stream (s7.5.7): `/N` pairs of `objnum offset` in
/// the first `/First` bytes, then the objects themselves.
fn parse_object_stream(dict: &[(Value, Value)], decoded: &[u8]) -> Option<Vec<Value>> {
    let count = usize::try_from(dict_integer(dict, b"N")?).ok()?;
    let first = usize::try_from(dict_integer(dict, b"First").unwrap_or(0)).ok()?;
    let header = decoded.get(..first.min(decoded.len()))?;
    let mut numbers = Vec::new();
    for token in header.split(|byte| byte.is_ascii_whitespace()) {
        if token.is_empty() {
            continue;
        }
        numbers.push(std::str::from_utf8(token).ok()?.parse::<i64>().ok()?);
    }
    if numbers.len() != count * 2 {
        return None;
    }
    let mut values = Vec::with_capacity(count);
    for index in 0..count {
        let offset = usize::try_from(numbers[index * 2 + 1]).ok()?;
        let start = first.checked_add(offset)?;
        let mut parser = Parser::new(Tokenizer::at(decoded, start.min(decoded.len())));
        let value = parser.parse_value().ok()??;
        values.push(value);
    }
    Some(values)
}

/// The linearization dictionary (s7.6.2 / Annex F) is the first indirect
/// object after the header; a `/Linearized` key marks the file linearized.
fn detect_linearization(bytes: &[u8]) -> Option<Linearization> {
    let header = find_subslice(bytes, b"%PDF-")?;
    let start = header + 5;
    let offset = find_object_header(&bytes[start..])? + start;
    let mut parser = Parser::new(Tokenizer::at(bytes, offset));
    let (_, _, value) = parser.parse_indirect_object().ok()??;
    let Value::Dictionary(dict) = value else {
        return None;
    };
    let version = match dict
        .iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == b"Linearized"))
        .map(|(_, value)| value)
    {
        Some(Value::Integer(value)) => value.to_string(),
        Some(Value::Real(value)) => value.to_string(),
        Some(Value::Name(value)) => String::from_utf8_lossy(value).into_owned(),
        _ => return None,
    };
    let hint = match dict
        .iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == b"H"))
        .map(|(_, value)| value)
    {
        Some(Value::Array(items)) if items.len() >= 2 => match (&items[0], &items[1]) {
            (Value::Integer(offset), Value::Integer(length)) => Some((*offset, *length)),
            _ => None,
        },
        _ => None,
    };
    Some(Linearization {
        version,
        file_length: dict_integer(&dict, b"L"),
        first_page_offset: dict_integer(&dict, b"O"),
        first_page_end: dict_integer(&dict, b"E"),
        page_count: dict_integer(&dict, b"N"),
        hint_stream_offset: dict_integer(&dict, b"T"),
        primary_hint: hint,
    })
}

/// Rebuild a cross-reference section by scanning the file for every
/// `N G obj` header (pdfrb's `Recovery.rebuild_xref`). A later header for
/// the same object number replaces an earlier one.
fn recover_xref(bytes: &[u8]) -> XrefSection {
    let mut section = XrefSection::default();
    for (oid, gen, offset) in scan_object_headers(bytes) {
        match section.entries.iter_mut().find(|entry| entry.oid == oid) {
            Some(existing) => {
                *existing = XrefEntry {
                    oid,
                    gen,
                    kind: XrefEntryKind::InUse { offset },
                };
            }
            None => section.add_in_use(oid, gen, offset),
        }
    }
    section
}

/// Every `<oid> <gen> obj` header in the file, in byte order.
fn scan_object_headers(bytes: &[u8]) -> Vec<(i64, i64, usize)> {
    let mut headers = Vec::new();
    let mut search_from = 0usize;
    while let Some(relative) = find_subslice(&bytes[search_from..], b"obj") {
        let at = search_from + relative;
        if let Some(header) = parse_object_header_at(bytes, at) {
            headers.push(header);
        }
        search_from = at + 3;
    }
    headers
}

/// Parse the `<oid> <gen> ` digits before an `obj` keyword at `obj_at`,
/// requiring a word boundary after it.
fn parse_object_header_at(bytes: &[u8], obj_at: usize) -> Option<(i64, i64, usize)> {
    if bytes
        .get(obj_at + 3)
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    let mut cursor = obj_at;
    if cursor == 0 || !bytes[cursor - 1].is_ascii_whitespace() {
        return None;
    }
    while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() {
        cursor -= 1;
    }
    let gen_end = cursor;
    while cursor > 0 && bytes[cursor - 1].is_ascii_digit() {
        cursor -= 1;
    }
    if cursor == gen_end {
        return None;
    }
    let gen: i64 = std::str::from_utf8(&bytes[cursor..gen_end])
        .ok()?
        .parse()
        .ok()?;
    if cursor == 0 || !bytes[cursor - 1].is_ascii_whitespace() {
        return None;
    }
    while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() {
        cursor -= 1;
    }
    let oid_end = cursor;
    while cursor > 0 && bytes[cursor - 1].is_ascii_digit() {
        cursor -= 1;
    }
    if cursor == oid_end {
        return None;
    }
    let oid: i64 = std::str::from_utf8(&bytes[cursor..oid_end])
        .ok()?
        .parse()
        .ok()?;
    Some((oid, gen, cursor))
}

/// Recover the trailer's `/Root` (and `/Info`) from a byte scan when the
/// trailer dictionary itself is unreadable (pdfrb's
/// `Recovery.recover_trailer_references`).
fn recover_trailer(bytes: &[u8]) -> Option<Value> {
    let root = find_reference_after(bytes, b"/Root")?;
    let mut entries = vec![(
        Value::name(b"Root"),
        Value::Reference {
            oid: root.0,
            gen: root.1,
        },
    )];
    if let Some(info) = find_reference_after(bytes, b"/Info") {
        entries.push((
            Value::name(b"Info"),
            Value::Reference {
                oid: info.0,
                gen: info.1,
            },
        ));
    }
    Some(Value::Dictionary(entries))
}

/// The first `N G R` reference following the name `key`.
fn find_reference_after(bytes: &[u8], key: &[u8]) -> Option<(i64, i64)> {
    let mut from = 0usize;
    while let Some(relative) = find_subslice(&bytes[from..], key) {
        let at = from + relative + key.len();
        if bytes.get(at).is_some_and(|byte| byte.is_ascii_whitespace()) {
            let mut parser = Parser::new(Tokenizer::at(bytes, at));
            if let Ok(Some(Value::Reference { oid, gen })) = parser.parse_value() {
                return Some((oid, gen));
            }
        }
        from = at;
    }
    None
}

/// Find `<digits> <digits> obj` and return the offset of the first digit.
fn find_object_header(bytes: &[u8]) -> Option<usize> {
    let needle = b"obj";
    let mut search = 0usize;
    while let Some(relative) = find_subslice(&bytes[search..], needle) {
        let at = search + relative;
        let mut cursor = at;
        while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() && bytes[cursor - 1] != b'\n' {
            cursor -= 1;
        }
        let gen_end = cursor;
        let gen_start = digits_end(bytes, gen_end);
        if gen_start == gen_end {
            search = at + 3;
            continue;
        }
        let mut between = gen_start;
        while between > 0 && bytes[between - 1].is_ascii_whitespace() && bytes[between - 1] != b'\n'
        {
            between -= 1;
        }
        let oid_end = between;
        let oid_start = digits_end(bytes, oid_end);
        if oid_start == oid_end {
            search = at + 3;
            continue;
        }
        return Some(oid_start);
    }
    None
}

/// Walk back over ASCII digits ending at `end`, returning the first
/// digit's offset.
fn digits_end(bytes: &[u8], end: usize) -> usize {
    let mut cursor = end;
    while cursor > 0 && bytes[cursor - 1].is_ascii_digit() {
        cursor -= 1;
    }
    cursor
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn find_last_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// Line iteration from an offset, tracking where reading stopped.
struct LineReader<'a> {
    bytes: &'a [u8],
    cursor: usize,
}

impl<'a> LineReader<'a> {
    fn new(bytes: &'a [u8], offset: usize) -> Self {
        Self {
            bytes,
            cursor: offset,
        }
    }

    fn position(&self) -> usize {
        self.cursor
    }
}

impl<'a> Iterator for LineReader<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        if self.cursor >= self.bytes.len() {
            return None;
        }
        let start = self.cursor;
        let end = self.bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|relative| start + relative)
            .unwrap_or(self.bytes.len());
        self.cursor = (end + 1).min(self.bytes.len());
        let mut line = &self.bytes[start..end];
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_pdf() -> Vec<u8> {
        let head = b"%PDF-1.7\n";
        let object1 = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
        let object2 = b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n";
        let object3 = b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n";
        let offset1 = head.len();
        let offset2 = offset1 + object1.len();
        let offset3 = offset2 + object2.len();
        let xref_position = offset3 + object3.len();
        format!(
            "{}{}{}{}xref\n0 4\n0000000000 65535 f\n{:010} 00000 n\n{:010} 00000 n\n{:010} 00000 n\ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            String::from_utf8_lossy(head),
            String::from_utf8_lossy(object1),
            String::from_utf8_lossy(object2),
            String::from_utf8_lossy(object3),
            offset1,
            offset2,
            offset3,
            xref_position,
        )
        .into_bytes()
    }

    #[test]
    fn the_minimal_file_parses_into_a_document() {
        let bytes = minimal_pdf();
        let document = Source::parse(&bytes).unwrap();
        assert_eq!(document.version.as_deref(), Some("1.7"));
        assert_eq!(document.objects.len(), 3);
        let catalog = document.object(1, 0).unwrap();
        assert_eq!(catalog.value.get(b"Type"), Some(&Value::name(b"Catalog")));
        let trailer = document.trailer.as_ref().unwrap();
        assert_eq!(trailer.get(b"Size"), Some(&Value::Integer(4)));
        assert_eq!(document.xref.as_ref().unwrap().entries.len(), 4);
    }

    #[test]
    fn streams_keep_their_payload() {
        let head = b"%PDF-2.0\n";
        let body = b"1 0 obj\n<< /Length 5 >>\nstream\nhello\nendstream\nendobj\n";
        let xref_position = head.len() + body.len();
        let bytes = format!(
            "{}{}xref\n0 2\n0000000000 65535 f\n{:010} 00000 n\ntrailer\n<< /Size 2 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            String::from_utf8_lossy(head),
            String::from_utf8_lossy(body),
            head.len(),
            xref_position,
        );
        let document = Source::parse(bytes.as_bytes()).unwrap();
        let object = document.object(1, 0).unwrap();
        match &object.value {
            Value::Stream { bytes: payload, .. } => assert_eq!(payload, b"hello"),
            other => panic!("expected stream, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_startxref_is_a_typed_error() {
        let bytes = b"%PDF-1.4\n1 0 obj\n<< >>\nendobj\n";
        assert!(matches!(
            Source::parse(bytes),
            Err(Error::MalformedPdf { message, .. }) if message == "missing startxref"
        ));
    }

    #[test]
    fn leading_garbage_before_the_header_is_tolerated() {
        // The garbage shifts every offset, so the fixture's xref must be
        // assembled after it: pdfrb's tolerance covers the version scan
        // and backwards xref drift, not offsets that lie forward.
        let leading = b"% leading junk\nbinary \xff\xfe junk\n";
        let head = b"%PDF-1.7\n";
        let object1 = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
        let xref_position = leading.len() + head.len() + object1.len();
        let bytes = format!(
            "{}{}{}xref\n0 2\n0000000000 65535 f\n{:010} 00000 n\ntrailer\n<< /Size 2 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            String::from_utf8_lossy(leading),
            String::from_utf8_lossy(head),
            String::from_utf8_lossy(object1),
            leading.len() + head.len(),
            xref_position,
        );
        let document = Source::parse(bytes.as_bytes()).unwrap();
        assert_eq!(document.version.as_deref(), Some("1.7"));
        assert_eq!(document.objects.len(), 1);
    }

    #[test]
    fn a_drifted_startxref_is_recovered_by_the_backwards_search() {
        // Mirrors the real-world Annex H drift: the startxref value points
        // into the entry rows; the newline-anchored backwards search finds
        // the true keyword. (A forward drift past the search window is a
        // typed error, as in pdfrb.)
        let bytes = minimal_pdf();
        let xref_at = bytes
            .windows(5)
            .position(|window| window == b"xref\n")
            .unwrap();
        let claimed = xref_at + 40;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let shifted = text.replacen(
            &format!("startxref\n{xref_at}"),
            &format!("startxref\n{claimed}"),
            1,
        );
        let document = Source::parse(shifted.as_bytes()).unwrap();
        assert_eq!(document.objects.len(), 3);
        assert_eq!(document.xref.unwrap().entries.len(), 4);
    }

    #[test]
    fn documents_assemble_back_to_parsable_files() {
        let bytes = minimal_pdf();
        let document = Source::parse(&bytes).unwrap();
        let rebuilt = Source::to_bytes(&document);
        let reparsed = Source::parse(&rebuilt).unwrap();
        assert_eq!(reparsed.objects.len(), 3);
        assert_eq!(
            reparsed.object(1, 0).unwrap().value,
            document.object(1, 0).unwrap().value
        );
    }

    /// A `/W [1 2 1]` cross-reference stream entry: type, 16-bit field 2,
    /// 8-bit field 3.
    fn entry_bytes(entry_type: u8, field2: i64, field3: i64) -> [u8; 4] {
        [entry_type, (field2 >> 8) as u8, field2 as u8, field3 as u8]
    }

    /// Three page-tree objects and a cross-reference stream (object 4) —
    /// no classic xref table anywhere.
    fn xref_stream_pdf() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"%PDF-1.7\n");
        let mut offsets = [0usize; 5];
        offsets[1] = bytes.len();
        bytes.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets[2] = bytes.len();
        bytes.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        offsets[3] = bytes.len();
        bytes.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
        );
        offsets[4] = bytes.len();
        let mut entries = Vec::new();
        entries.extend_from_slice(&entry_bytes(0, 0, 0));
        for offset in &offsets[1..=4] {
            entries.extend_from_slice(&entry_bytes(1, *offset as i64, 0));
        }
        bytes.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XRef /Size 5 /W [1 2 1] /Root 1 0 R /Length {} >>\nstream\n",
                entries.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&entries);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        bytes.extend_from_slice(format!("startxref\n{}\n%%EOF\n", offsets[4]).as_bytes());
        bytes
    }

    #[test]
    fn an_xref_stream_file_parses_and_pages_resolve() {
        let bytes = xref_stream_pdf();
        let document = Source::parse(&bytes).unwrap();
        let xref = document.xref.as_ref().unwrap();
        assert_eq!(xref.entries.len(), 5);
        assert!(matches!(
            xref.entry(0).unwrap().kind,
            XrefEntryKind::Free { .. }
        ));
        assert!(matches!(
            xref.entry(1).unwrap().kind,
            XrefEntryKind::InUse { .. }
        ));
        assert_eq!(document.pages().len(), 1);
        assert_eq!(
            document.trailer.as_ref().unwrap().get(b"Root"),
            Some(&Value::Reference { oid: 1, gen: 0 })
        );
    }

    #[test]
    fn compressed_objects_come_out_of_their_object_stream() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"%PDF-1.7\n");
        let mut offsets = [0usize; 8];
        offsets[1] = bytes.len();
        bytes.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets[2] = bytes.len();
        bytes.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        offsets[3] = bytes.len();
        bytes.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
        );

        // Object stream 4 holds object 5 (a dict) and object 6 (42).
        let body = b"<< /Type /Font >> 42";
        let header = b"5 0 6 18 ";
        let mut payload = Vec::new();
        payload.extend_from_slice(header);
        payload.extend_from_slice(body);
        offsets[4] = bytes.len();
        bytes.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /ObjStm /N 2 /First {} /Length {} >>\nstream\n",
                header.len(),
                payload.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&payload);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");

        offsets[7] = bytes.len();
        let mut entries = Vec::new();
        entries.extend_from_slice(&entry_bytes(0, 0, 0));
        for offset in &offsets[1..=4] {
            entries.extend_from_slice(&entry_bytes(1, *offset as i64, 0));
        }
        entries.extend_from_slice(&entry_bytes(2, 4, 0));
        entries.extend_from_slice(&entry_bytes(2, 4, 1));
        entries.extend_from_slice(&entry_bytes(1, offsets[7] as i64, 0));
        bytes.extend_from_slice(
            format!(
                "7 0 obj\n<< /Type /XRef /Size 8 /W [1 2 1] /Root 1 0 R /Length {} >>\nstream\n",
                entries.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&entries);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        bytes.extend_from_slice(format!("startxref\n{}\n%%EOF\n", offsets[7]).as_bytes());

        let document = Source::parse(&bytes).unwrap();
        assert_eq!(document.pages().len(), 1);
        let xref = document.xref.as_ref().unwrap();
        assert!(matches!(
            xref.entry(5).unwrap().kind,
            XrefEntryKind::Compressed {
                objstm_oid: 4,
                index: 0
            }
        ));
        assert!(matches!(
            xref.entry(6).unwrap().kind,
            XrefEntryKind::Compressed {
                objstm_oid: 4,
                index: 1
            }
        ));
        assert_eq!(
            document.object(5, 0).unwrap().value,
            Value::Dictionary(vec![(
                Value::Name(b"Type".to_vec()),
                Value::Name(b"Font".to_vec())
            )])
        );
        assert_eq!(document.object(6, 0).unwrap().value, Value::Integer(42));
    }

    #[test]
    fn a_hybrid_trailer_fills_gaps_from_its_xref_stream() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"%PDF-1.7\n");
        let mut offsets = [0usize; 7];
        offsets[1] = bytes.len();
        bytes.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets[2] = bytes.len();
        bytes.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        offsets[3] = bytes.len();
        bytes.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
        );

        // Object stream 4 holds object 5.
        let body = b"<< /Type /Font >>";
        let header = b"5 0 ";
        offsets[4] = bytes.len();
        bytes.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /ObjStm /N 1 /First {} /Length {} >>\nstream\n",
                header.len(),
                header.len() + body.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(header);
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");

        // The /XRefStm stream (object 6) names object 5 as compressed.
        offsets[6] = bytes.len();
        let entries = [entry_bytes(2, 4, 0), entry_bytes(1, offsets[6] as i64, 0)].concat();
        bytes.extend_from_slice(
            format!(
                "6 0 obj\n<< /Type /XRef /Size 7 /W [1 2 1] /Root 1 0 R /Index [5 2] /Length {} >>\nstream\n",
                entries.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&entries);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");

        // Classic table for 0–4, with /XRefStm in the trailer.
        let xref_position = bytes.len();
        bytes.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for offset in &offsets[1..=4] {
            bytes.extend_from_slice(format!("{:010} 00000 n \n", offset).as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size 7 /Root 1 0 R /XRefStm {} >>\nstartxref\n{}\n%%EOF\n",
                offsets[6], xref_position
            )
            .as_bytes(),
        );

        let document = Source::parse(&bytes).unwrap();
        let xref = document.xref.as_ref().unwrap();
        assert_eq!(xref.entries.len(), 7);
        assert!(matches!(
            xref.entry(5).unwrap().kind,
            XrefEntryKind::Compressed {
                objstm_oid: 4,
                index: 0
            }
        ));
        assert_eq!(
            document.object(5, 0).unwrap().value,
            Value::Dictionary(vec![(
                Value::Name(b"Type".to_vec()),
                Value::Name(b"Font".to_vec())
            )])
        );
    }

    #[test]
    fn an_xref_stream_prev_chain_merges_earlier_classic_entries() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"%PDF-1.7\n");
        let mut offsets = [0usize; 6];
        offsets[1] = bytes.len();
        bytes.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets[2] = bytes.len();
        bytes.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        offsets[3] = bytes.len();
        bytes.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
        );
        offsets[5] = bytes.len();
        bytes.extend_from_slice(b"5 0 obj\n<< /Extra 1 >>\nendobj\n");

        // An earlier revision's classic table names object 5 only.
        let old_xref = bytes.len();
        bytes.extend_from_slice(
            format!(
                "xref\n5 1\n{:010} 00000 n \ntrailer\n<< /Size 6 /Root 1 0 R >>\n",
                offsets[5]
            )
            .as_bytes(),
        );

        // The latest section is an xref stream for 0–4, with /Prev.
        offsets[4] = bytes.len();
        let mut entries = Vec::new();
        entries.extend_from_slice(&entry_bytes(0, 0, 0));
        for offset in &offsets[1..=4] {
            entries.extend_from_slice(&entry_bytes(1, *offset as i64, 0));
        }
        bytes.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XRef /Size 6 /W [1 2 1] /Root 1 0 R /Prev {} /Length {} >>\nstream\n",
                old_xref,
                entries.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&entries);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        bytes.extend_from_slice(format!("startxref\n{}\n%%EOF\n", offsets[4]).as_bytes());

        let document = Source::parse(&bytes).unwrap();
        let xref = document.xref.as_ref().unwrap();
        assert_eq!(xref.entries.len(), 6);
        assert!(xref.entry(5).is_some());
        assert_eq!(
            document.object(5, 0).unwrap().value,
            Value::Dictionary(vec![(Value::Name(b"Extra".to_vec()), Value::Integer(1))])
        );
    }

    fn linearized_pdf() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"%PDF-1.7\n");
        let mut offsets = [0usize; 5];
        offsets[1] = bytes.len();
        bytes.extend_from_slice(
            b"1 0 obj\n<< /Linearized 1 /L 1000 /O 9 /E 500 /N 1 /T 800 /H [900 10] >>\nendobj\n",
        );
        offsets[2] = bytes.len();
        bytes.extend_from_slice(b"2 0 obj\n<< /Type /Catalog /Pages 3 0 R >>\nendobj\n");
        offsets[3] = bytes.len();
        bytes.extend_from_slice(b"3 0 obj\n<< /Type /Pages /Kids [4 0 R] /Count 1 >>\nendobj\n");
        offsets[4] = bytes.len();
        bytes.extend_from_slice(
            b"4 0 obj\n<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
        );
        let xref_position = bytes.len();
        bytes.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for offset in &offsets[1..] {
            bytes.extend_from_slice(format!("{:010} 00000 n \n", offset).as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size 5 /Root 2 0 R >>\nstartxref\n{}\n%%EOF\n",
                xref_position
            )
            .as_bytes(),
        );
        bytes
    }

    #[test]
    fn a_linearized_file_reports_its_linearization_dictionary() {
        let document = Source::parse(&linearized_pdf()).unwrap();
        let linearization = document.linearization.as_ref().unwrap();
        assert_eq!(linearization.version, "1");
        assert_eq!(linearization.file_length, Some(1000));
        assert_eq!(linearization.first_page_offset, Some(9));
        assert_eq!(linearization.first_page_end, Some(500));
        assert_eq!(linearization.page_count, Some(1));
        assert_eq!(linearization.hint_stream_offset, Some(800));
        assert_eq!(linearization.primary_hint, Some((900, 10)));
    }

    #[test]
    fn an_ordinary_file_has_no_linearization_dictionary() {
        assert!(Source::parse(&minimal_pdf())
            .unwrap()
            .linearization
            .is_none());
    }

    #[test]
    fn a_file_without_its_xref_is_recovered_by_scanning() {
        // The startxref value is unreadable, but the objects and the
        // trailer dictionary are still in the bytes.
        let text = String::from_utf8_lossy(&minimal_pdf()).into_owned();
        let startxref = text.rfind("startxref").unwrap() + "startxref".len();
        let rest = &text[startxref..];
        let trimmed = rest.trim_start();
        let offset = startxref + (rest.len() - trimmed.len());
        let end = offset + trimmed.find(|c: char| !c.is_ascii_digit()).unwrap();
        let mut corrupted = text;
        corrupted.replace_range(offset..end, "999999");

        assert!(Source::parse(corrupted.as_bytes()).is_err());
        let document = Source::parse_recovering(corrupted.as_bytes()).unwrap();
        assert_eq!(document.pages().len(), 1);
        assert_eq!(document.objects.len(), 3);
        assert_eq!(
            document.trailer.as_ref().unwrap().get(b"Root"),
            Some(&Value::Reference { oid: 1, gen: 0 })
        );
    }
}
