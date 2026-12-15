use claricle_pdf::{Error, Parser, Tokenizer, Value};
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
