#![no_main]

//! Structure-aware fuzzing for whole PDF files.
//!
//! Byte-level fuzzing rarely produces a file whose `startxref`, xref
//! table and trailer line up, so the object walk, the `/Prev` chain and
//! the stream reader stay shallow. This target reads the fuzz input as a
//! plan and writes a PDF from it: an object graph whose indirect
//! references form cycles, page-tree nodes that point at each other,
//! streams whose `/Length` disagrees with their data, filter chains with
//! hostile `/DecodeParms`, classic xref tables and xref streams with
//! mutated offsets, counts and object numbers, incremental updates whose
//! `/Prev` chain loops, and a last round of byte edits.
//!
//! Inputs that start with `%PDF-` (the pdf-testsuite seeds) are kept as
//! the base file instead. Their last 64 bytes steer structural edits:
//! rewritten `/Length` and `startxref` values, appended incremental
//! updates and byte edits.
//!
//! The contract: `eikogram_pdf::parse` returns `Ok` or a typed `Error`.
//! It never panics, never hangs, and never keeps more stream payload
//! than the file has bytes. Set `PDF_FUZZ_DUMP=<path>` while replaying a
//! crash to write the built file, then add it as a fixed regression test
//! in crates/pdf/tests/hostile_input.rs.

use std::panic::{self, AssertUnwindSafe};

use arbitrary::Unstructured;
use eikogram_pdf::{Document, Value};
use libfuzzer_sys::fuzz_target;

/// Objects written per revision.
const MAX_OBJECTS: i64 = 16;
/// Generated nesting goes a little past the parser's limit of 64.
const MAX_DEPTH: u32 = 70;
/// A seed file steers its edits with this many trailing bytes.
const CONTROL_BYTES: usize = 64;
/// References the harness follows through a parsed object graph.
const MAX_WALK: usize = 10_000;

const KEYS: &[&str] = &[
    "Type", "Pages", "Kids", "Parent", "Count", "Length", "Filter", "DecodeParms", "Root",
    "Size", "Prev", "Info", "W", "Index", "N", "First", "Extends", "Resources", "Contents",
    "Encrypt", "ID", "XRefStm",
];

const FILTERS: &[&str] = &[
    "FlateDecode", "Fl", "LZWDecode", "LZW", "ASCIIHexDecode", "AHx", "ASCII85Decode", "A85",
    "RunLengthDecode", "RL", "CCITTFaxDecode", "DCTDecode", "JBIG2Decode", "JPXDecode",
    "Crypt", "NoSuchFilter",
];

const PARMS: &[&str] = &[
    "Predictor", "Colors", "BitsPerComponent", "Columns", "EarlyChange", "K", "Rows",
    "EncodedByteAlign", "BlackIs1", "ColorTransform",
];

fuzz_target!(|data: &[u8]| {
    let pdf = if data.starts_with(b"%PDF-") {
        mutate_seed(data)
    } else {
        generate(data)
    };
    if let Some(path) = std::env::var_os("PDF_FUZZ_DUMP") {
        let _ = std::fs::write(path, &pdf);
    }
    if panic::catch_unwind(AssertUnwindSafe(|| exercise(&pdf))).is_err() {
        std::process::abort();
    }
});

fn exercise(pdf: &[u8]) {
    let Ok(document) = eikogram_pdf::parse(pdf) else {
        return;
    };
    // Each stream payload is cut from its own object's span, and the
    // object walk never revisits a span, so together they fit the file.
    let payload: usize = document
        .objects
        .values()
        .map(|object| match &object.value {
            Value::Stream { bytes, .. } => bytes.len(),
            _ => 0,
        })
        .sum();
    assert!(
        payload <= pdf.len(),
        "{payload} bytes of stream payload from a {}-byte file",
        pdf.len()
    );
    walk(&document);
    let rebuilt = eikogram_pdf::to_bytes(&document);
    let _ = eikogram_pdf::parse(&rebuilt);
}

/// Follow references from the trailer through the object graph, with a
/// step budget, the way a reader resolving `/Root` and `/Kids` would.
fn walk(document: &Document) {
    let Some(trailer) = &document.trailer else {
        return;
    };
    let mut pending: Vec<&Value> = vec![trailer];
    let mut steps = 0usize;
    while let Some(value) = pending.pop() {
        steps += 1;
        if steps > MAX_WALK {
            break;
        }
        match value {
            Value::Reference { oid, gen } => {
                if let Some(object) = document.object(*oid, *gen) {
                    pending.push(&object.value);
                }
            }
            Value::Array(items) => pending.extend(items.iter()),
            Value::Dictionary(entries) => pending.extend(entries.iter().map(|(_, item)| item)),
            Value::Stream { dict, .. } => pending.extend(dict.iter().map(|(_, item)| item)),
            _ => {}
        }
    }
}

/// Infallible choices over the fuzz input. Once the input runs out every
/// choice returns its low end, so index 0 is always the ordinary case and
/// an exhausted plan writes a plain file.
struct Gen<'a> {
    u: Unstructured<'a>,
}

impl<'a> Gen<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            u: Unstructured::new(data),
        }
    }

    fn int(&mut self, low: i64, high: i64) -> i64 {
        self.u.int_in_range(low..=high).unwrap_or(low)
    }

    fn flag(&mut self) -> bool {
        self.u.arbitrary().unwrap_or(false)
    }

    /// True about once in `one_in` choices, and never on an empty plan.
    fn rarely(&mut self, one_in: i64) -> bool {
        self.int(0, one_in - 1) == one_in - 1
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        let index = self.int(0, items.len() as i64 - 1) as usize;
        items[index]
    }

    fn any(&mut self) -> i64 {
        self.u.arbitrary().unwrap_or(0)
    }

    fn bytes(&mut self, max: usize) -> Vec<u8> {
        let wanted = self.int(0, max as i64) as usize;
        let length = wanted.min(self.u.len());
        self.u.bytes(length).map(<[u8]>::to_vec).unwrap_or_default()
    }

    /// An integer from the edges PDF readers trip over.
    fn number(&mut self) -> i64 {
        match self.int(0, 2) {
            0 => self.int(-2, 16),
            1 => self.pick(&[0i64, -1, 1 << 31, (1 << 32) - 1, 1 << 40, i64::MAX, i64::MIN]),
            _ => self.any(),
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    oid: i64,
    gen: i64,
    offset: usize,
}

struct Builder<'a> {
    g: Gen<'a>,
    out: Vec<u8>,
    /// Objects written since the last xref section.
    entries: Vec<Entry>,
    next_oid: i64,
}

fn generate(data: &[u8]) -> Vec<u8> {
    let mut b = Builder::new(data);
    let minor = b.g.int(0, 9);
    b.put(&format!("%PDF-1.{minor}\n"));
    if b.g.flag() {
        b.out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");
    }
    b.objects();
    let (first, slot) = b.revision(None, true);
    let mut last = first;
    if b.g.flag() {
        // An incremental update. Its /Prev may point back at the first
        // section, and the first section's deferred /Prev at this one,
        // which closes a two-section loop.
        if b.g.flag() {
            b.startxref(first);
        }
        b.objects();
        let (second, _) = b.revision(Some(first), false);
        if let Some(slot) = slot {
            b.out[slot..slot + 20].copy_from_slice(format!("{second:020}").as_bytes());
        }
        last = second;
    }
    b.startxref(last);
    b.byte_edits();
    b.out
}

fn mutate_seed(data: &[u8]) -> Vec<u8> {
    let control = &data[data.len().saturating_sub(CONTROL_BYTES)..];
    let mut b = Builder::new(control);
    b.out = data.to_vec();
    for _ in 0..b.g.int(1, 4) {
        match b.g.int(0, 3) {
            0 => b.rewrite_length(),
            1 => b.rewrite_startxref(),
            2 => b.append_update(),
            _ => b.byte_edits(),
        }
    }
    b.out
}

impl<'a> Builder<'a> {
    fn new(plan: &'a [u8]) -> Self {
        Self {
            g: Gen::new(plan),
            out: Vec::new(),
            entries: Vec::new(),
            next_oid: 0,
        }
    }

    fn put(&mut self, text: &str) {
        self.out.extend_from_slice(text.as_bytes());
    }

    fn objects(&mut self) {
        let count = self.g.int(1, MAX_OBJECTS);
        for _ in 0..count {
            let oid = match self.g.int(0, 9) {
                0..=7 => {
                    self.next_oid += 1;
                    self.next_oid
                }
                // A redefinition of an earlier object number.
                8 => self.g.int(1, self.next_oid.max(1)),
                _ => self.g.number(),
            };
            let gen = if self.g.rarely(4) { self.g.number() } else { 0 };
            self.object(oid, gen);
        }
    }

    fn object(&mut self, oid: i64, gen: i64) {
        let offset = self.out.len();
        self.entries.push(Entry { oid, gen, offset });
        self.put(&format!("{oid} {gen} obj\n"));
        match self.g.int(0, 3) {
            0 => self.tree_node(),
            1 => self.stream(),
            _ => self.value(0),
        }
        if self.g.rarely(16) {
            self.put("\n");
        } else {
            self.put("\nendobj\n");
        }
    }

    /// A catalog, page-tree or outline node whose links can point back up
    /// the tree, at itself, or nowhere.
    fn tree_node(&mut self) {
        let kind = self.g.pick(&["Catalog", "Pages", "Page", "Outlines", "XObject"]);
        self.put(&format!("<< /Type /{kind}"));
        for key in ["Pages", "Parent", "Root", "First", "Next"] {
            if self.g.flag() {
                self.put(&format!(" /{key} "));
                self.reference();
            }
        }
        self.put(" /Kids [");
        for _ in 0..self.g.int(0, 4) {
            self.put(" ");
            self.reference();
        }
        let count = self.g.number();
        self.put(&format!(" ] /Count {count} >>"));
    }

    fn reference(&mut self) {
        let target = match self.g.int(0, 3) {
            0..=2 => self.g.int(1, MAX_OBJECTS + 1),
            _ => self.g.number(),
        };
        let gen = if self.g.rarely(8) { self.g.number() } else { 0 };
        self.put(&format!("{target} {gen} R"));
    }

    fn value(&mut self, depth: u32) {
        let kinds = if depth >= MAX_DEPTH { 7 } else { 10 };
        match self.g.int(0, kinds) {
            0 => self.put("null"),
            1 => {
                let text = if self.g.flag() { "true" } else { "false" };
                self.put(text);
            }
            2 => {
                let number = self.g.number();
                self.put(&number.to_string());
            }
            3 => {
                let text = self.real();
                self.put(&text);
            }
            4 => self.name(),
            5 => self.literal_string(),
            6 => self.hex_string(),
            7 => self.reference(),
            8 => {
                self.put("[");
                for _ in 0..self.g.int(0, 6) {
                    self.put(" ");
                    self.value(depth + 1);
                }
                self.put(" ]");
            }
            9 => self.dictionary(depth + 1),
            _ => self.deep_nest(),
        }
    }

    fn real(&mut self) -> String {
        match self.g.int(0, 1) {
            0 => {
                let whole = self.g.int(-999, 999);
                let fraction = self.g.int(0, 999);
                format!("{whole}.{fraction}")
            }
            _ => self
                .g
                .pick(&["1e400", "-1e400", "1e-400", ".5", "5.", "-.0", "1.5e3", "NaN", "inf"])
                .to_string(),
        }
    }

    fn name(&mut self) {
        if self.g.flag() {
            let raw = self.g.bytes(12);
            let mut text = String::from("/");
            for byte in raw {
                if byte.is_ascii_alphanumeric() {
                    text.push(byte as char);
                } else {
                    text.push_str(&format!("#{byte:02X}"));
                }
            }
            if self.g.rarely(4) {
                text.push_str(self.g.pick(&["#", "#G", "#4"]));
            }
            self.put(&text);
        } else {
            let key = self.g.pick(KEYS);
            self.put(&format!("/{key}"));
        }
    }

    fn literal_string(&mut self) {
        let raw = self.g.bytes(32);
        let mut text = vec![b'('];
        for byte in raw {
            if matches!(byte, b'(' | b')' | b'\\') {
                text.push(b'\\');
            }
            text.push(byte);
        }
        text.push(b')');
        self.out.extend_from_slice(&text);
    }

    fn hex_string(&mut self) {
        let raw = self.g.bytes(16);
        let mut text = String::from("<");
        for byte in raw {
            text.push_str(&format!("{byte:02x}"));
        }
        if self.g.rarely(4) {
            // An odd digit count.
            text.push('7');
        }
        text.push('>');
        self.put(&text);
    }

    fn dictionary(&mut self, depth: u32) {
        self.put("<<");
        for _ in 0..self.g.int(0, 6) {
            self.put(" ");
            self.name();
            self.put(" ");
            self.value(depth);
        }
        self.put(" >>");
    }

    /// Arrays or dictionaries nested just under, at, or past the parser's
    /// depth limit.
    fn deep_nest(&mut self) {
        let levels = self.g.int(60, 70) as usize;
        let (open, close) = self.g.pick(&[("[", "]"), ("<< /A ", " >>")]);
        let text = format!("{}null{}", open.repeat(levels), close.repeat(levels));
        self.put(&text);
    }

    fn stream(&mut self) {
        let mut data = self.g.bytes(256);
        if self.g.rarely(8) {
            // An `endstream` lookalike inside the payload.
            let at = self.g.int(0, data.len() as i64) as usize;
            data.splice(at..at, b"endstream".iter().copied());
        }
        self.put("<<");
        self.filters();
        if let Some(length) = self.length(data.len() as i64) {
            self.put(&format!(" /Length {length}"));
        }
        for _ in 0..self.g.int(0, 2) {
            self.put(" ");
            self.name();
            self.put(" ");
            self.value(1);
        }
        self.put(" >>");
        let before = self.g.pick(&["\n", "\r\n", " ", "\r", ""]);
        let after = self.g.pick(&["\n", "\r\n", "\r", ""]);
        let close = self.g.pick(&["\n", "", "\r", "\r\n"]);
        self.put(before);
        self.put("stream");
        self.put(after);
        self.out.extend_from_slice(&data);
        self.put(close);
        if !self.g.rarely(8) {
            self.put("endstream");
        }
    }

    /// A `/Length` value for a payload of `actual` bytes: exact, off by a
    /// little, huge, negative, indirect, missing (`None`) or not a number.
    fn length(&mut self, actual: i64) -> Option<String> {
        Some(match self.g.int(0, 7) {
            0 => actual.to_string(),
            1 => actual.saturating_add(self.g.int(-8, 8)).to_string(),
            2 => self
                .g
                .pick(&[i64::MAX, 999_999_999_999, 1 << 32, 1 << 40])
                .to_string(),
            3 => (-1 - self.g.int(0, 1 << 20)).to_string(),
            4 => {
                let target = self.g.int(1, MAX_OBJECTS + 1);
                format!("{target} 0 R")
            }
            5 => return None,
            6 => format!("{actual}.5"),
            _ => "/Length".to_string(),
        })
    }

    /// A `/Filter` name or chain with `/DecodeParms` that may be missing,
    /// mismatched in length, indirect, or full of hostile numbers.
    fn filters(&mut self) {
        let count = self.g.int(0, 3);
        if count == 0 {
            return;
        }
        let mut names = Vec::new();
        for _ in 0..count {
            let filter = self.g.pick(FILTERS);
            names.push(format!("/{filter}"));
        }
        let text = if count == 1 && self.g.flag() {
            format!(" /Filter {}", names[0])
        } else {
            format!(" /Filter [{}]", names.join(" "))
        };
        self.put(&text);
        match self.g.int(0, 3) {
            0 => {}
            1 => {
                self.put(" /DecodeParms ");
                self.decode_parms();
            }
            2 => {
                self.put(" /DecodeParms [");
                for _ in 0..self.g.int(0, 4) {
                    self.put(" ");
                    if self.g.flag() {
                        self.put("null");
                    } else {
                        self.decode_parms();
                    }
                }
                self.put(" ]");
            }
            _ => {
                self.put(" /DecodeParms ");
                self.reference();
            }
        }
    }

    fn decode_parms(&mut self) {
        self.put("<<");
        for key in PARMS {
            if self.g.flag() {
                let value = self.g.number();
                self.put(&format!(" /{key} {value}"));
            }
        }
        if self.g.rarely(4) {
            self.put(" /JBIG2Globals ");
            self.reference();
        }
        self.put(" >>");
    }

    /// Close a revision: an xref table (or, rarely, an xref stream) for
    /// the objects written since the last one. Returns the section's
    /// offset and, when its `/Prev` was deferred, where the 20-digit
    /// placeholder sits.
    fn revision(&mut self, earlier: Option<usize>, can_defer: bool) -> (usize, Option<usize>) {
        let entries = std::mem::take(&mut self.entries);
        if self.g.rarely(5) {
            (self.xref_stream(&entries), None)
        } else {
            self.xref_table(&entries, earlier, can_defer)
        }
    }

    fn xref_table(
        &mut self,
        entries: &[Entry],
        earlier: Option<usize>,
        can_defer: bool,
    ) -> (usize, Option<usize>) {
        let position = self.out.len();
        self.put("xref\n");
        let rows = entries.len() as i64 + 1;
        match self.g.int(0, 3) {
            // One subsection per object.
            1 => {
                for entry in entries {
                    self.put(&format!("{} 1\n", entry.oid));
                    self.xref_row(entry.offset, entry.gen, true);
                }
            }
            layout => {
                let (start, count) = match layout {
                    0 => (0, rows),
                    // A count that claims more or fewer rows than follow.
                    2 => (0, rows + self.g.pick(&[-2i64, -1, 1, 3, 1 << 40])),
                    // A start number at the top of the object range.
                    _ => (self.g.pick(&[i64::MAX, i64::MAX - 1, 1i64 << 53]), rows),
                };
                self.put(&format!("{start} {count}\n"));
                self.xref_row(0, 65_535, false);
                for entry in entries {
                    self.xref_row(entry.offset, entry.gen, true);
                }
            }
        }
        self.put("trailer\n<< /Size ");
        let size = if self.g.rarely(4) {
            self.g.number()
        } else {
            rows
        };
        self.put(&size.to_string());
        self.put(" /Root ");
        self.reference();
        let slot = self.prev(position, earlier, can_defer);
        if self.g.flag() {
            self.put(" /Info ");
            self.reference();
        }
        if self.g.rarely(4) {
            self.put(" /Encrypt ");
            self.reference();
        }
        if self.g.rarely(4) {
            self.put(" /ID [");
            self.hex_string();
            self.put(" ");
            self.hex_string();
            self.put("]");
        }
        for _ in 0..self.g.int(0, 2) {
            self.put(" ");
            self.name();
            self.put(" ");
            self.value(1);
        }
        self.put(" >>\n");
        (position, slot)
    }

    fn xref_row(&mut self, offset: usize, gen: i64, in_use: bool) {
        let offset = match self.g.int(0, 5) {
            0..=2 => offset as i64,
            3 => (offset as i64 + self.g.int(-16, 16)).max(0),
            4 => self.g.pick(&[9_999_999_999i64, 0, u32::MAX as i64]),
            _ => self.g.int(0, self.out.len() as i64),
        };
        let gen = if self.g.rarely(8) {
            self.g.int(0, 99_999)
        } else {
            gen.clamp(0, 99_999)
        };
        let flag = match self.g.int(0, 9) {
            0..=7 => {
                if in_use {
                    "n"
                } else {
                    "f"
                }
            }
            8 => {
                if in_use {
                    "f"
                } else {
                    "n"
                }
            }
            _ => "x",
        };
        let end = self.g.pick(&[" \n", "\r\n", "\n", " \r"]);
        self.put(&format!("{offset:010} {gen:05} {flag}{end}"));
    }

    /// The trailer's `/Prev`: absent or the earlier section, the section
    /// itself, a huge or negative offset, anywhere in the file, or a
    /// placeholder the next revision fills with its own offset.
    fn prev(&mut self, own: usize, earlier: Option<usize>, can_defer: bool) -> Option<usize> {
        let value = match self.g.int(0, 4) {
            0 => earlier.map(|offset| offset.to_string()),
            1 => Some(own.to_string()),
            2 => Some(
                self.g
                    .pick(&["18446744073709551615", "9223372036854775807", "-1", "99999999999"])
                    .to_string(),
            ),
            3 => Some(self.g.int(0, self.out.len() as i64).to_string()),
            _ => {
                if !can_defer {
                    return None;
                }
                self.put(" /Prev ");
                let slot = self.out.len();
                self.put(&"0".repeat(20));
                return Some(slot);
            }
        };
        if let Some(value) = value {
            self.put(" /Prev ");
            self.put(&value);
        }
        None
    }

    /// An xref stream object (s7.5.8) with sane or hostile `/W` widths and
    /// `/Index` ranges.
    fn xref_stream(&mut self, entries: &[Entry]) -> usize {
        let position = self.out.len();
        self.next_oid += 1;
        let oid = self.next_oid;
        let widths = self.g.pick(&[
            [1i64, 4, 2],
            [1, 2, 1],
            [0, 8, 0],
            [4, 0, 0],
            [1, -1, 1],
            [255, 1, 1],
            [1, 99_999_999, 1],
        ]);
        let rows = if widths.iter().all(|width| (0..=8).contains(width)) {
            let mut rows = Vec::new();
            for entry in entries {
                push_be(&mut rows, 1, widths[0]);
                push_be(&mut rows, entry.offset as u64, widths[1]);
                push_be(&mut rows, entry.gen as u64, widths[2]);
            }
            rows
        } else {
            self.g.bytes(64)
        };
        let size = entries.len() as i64 + 1;
        let index = match self.g.int(0, 2) {
            0 => format!("0 {size}"),
            1 => {
                let start = self.g.number();
                let count = self.g.number();
                format!("{start} {count}")
            }
            _ => "1 2 3".to_string(),
        };
        self.put(&format!(
            "{oid} 0 obj\n<< /Type /XRef /Size {size} /W [{} {} {}] /Index [{index}] /Root 1 0 R",
            widths[0], widths[1], widths[2]
        ));
        if let Some(length) = self.length(rows.len() as i64) {
            self.put(&format!(" /Length {length}"));
        }
        if self.g.rarely(4) {
            self.filters();
        }
        self.put(" >>\nstream\n");
        self.out.extend_from_slice(&rows);
        self.put("\nendstream\nendobj\n");
        position
    }

    fn startxref(&mut self, position: usize) {
        let value = match self.g.int(0, 5) {
            0..=2 => position.to_string(),
            3 => (position as i64 + self.g.int(-64, 64)).to_string(),
            4 => self
                .g
                .pick(&["18446744073709551615", "18446744073709551616", "99999999999", "-1", "", "x"])
                .to_string(),
            _ => self.g.int(0, self.out.len() as i64).to_string(),
        };
        let eol = self.g.pick(&["\n", "\r\n", "\r", " "]);
        self.put(&format!("startxref{eol}{value}{eol}%%EOF\n"));
    }

    /// Flip, insert, delete, duplicate or truncate bytes, after the
    /// structure is written, so offsets and lengths drift together.
    fn byte_edits(&mut self) {
        for _ in 0..self.g.int(0, 4) {
            let len = self.out.len() as i64;
            let at = self.g.int(0, len) as usize;
            match self.g.int(0, 4) {
                0 => {
                    let mask = self.g.int(1, 255) as u8;
                    if let Some(byte) = self.out.get_mut(at) {
                        *byte ^= mask;
                    }
                }
                1 => {
                    let inserted = self.g.bytes(8);
                    self.out.splice(at..at, inserted);
                }
                2 => {
                    let end = (at + self.g.int(1, 16) as usize).min(self.out.len());
                    self.out.drain(at..end);
                }
                3 => {
                    let from = self.g.int(0, len) as usize;
                    let end = (from + self.g.int(1, 64) as usize).min(self.out.len());
                    let chunk = self.out[from..end].to_vec();
                    self.out.splice(at..at, chunk);
                }
                _ => self.out.truncate(at),
            }
        }
    }

    /// Replace the number after one `/Length` key in a seed file.
    fn rewrite_length(&mut self) {
        let sites = find_all(&self.out, b"/Length");
        if sites.is_empty() {
            return;
        }
        let site = sites[self.g.int(0, sites.len() as i64 - 1) as usize] + b"/Length".len();
        let (start, end) = number_span(&self.out, site);
        let actual = parse_number(&self.out[start..end]).unwrap_or(0);
        let replacement = self.length(actual).unwrap_or_default();
        self.out.splice(start..end, replacement.into_bytes());
    }

    /// Replace the value of the last `startxref` in a seed file.
    fn rewrite_startxref(&mut self) {
        let Some(site) = find_last(&self.out, b"startxref") else {
            return;
        };
        let (start, end) = number_span(&self.out, site + b"startxref".len());
        let current = parse_number(&self.out[start..end]).unwrap_or(0);
        let value = match self.g.int(0, 2) {
            0 => current.saturating_add(self.g.int(-64, 64)).to_string(),
            1 => self
                .g
                .pick(&["18446744073709551615", "99999999999", "-1", "0"])
                .to_string(),
            _ => self.g.int(0, self.out.len() as i64).to_string(),
        };
        self.out.splice(start..end, value.into_bytes());
    }

    /// Append an incremental update to a seed file: new or redefined
    /// objects, an xref section whose `/Prev` names the seed's own
    /// section (or loops), and a new `startxref`.
    fn append_update(&mut self) {
        let earlier = find_last(&self.out, b"startxref").map(|site| {
            let (start, end) = number_span(&self.out, site + b"startxref".len());
            parse_number(&self.out[start..end]).unwrap_or(0).max(0) as usize
        });
        if !self.out.ends_with(b"\n") {
            self.put("\n");
        }
        self.objects();
        let (position, _) = self.revision(earlier, false);
        self.startxref(position);
    }
}

fn push_be(out: &mut Vec<u8>, value: u64, width: i64) {
    for shift in (0..width).rev() {
        out.push((value >> (8 * shift)) as u8);
    }
}

fn find_all(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    haystack
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(index, _)| index)
        .collect()
}

fn find_last(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// The span of the number token at or after `from`, past whitespace.
fn number_span(bytes: &[u8], from: usize) -> (usize, usize) {
    let mut start = from.min(bytes.len());
    while bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
        start += 1;
    }
    let mut end = start;
    while bytes
        .get(end)
        .is_some_and(|byte| byte.is_ascii_digit() || matches!(*byte, b'+' | b'-' | b'.'))
    {
        end += 1;
    }
    (start, end)
}

fn parse_number(text: &[u8]) -> Option<i64> {
    std::str::from_utf8(text).ok()?.parse().ok()
}
