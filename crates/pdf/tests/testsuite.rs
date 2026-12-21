//! Conformance against the shared corpus when the pdf-testsuite checkout
//! is present: every fixture parses without panicking, and the results
//! match the pdfrb oracle's manifest — version, xref entry count, and the
//! error/no-error outcome.

use std::fs;
use std::path::{Path, PathBuf};

use eikogram_pdf::{parse, Value};

fn suite_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PDF_TESTSUITE") {
        return Some(PathBuf::from(path));
    }
    // A checkout next to this repo (local workspace sibling) or inside it
    // (the CI checkout path) both work: walk the ancestors.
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

fn corpus_paths(corpus: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut stack = vec![corpus.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("corpus directory is readable") {
            let path = entry.expect("corpus entry is readable").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "pdf") {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

fn walk_trailer_pages(document: &eikogram_pdf::Document) -> Option<i64> {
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
fn the_shared_corpus_matches_the_pdfrb_oracle() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(suite.join("expectations").join("manifest.json"))
            .expect("manifest is readable"),
    )
    .expect("manifest is valid JSON");
    let corpus = suite.join("corpus");

    let mut checked = 0;
    for path in corpus_paths(&corpus) {
        let relative = path
            .strip_prefix(&corpus)
            .expect("corpus path")
            .to_string_lossy()
            .replace('\\', "/");
        let Some(entry) = manifest["corpus"].get(&relative) else {
            panic!("{relative}: missing from the manifest");
        };
        let bytes = fs::read(&path).expect("fixture is readable");
        let result = parse(&bytes);
        checked += 1;

        let status = entry["status"].as_str().expect("manifest status");
        match (status, result) {
            ("error", Err(_)) => {}
            ("error", Ok(_)) => {
                panic!("{relative}: the oracle rejects this input; eikogram-pdf-rs accepted it")
            }
            ("ok", Err(error)) => {
                panic!(
                    "{relative}: the oracle reads this file; eikogram-pdf-rs failed with {error}"
                )
            }
            ("ok", Ok(document)) => {
                let expected_version = entry["version"].as_str();
                let actual_version = document.version.as_deref();
                assert_eq!(
                    actual_version, expected_version,
                    "{relative}: header version differs from the oracle"
                );
                let expected_entries = entry["xref_entries"].as_i64();
                let actual_entries = document
                    .xref
                    .as_ref()
                    .map(|section| section.entries.len() as i64)
                    .unwrap_or(0);
                assert_eq!(
                    Some(actual_entries),
                    expected_entries,
                    "{relative}: xref entry count differs from the oracle"
                );
                // Page counts are asserted where both sides can see them.
                if let Some(expected_pages) = entry["pages"].as_i64() {
                    let actual_pages = walk_trailer_pages(&document);
                    assert_eq!(
                        actual_pages,
                        Some(expected_pages),
                        "{relative}: page count differs from the oracle"
                    );
                }
            }
            (other, _) => panic!("{relative}: unknown oracle status {other}"),
        }
    }
    assert!(
        checked >= 20,
        "the corpus unexpectedly shrank: only {checked} fixtures"
    );
}
