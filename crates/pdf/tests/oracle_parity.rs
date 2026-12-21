//! Byte-parity of the page model against the pdfrb oracle.
//!
//! The shared pdf-testsuite manifest records the oracle's structural
//! observations (version, xref entry count) which `tests/testsuite.rs`
//! asserts. This test extends the oracle check to the page layer: the page
//! count, inherited /MediaBox and /Rotate, and the exact bytes of each
//! page's decoded /Contents stream were observed with pdfrb 0.8.13
//! (`Pdfrb::Document#pages` → `Page#decoded_content`) and are pinned here.
//! The hash is FNV-1a 64-bit over the content bytes.
//!
//! Parity is byte-for-byte: every fixture page below produces the same
//! content bytes as the Ruby reference implementation.

use std::fs;
use std::path::{Path, PathBuf};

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

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// One page as pdfrb observed it: inherited MediaBox, Rotate, content byte
/// length and FNV-1a 64 hash of the decoded content bytes.
struct PageOracle {
    media_box: [f64; 4],
    rotate: i64,
    bytes: usize,
    fnv: u64,
}

const LETTER: [f64; 4] = [0.0, 0.0, 612.0, 792.0];
const A4: [f64; 4] = [0.0, 0.0, 400.0, 600.0];

fn page(bytes: usize, fnv: u64) -> PageOracle {
    PageOracle {
        media_box: A4,
        rotate: 0,
        bytes,
        fnv,
    }
}

fn fixture_pages(name: &str) -> Vec<PageOracle> {
    match name {
        "annex-h/add-four-text-annotations.pdf" => vec![page(104, 0x4dcda9c23d54a23a)],
        "annex-h/add-three-annotations-and-update-metadata.pdf" => {
            vec![page(119, 0xc9a7198fa315e2bc)]
        }
        "annex-h/delete-two-annotations.pdf" => vec![page(101, 0x093769fdbe58a640)],
        "annex-h/hierarchical-lists.pdf" => vec![page(655, 0xdf653a5fee517340)],
        "annex-h/minimal-pdf-file.pdf" => vec![page(96, 0x945cddf25136667a)],
        "annex-h/modify-text-of-one-annotation.pdf" => vec![page(108, 0xe7bf41a8200f8276)],
        "annex-h/outline-hierarchy.pdf" => vec![
            page(195, 0xf4041b2ecaa684c0),
            page(126, 0x12e419480c93732c),
            page(80, 0x0c5d987681ff1e80),
        ],
        "annex-h/page-tree.pdf" => (0..17).map(|_| page(88, 0x64cc5433bb9988c4)).collect(),
        "annex-h/simple-graphics.pdf" => vec![page(1634, 0x2a6f945854feba7b)],
        "annex-h/simple-text-string.pdf" => vec![page(1619, 0x1ca789733136d5ce)],
        "annex-h/sub-standard-structure-type.pdf" => vec![page(364, 0x933216c9357e4c9a)],
        "annex-h/table-of-contents.pdf" => vec![
            page(1370, 0x5bea116a937a38ca),
            page(152, 0x20e2de5ef6c29772),
            page(155, 0xaaee0b1b8794a068),
        ],
        "synthetic/minimal-classic.pdf" => vec![PageOracle {
            media_box: LETTER,
            rotate: 0,
            bytes: 0,
            fnv: 0xcbf29ce484222325,
        }],
        _ => Vec::new(),
    }
}

#[test]
fn page_observations_match_the_pdfrb_oracle_byte_for_byte() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let corpus = suite.join("corpus");
    let mut checked_pages = 0usize;
    let mut checked_fixtures = 0usize;

    for name in [
        "annex-h/add-four-text-annotations.pdf",
        "annex-h/add-three-annotations-and-update-metadata.pdf",
        "annex-h/delete-two-annotations.pdf",
        "annex-h/hierarchical-lists.pdf",
        "annex-h/minimal-pdf-file.pdf",
        "annex-h/modify-text-of-one-annotation.pdf",
        "annex-h/outline-hierarchy.pdf",
        "annex-h/page-tree.pdf",
        "annex-h/simple-graphics.pdf",
        "annex-h/simple-text-string.pdf",
        "annex-h/sub-standard-structure-type.pdf",
        "annex-h/table-of-contents.pdf",
        "synthetic/minimal-classic.pdf",
    ] {
        let observations = fixture_pages(name);
        assert!(!observations.is_empty(), "{name}");
        let bytes = fs::read(corpus.join(name)).expect("fixture is readable");
        let document = parse(&bytes).expect("fixture parses");
        let pages = document.pages();
        assert_eq!(pages.len(), observations.len(), "{name}: page count");
        for (index, (page, oracle)) in pages.iter().zip(observations.iter()).enumerate() {
            assert_eq!(
                page.media_box(),
                Some(oracle.media_box),
                "{name} page {index}: MediaBox differs from pdfrb"
            );
            assert_eq!(
                page.rotate(),
                oracle.rotate,
                "{name} page {index}: Rotate differs from pdfrb"
            );
            let content = page
                .content_bytes()
                .unwrap_or_else(|error| panic!("{name} page {index}: {error}"));
            assert_eq!(
                content.len(),
                oracle.bytes,
                "{name} page {index}: content byte count differs from pdfrb"
            );
            assert_eq!(
                fnv1a64(&content),
                oracle.fnv,
                "{name} page {index}: content bytes differ from pdfrb"
            );
            checked_pages += 1;
        }
        checked_fixtures += 1;
    }

    assert_eq!(checked_fixtures, 13);
    assert_eq!(checked_pages, 33);
}
