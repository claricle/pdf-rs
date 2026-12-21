//! Differential parity against PDF.js operator lists (`page.getOperatorList()`)
//! over the shared corpus: per page, the text-showing operator count must
//! agree with the PDF.js histogram, and the page count must agree.
//!
//! Needs `node` and a pdfjs-dist checkout: set `PDFJS_MODULE` to its
//! `legacy/build/pdf.mjs`; without it the test skips. The shared suite is
//! found like `tests/testsuite.rs` does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eikogram_pdf::{parse, parse_content, ContentItem};

fn suite_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PDF_TESTSUITE") {
        return Some(PathBuf::from(path));
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find_map(|dir| {
            let candidate = dir.join("pdf-testsuite");
            (candidate
                .join("expectations")
                .join("manifest.json")
                .exists())
            .then_some(candidate)
        })
}

/// Fixtures where the two readers are known to diverge; the oracle
/// manifest records the reason.
const KNOWN_DIVERGENCES: &[&str] = &["synthetic/multi-subsection-xref.pdf"];

const PDFJS_SHOW_OPS: [&str; 4] = [
    "showText",
    "showSpacedText",
    "nextLineShowText",
    "nextLineSetSpacingShowText",
];

/// The text-showing operators of a page's content streams (Tj, TJ, ', ").
fn our_show_text_count(page: &eikogram_pdf::Page<'_>) -> usize {
    let Ok(bytes) = page.content_bytes() else {
        return 0;
    };
    let Ok(items) = parse_content(&bytes) else {
        return 0;
    };
    items
        .iter()
        .filter(|item| match item {
            ContentItem::Operator(operation) => {
                matches!(operation.operator.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"")
            }
            ContentItem::InlineImage(_) => false,
        })
        .count()
}

#[test]
fn page_operator_histograms_agree_with_pdfjs() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let Some(module) = std::env::var_os("PDFJS_MODULE") else {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
        .join("pdfjs_operators.mjs");
    let output = Command::new("node")
        .arg(&script)
        .arg(suite.join("corpus"))
        .env("PDFJS_MODULE", &module)
        .output()
        .expect("node runs the PDF.js operator probe");
    assert!(
        output.status.success(),
        "PDF.js operator probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the operator probe prints JSON");
    let observed = observed.as_object().expect("a JSON object");

    let mut compared = 0usize;
    let mut pages = 0usize;
    for (relative, entry) in observed {
        if KNOWN_DIVERGENCES.contains(&relative.as_str()) {
            continue;
        }
        if entry["ok"] != true {
            continue;
        }
        let bytes = fs::read(suite.join("corpus").join(relative)).expect("fixture is readable");
        let document = parse(&bytes).unwrap_or_else(|error| panic!("{relative}: {error}"));
        let document_pages = document.pages();
        let histograms = entry["pages"].as_array().expect("pages is an array");
        assert_eq!(
            document_pages.len(),
            histograms.len(),
            "{relative}: page count differs from PDF.js"
        );
        for (index, (page, histogram)) in document_pages.iter().zip(histograms).enumerate() {
            let histogram: &serde_json::Map<String, serde_json::Value> =
                histogram.as_object().expect("a histogram object");
            let expected: i64 = PDFJS_SHOW_OPS
                .iter()
                .map(|op| histogram.get(*op).and_then(|v| v.as_i64()).unwrap_or(0))
                .sum();
            let actual = our_show_text_count(page) as i64;
            assert_eq!(
                actual, expected,
                "{relative} page {index}: text-showing operator count differs from PDF.js: ours {actual}, PDF.js {expected} (histogram {histogram:?})"
            );
            pages += 1;
        }
        compared += 1;
    }
    assert!(
        compared >= 20,
        "the corpus unexpectedly shrank: only {compared} fixtures compared"
    );
    eprintln!("compared {compared} fixtures, {pages} pages");
}
