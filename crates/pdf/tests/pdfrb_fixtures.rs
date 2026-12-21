//! Acceptance for the xref-stream / object-stream reader: the 56
//! real-world fixtures in pdfrb's `spec/fixtures/pdfs` parse and report
//! the same page count and page sizes as the pdfrb oracle.
//!
//! The expectations in `fixtures/pdfrb56.json` (page counts) and
//! `fixtures/pdfrb56_boxes.json` (per-page MediaBox) were observed with
//! pdfrb 0.8.13 (the oracle) on 2026-12-19 (`Document#pages` count and
//! `Page#media_box`). The fixtures themselves live in the pdfrb checkout;
//! the test skips when that checkout is not present (`PDFRB_FIXTURES`
//! overrides the path).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use eikogram_pdf::{parse, Value};

fn fixture_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PDFRB_FIXTURES") {
        return Some(PathBuf::from(path));
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find_map(|dir| {
            let candidate = dir.join("pdfrb").join("spec").join("fixtures").join("pdfs");
            candidate
                .join("oiml-r138-e07.pdf")
                .exists()
                .then_some(candidate)
        })
}

fn trailer_page_count(document: &eikogram_pdf::Document) -> Option<i64> {
    let root = document.trailer.as_ref()?.get(b"Root")?;
    let Value::Reference { oid, .. } = root else {
        return None;
    };
    let catalog = document.object(*oid, 0)?;
    let pages = catalog.value.get(b"Pages")?;
    let Value::Reference { oid, .. } = pages else {
        return None;
    };
    let pages = document.object(*oid, 0)?;
    match pages.value.get(b"Count")? {
        Value::Integer(count) => Some(*count),
        _ => None,
    }
}

#[test]
fn the_pdfrb_fixture_corpus_parses_with_the_oracle_page_counts() {
    let Some(dir) = fixture_dir() else {
        eprintln!("skipping: no pdfrb fixture checkout next to this repo");
        return;
    };
    let oracle: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/pdfrb56.json"))
            .expect("fixture oracle is valid JSON");
    let mut checked = 0usize;
    for (name, entry) in &oracle {
        let path = dir.join(name);
        let bytes = fs::read(&path).unwrap_or_else(|_| panic!("{name}: fixture is readable"));
        let document = parse(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        let expected = entry["pages"].as_i64().expect("oracle page count");
        assert_eq!(
            trailer_page_count(&document),
            Some(expected),
            "{name}: page count differs from the pdfrb oracle"
        );
        checked += 1;
    }
    assert_eq!(checked, 56, "the oracle holds 56 fixtures");
}

#[test]
fn the_pdfrb_fixture_page_sizes_match_the_oracle() {
    let Some(dir) = fixture_dir() else {
        eprintln!("skipping: no pdfrb fixture checkout next to this repo");
        return;
    };
    let oracle: BTreeMap<String, Vec<Vec<f64>>> =
        serde_json::from_str(include_str!("fixtures/pdfrb56_boxes.json"))
            .expect("the page-size oracle is valid JSON");
    let mut checked = 0usize;
    let mut pages_checked = 0usize;
    for (name, boxes) in &oracle {
        let bytes =
            fs::read(dir.join(name)).unwrap_or_else(|_| panic!("{name}: fixture is readable"));
        let document = parse(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        let pages = document.pages();
        assert_eq!(pages.len(), boxes.len(), "{name}: page count");
        for (index, (page, expected)) in pages.iter().zip(boxes.iter()).enumerate() {
            let Some(actual) = page.media_box() else {
                assert!(
                    expected.is_empty(),
                    "{name} page {index}: oracle reports {expected:?}, eikogram-pdf-rs has no MediaBox"
                );
                continue;
            };
            assert_eq!(
                actual.len(),
                expected.len(),
                "{name} page {index}: MediaBox arity"
            );
            for (actual, expected) in actual.iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "{name} page {index}: MediaBox {actual:?} vs oracle {expected:?}"
                );
            }
            pages_checked += 1;
        }
        checked += 1;
    }
    assert_eq!(checked, 56, "the oracle holds 56 fixtures");
    assert_eq!(pages_checked, 1398, "the oracle holds 1398 pages");
}
