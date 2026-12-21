//! Operator-stream parity against pdfrb's `Content::Parser` over the
//! shared corpus: per page the operator histogram must match the oracle
//! (`fixtures/pdfrb_corpus_ops.json`, observed with pdfrb 0.8.13 on
//! 2026-12-19 via `page.decoded_content` + `Content::Parser`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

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

#[test]
fn page_operator_histograms_match_the_pdfrb_oracle() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let oracle: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/pdfrb_corpus_ops.json"))
            .expect("the operator oracle is valid JSON");
    let mut compared = 0usize;
    let mut pages = 0usize;
    for (relative, entry) in &oracle {
        // Non-array entries are files the oracle could not open
        // (encrypted, malformed, known divergence).
        let Some(histograms) = entry.as_array() else {
            continue;
        };
        let bytes = fs::read(suite.join("corpus").join(relative)).expect("fixture is readable");
        let document = parse(&bytes).unwrap_or_else(|error| panic!("{relative}: {error}"));
        let document_pages = document.pages();
        assert_eq!(
            document_pages.len(),
            histograms.len(),
            "{relative}: page count differs from the oracle"
        );
        for (index, (page, expected)) in document_pages.iter().zip(histograms).enumerate() {
            let expected: BTreeMap<String, i64> = expected
                .as_object()
                .expect("a histogram object")
                .iter()
                .map(|(name, count)| (name.clone(), count.as_i64().expect("a count")))
                .collect();
            let content = page
                .content_bytes()
                .unwrap_or_else(|error| panic!("{relative} page {index}: {error}"));
            let items =
                parse_content(&content).unwrap_or_else(|error| panic!("{relative}: {error}"));
            let mut actual: BTreeMap<String, i64> = BTreeMap::new();
            for item in &items {
                let name = match item {
                    ContentItem::Operator(operation) => {
                        String::from_utf8_lossy(&operation.operator).into_owned()
                    }
                    ContentItem::InlineImage(_) => "BI".to_string(),
                };
                *actual.entry(name).or_default() += 1;
            }
            assert_eq!(
                actual, expected,
                "{relative} page {index}: operator histogram differs from pdfrb"
            );
            pages += 1;
        }
        compared += 1;
    }
    assert!(
        compared >= 20,
        "the oracle unexpectedly shrank: only {compared} fixtures compared"
    );
    eprintln!("compared {compared} fixtures, {pages} pages");
}
