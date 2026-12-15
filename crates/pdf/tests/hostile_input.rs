use claricle_pdf::{parse, Error, Parser, Tokenizer, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// Count cumulative heap requests on the test thread only. The default
// GlobalAlloc implementations of realloc and alloc_zeroed call alloc.
thread_local! {
    static ALLOCATED: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// SAFETY: All allocations and deallocations use System with the original
// layout and pointer. The counter uses no heap storage and cannot overflow.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.with(|total| {
            if let Some(bytes) = total.get() {
                total.set(Some(bytes.saturating_add(layout.size())));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn measured<T>(parse: impl FnOnce() -> T) -> T {
    ALLOCATED.set(Some(0));
    let result = parse();
    let bytes = ALLOCATED.replace(None).unwrap();
    assert!(bytes < 1024 * 1024, "parser requested {bytes} bytes");
    result
}

#[test]
fn arrays_and_dictionaries_reject_the_first_excess_container() {
    for (open, close) in [("[", "]"), ("<< /A ", " >>")] {
        let input = format!("{}null{}", open.repeat(65), close.repeat(65));
        let mut parser = Parser::new(Tokenizer::new(input.as_bytes()));
        assert_eq!(
            measured(|| parser.parse_value()),
            Err(Error::syntax(
                64 * open.len(),
                "maximum nesting depth exceeded"
            ))
        );
    }
}

#[test]
fn stream_dictionary_counts_toward_the_array_limit() {
    let prefix = "1 0 obj\n<< /A ";
    for count in [63, 64] {
        let input = format!(
            "{prefix}{}null{} >>\nstream\nhello\nendstream\nendobj\n",
            "[".repeat(count),
            "]".repeat(count)
        );
        let mut parser = Parser::new(Tokenizer::new(input.as_bytes()));
        let result = measured(|| parser.parse_indirect_object());
        if count == 63 {
            assert!(
                matches!(result, Ok(Some((1, 0, Value::Stream { bytes, .. }))) if bytes == b"hello")
            );
        } else {
            assert_eq!(
                result,
                Err(Error::syntax(
                    prefix.len() + 63,
                    "maximum nesting depth exceeded"
                ))
            );
        }
    }
}

#[test]
fn contradictory_lengths_recover_only_the_scanned_payload() {
    for length in ["999999999999", "3"] {
        let input = format!("1 0 obj\n<< /Length {length} >>\nstream\nhello\nendstream\nendobj\n");
        let mut parser = Parser::new(Tokenizer::new(input.as_bytes()));
        let result = measured(|| parser.parse_indirect_object());
        assert!(
            matches!(result, Ok(Some((1, 0, Value::Stream { bytes, .. }))) if bytes == b"hello")
        );
    }
}

#[test]
fn missing_endstream_is_a_syntax_error() {
    let input = b"1 0 obj\n<< /Length 5 >>\nstream\nhello\nendobj\n";
    let mut parser = Parser::new(Tokenizer::new(input));
    assert!(matches!(
        measured(|| parser.parse_indirect_object()),
        Err(Error::Syntax { message, .. }) if message.contains("expected keyword endstream")
    ));
}

// Whole-file shapes the document_structured fuzz target writes: a
// startxref past the end, /Prev chains that loop, and xref subsections
// at the top of the object-number range.

const HEAD: &str = "%PDF-1.7\n";
const CATALOG: &str = "1 0 obj\n<< /Type /Catalog >>\nendobj\n";

/// The xref section for CATALOG, without the trailer.
fn catalog_xref() -> String {
    format!(
        "xref\n0 2\n0000000000 65535 f \n{:010} 00000 n \n",
        HEAD.len()
    )
}

/// CATALOG's xref section, whose trailer's fixed-width /Prev names `prev`.
fn section_with_prev(prev: usize) -> String {
    format!(
        "{}trailer\n<< /Size 2 /Root 1 0 R /Prev {prev:010} >>\n",
        catalog_xref()
    )
}

#[test]
fn a_startxref_past_the_end_of_the_file_is_a_typed_error() {
    for claimed in ["999999", "18446744073709551615"] {
        let input = format!(
            "{HEAD}{CATALOG}{}trailer\n<< /Size 2 /Root 1 0 R >>\nstartxref\n{claimed}\n%%EOF\n",
            catalog_xref()
        );
        let result = measured(|| parse(input.as_bytes()));
        let expected = format!("cannot locate xref at {claimed}");
        assert!(
            matches!(&result, Err(Error::MalformedPdf { message, .. }) if *message == expected),
            "{claimed}: {result:?}"
        );
    }
}

#[test]
fn a_prev_pointing_at_its_own_section_ends_the_chain() {
    let xref = HEAD.len() + CATALOG.len();
    let input = format!(
        "{HEAD}{CATALOG}{}trailer\n<< /Size 2 /Root 1 0 R /Prev {xref} >>\nstartxref\n{xref}\n%%EOF\n",
        catalog_xref()
    );
    let document = measured(|| parse(input.as_bytes())).unwrap();
    assert_eq!(document.objects.len(), 1);
    assert_eq!(document.xref.unwrap().entries.len(), 2);
    let trailer = document.trailer.unwrap();
    assert_eq!(trailer.get(b"Prev"), Some(&Value::Integer(xref as i64)));
}

#[test]
fn a_prev_loop_between_two_sections_reads_each_once() {
    // The first section's /Prev names the second, and the second's names
    // the first. The fixed-width /Prev keeps the first section's length
    // independent of the offset it holds.
    let first = HEAD.len() + CATALOG.len();
    let second = first + section_with_prev(0).len();
    let input = format!(
        "{HEAD}{CATALOG}{}xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 2 /Root 1 0 R /Prev {first} >>\nstartxref\n{second}\n%%EOF\n",
        section_with_prev(second)
    );
    let document = measured(|| parse(input.as_bytes())).unwrap();
    assert_eq!(document.objects.len(), 1);
    let oids: Vec<i64> = document
        .xref
        .unwrap()
        .entries
        .iter()
        .map(|entry| entry.oid)
        .collect();
    assert_eq!(oids, [0, 1]);
}

#[test]
fn xref_rows_past_the_largest_object_number_are_dropped() {
    // Two rows claimed from i64::MAX: the second has no representable
    // number and is dropped. The stray row after the subsection takes the
    // subsection's start number, as stray rows always do.
    let row = format!("{:010} 00000 n \n", HEAD.len());
    let xref = HEAD.len() + CATALOG.len();
    let input = format!(
        "{HEAD}{CATALOG}xref\n9223372036854775807 2\n{row}{row}{row}trailer\n<< /Size 2 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    let document = measured(|| parse(input.as_bytes())).unwrap();
    assert_eq!(document.objects.len(), 1);
    let oids: Vec<i64> = document
        .xref
        .unwrap()
        .entries
        .iter()
        .map(|entry| entry.oid)
        .collect();
    assert_eq!(oids, [i64::MAX, i64::MAX]);
}
