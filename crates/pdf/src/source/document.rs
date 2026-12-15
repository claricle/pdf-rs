//! File-level assembly: header, startxref, classic cross-reference
//! table, trailer, indirect objects. The Source slice of `Pdfrb::Source`
//! — the xref-stream and object-stream readers are follow-ups.

use std::collections::HashSet;

use crate::error::{Error, Result};
use crate::model::{Document, Object, Value, XrefSection};
use crate::source::{Parser, Tokenizer};

/// The assembled result of walking one file's bytes.
pub struct Source;

impl Source {
    /// Read the file structure out of `bytes`: the header, the
    /// `startxref` offset, the classic `xref` table with its trailer,
    /// and every indirect object the walk reaches.
    pub fn parse(bytes: &[u8]) -> Result<Document> {
        let mut document = Document {
            version: header_version(bytes),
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

        // Real PDFs have startxref values that drift (19-byte entries,
        // generator bugs); the xref keyword is located with the same
        // tolerance pdfrb applies. The /Prev chain then merges earlier
        // revisions, where earlier entries fill gaps and the latest
        // revision keeps precedence.
        let cursor = find_xref_keyword(bytes, xref_offset).ok_or(Error::MalformedPdf {
            position: xref_offset,
            message: format!("cannot locate xref at {xref_offset}"),
            recovered: false,
        })?;
        let mut latest = XrefSection::default();
        let mut holder = Document::default();
        read_xref_table(bytes, cursor, &mut latest, &mut holder);
        document.trailer = holder.trailer.take();

        // A /Prev chain that loops back to a section already read ends
        // the walk there, so a cycle cannot spin forever.
        let mut visited = HashSet::from([cursor]);
        while let Some(prev) = document.trailer.as_ref().and_then(prev_offset) {
            let Some(found) = find_xref_keyword(bytes, prev) else {
                break;
            };
            if !visited.insert(found) {
                break;
            }
            let mut earlier = XrefSection::default();
            let mut earlier_holder = Document::default();
            if read_xref_table(bytes, found, &mut earlier, &mut earlier_holder).is_none() {
                break;
            }
            document.trailer = earlier_holder.trailer.take();
            latest.merge_gaps(&earlier);
        }
        document.xref = Some(latest);

        read_objects(bytes, &mut document)?;
        Ok(document)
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
/// Lines outside the three shapes end the table, tolerantly. Returns
/// the offset just past the trailer dictionary.
fn read_xref_table(
    bytes: &[u8],
    offset: usize,
    section: &mut XrefSection,
    document: &mut Document,
) -> Option<usize> {
    let mut lines = LineReader::new(bytes, offset);
    let first = lines.next()?;
    if first.trim_ascii() != b"xref" {
        return None;
    }

    let mut next_oid = 0i64;
    while let Some(line) = lines.next() {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        if line == b"trailer" {
            // The trailer dictionary follows on the next tokens.
            let mut parser = Parser::new(Tokenizer::at(bytes, lines.position()));
            if let Ok(Some(Value::Dictionary(trailer))) = parser.parse_value() {
                document.trailer = Some(Value::Dictionary(trailer));
            }
            return Some(lines.position());
        }
        if let Some((start_oid, count)) = parse_subheader(line) {
            next_oid = start_oid;
            for index in 0..count {
                match lines.next() {
                    Some(row) => {
                        // A row whose number would pass i64::MAX names no
                        // object: it is read and dropped.
                        if let Some(oid) = next_oid.checked_add(index) {
                            add_entry(section, oid, row.trim_ascii());
                        }
                    }
                    None => break,
                }
            }
        } else if let Some((offset, gen, in_use)) = parse_entry(line) {
            let _ = (offset, gen, in_use);
            add_entry(section, next_oid, line);
            next_oid = next_oid.saturating_add(1);
        } else {
            break;
        }
    }
    Some(lines.position())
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
}
