//! Round-trip: every readable fixture in the shared corpus and in pdfrb's
//! 56 real-world fixtures parses, writes, parses again with the same
//! pages and content, and writing the re-parsed document is byte-identical
//! (the writer is deterministic).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use claricle_pdf::writer::write;
use claricle_pdf::{parse, Document};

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

fn pdfrb_dir() -> Option<PathBuf> {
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

fn content_objects(document: &Document) -> usize {
    document
        .objects
        .values()
        .filter(|object| {
            !matches!(&object.value,
                claricle_pdf::Value::Stream { dict, .. }
                if dict.iter().any(|(key, value)|
                    matches!(key, claricle_pdf::Value::Name(name) if name == b"Type")
                    && matches!(value, claricle_pdf::Value::Name(name) if name == b"XRef")))
        })
        .count()
}

fn round_trip(bytes: &[u8], name: &str) -> Document {
    let document = parse(bytes).unwrap_or_else(|error| panic!("{name}: parse: {error}"));
    let written = write(&document).unwrap_or_else(|error| panic!("{name}: write: {error}"));
    let reparsed = parse(&written).unwrap_or_else(|error| panic!("{name}: re-parse: {error}"));
    assert_eq!(
        reparsed.pages().len(),
        document.pages().len(),
        "{name}: page count changes across the round trip"
    );
    assert_eq!(
        reparsed.version, document.version,
        "{name}: version changes across the round trip"
    );
    for (index, (before, after)) in document
        .pages()
        .iter()
        .zip(reparsed.pages().iter())
        .enumerate()
    {
        match (before.content_bytes(), after.content_bytes()) {
            (Ok(before), Ok(after)) => assert_eq!(
                before, after,
                "{name} page {index}: content changes across the round trip"
            ),
            (Err(_), Err(_)) => {}
            (Ok(_), Err(error)) => {
                panic!("{name} page {index}: content readable before, not after: {error}")
            }
            (Err(_), Ok(_)) => {}
        }
    }
    // The object table keeps its size (a decrypted /Encrypt dictionary is
    // dropped by the plain writer; xref streams are writer-owned).
    let dropped_encrypt = matches!(
        document
            .trailer
            .as_ref()
            .and_then(|trailer| trailer.get(b"Encrypt")),
        Some(claricle_pdf::Value::Reference { .. })
    ) as usize;
    assert_eq!(
        content_objects(&reparsed) + dropped_encrypt,
        content_objects(&document),
        "{name}: object count changes across the round trip"
    );
    let written_again =
        write(&reparsed).unwrap_or_else(|error| panic!("{name}: second write: {error}"));
    assert_eq!(
        written, written_again,
        "{name}: writing the re-parsed document is not byte-identical"
    );
    reparsed
}

#[test]
fn the_shared_corpus_round_trips() {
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
    let mut checked = 0usize;
    for path in corpus_paths(&corpus) {
        let relative = path
            .strip_prefix(&corpus)
            .expect("corpus path")
            .to_string_lossy()
            .replace('\\', "/");
        let entry = &manifest["corpus"][&relative];
        if entry["status"].as_str() != Some("ok") {
            continue;
        }
        let bytes = fs::read(&path).expect("fixture is readable");
        round_trip(&bytes, &relative);
        checked += 1;
    }
    assert!(checked >= 25, "the corpus unexpectedly shrank: {checked}");
}

#[test]
fn the_pdfrb_fixtures_round_trip() {
    let Some(dir) = pdfrb_dir() else {
        eprintln!("skipping: no pdfrb fixture checkout next to this repo");
        return;
    };
    let oracle: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/pdfrb56.json"))
            .expect("fixture oracle is valid JSON");
    for name in oracle.keys() {
        let bytes =
            fs::read(dir.join(name)).unwrap_or_else(|_| panic!("{name}: fixture is readable"));
        round_trip(&bytes, name);
    }
}
