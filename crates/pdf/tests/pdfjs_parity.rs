//! Differential parity against PDF.js over the shared pdf-testsuite
//! corpus: for every fixture, the parse outcome (ok / error) and the
//! page count must match PDF.js.
//!
//! The test needs `node` and a pdfjs-dist checkout: set `PDFJS_MODULE`
//! to its `legacy/build/pdf.mjs`; without it the test skips. The shared
//! suite is found like `tests/testsuite.rs` does (`PDF_TESTSUITE` or a
//! sibling `pdf-testsuite` checkout).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eikogram_pdf::parse;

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

#[test]
fn page_counts_and_parse_outcomes_match_pdfjs() {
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
        .join("pdfjs_pages.mjs");
    let output = Command::new("node")
        .arg(&script)
        .arg(suite.join("corpus"))
        .env("PDFJS_MODULE", &module)
        .output()
        .expect("node runs the PDF.js probe");
    assert!(
        output.status.success(),
        "PDF.js probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("PDF.js probe prints JSON");
    let observed = observed.as_object().expect("a JSON object");

    let mut checked = 0usize;
    for (relative, entry) in observed {
        if KNOWN_DIVERGENCES.contains(&relative.as_str()) {
            continue;
        }
        let path = suite.join("corpus").join(relative);
        let bytes = fs::read(&path).expect("fixture is readable");
        let ours = parse(&bytes);
        let pdfjs_ok = entry["ok"].as_bool().expect("ok is a boolean");
        match (pdfjs_ok, &ours) {
            (true, Ok(document)) => {
                let pdfjs_pages = entry["pages"].as_u64().expect("pages is a number") as usize;
                assert_eq!(
                    document.pages().len(),
                    pdfjs_pages,
                    "{relative}: page count differs from PDF.js"
                );
            }
            (false, Err(_)) => {}
            (true, Err(error)) => {
                panic!("{relative}: PDF.js reads this file; eikogram-pdf: {error}")
            }
            (false, Ok(_)) => {
                panic!("{relative}: PDF.js rejects this file; eikogram-pdf accepted it")
            }
        }
        checked += 1;
    }
    assert!(
        checked >= 20,
        "the corpus unexpectedly shrank: only {checked} fixtures"
    );
}
