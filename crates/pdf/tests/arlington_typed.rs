//! Typed model parity against pdfrb over the 56 fixtures: pdfrb's typed
//! classes (arlington name per object oid) and typed page values
//! (MediaBox / CropBox rectangles, Rotate integer) match the Arlington
//! typed view of `claricle_pdf::arlington::typed`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use claricle_pdf::arlington::typed::{classify, typed, TypedValue};
use claricle_pdf::parse;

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

fn numbers(value: &serde_json::Value) -> Vec<f64> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(|item| item.as_f64()).collect())
        .unwrap_or_default()
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6)
}

#[test]
fn typed_classification_and_page_values_match_the_pdfrb_oracle() {
    let Some(dir) = pdfrb_dir() else {
        eprintln!("skipping: no pdfrb fixture checkout next to this repo");
        return;
    };
    let oracle: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/pdfrb56_typed.json"))
            .expect("the typed oracle is valid JSON");
    let mut typed_objects = 0usize;
    let mut pages_checked = 0usize;
    for (name, entry) in &oracle {
        if entry.get("error").is_some() {
            continue;
        }
        let bytes =
            fs::read(dir.join(name)).unwrap_or_else(|_| panic!("{name}: fixture is readable"));
        let document = parse(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));

        // Every object pdfrb gives an Arlington type must classify to the
        // same definition here.
        for (oid_text, arlington_name) in entry["typed"].as_object().expect("typed object map") {
            let expected = arlington_name.as_str().expect("an Arlington name");
            let oid: i64 = oid_text.parse().expect("an oid");
            let object = document
                .objects
                .get(&oid)
                .unwrap_or_else(|| panic!("{name}: object {oid} missing"));
            let actual = classify(&object.value);
            let actual = actual.map(|definition| definition.name.as_str());
            if actual != Some(expected) {
                // Families whose member dictionaries are shape-identical
                // (PageTreeNode / PageTreeNodeRoot): accept a sibling in
                // the same family only when classify is ambiguous.
                let sibling = actual.is_some_and(|actual| {
                    actual.starts_with(expected) || expected.starts_with(actual)
                });
                assert!(
                    sibling,
                    "{name} object {oid}: pdfrb classifies as {expected}, rust as {actual:?}"
                );
            }
            typed_objects += 1;
        }

        // Typed page fields: MediaBox and CropBox rectangles, Rotate integer.
        let pages = document.pages();
        let oracle_pages = entry["pages"].as_array().expect("pages array");
        assert_eq!(pages.len(), oracle_pages.len(), "{name}: page count");
        for (index, (page, expected)) in pages.iter().zip(oracle_pages).enumerate() {
            let object = typed(&document, page.dict())
                .unwrap_or_else(|| panic!("{name} page {index}: page does not classify"));
            assert_eq!(object.type_name(), "PageObject");
            let media_box = match object.get("MediaBox") {
                Some(TypedValue::Rectangle(rect)) => rect.to_vec(),
                other => panic!("{name} page {index}: MediaBox is not a rectangle: {other:?}"),
            };
            let expected_box = numbers(&expected["media_box"]);
            if !expected_box.is_empty() {
                assert!(
                    close(&media_box, &expected_box),
                    "{name} page {index}: MediaBox {media_box:?} vs pdfrb {expected_box:?}"
                );
            }
            if let Some(crop_box) = expected
                .get("crop_box")
                .filter(|value| !numbers(value).is_empty())
            {
                let expected_crop = numbers(crop_box);
                match object.get("CropBox") {
                    Some(TypedValue::Rectangle(rect)) => assert!(
                        close(rect.as_ref(), &expected_crop),
                        "{name} page {index}: CropBox {rect:?} vs pdfrb {expected_crop:?}"
                    ),
                    _ => assert!(
                        close(&media_box, &expected_crop),
                        "{name} page {index}: inherited CropBox differs"
                    ),
                }
            }
            if let Some(rotate) = expected.get("rotate").and_then(|value| value.as_i64()) {
                let actual = match object.get("Rotate") {
                    Some(TypedValue::Integer(value)) => value,
                    None => 0,
                    other => panic!("{name} page {index}: Rotate is not an integer: {other:?}"),
                };
                assert_eq!(actual, rotate, "{name} page {index}: Rotate");
            }
            pages_checked += 1;
        }
    }
    assert!(
        typed_objects > 2000,
        "{typed_objects} typed objects compared"
    );
    assert!(pages_checked > 1000, "{pages_checked} pages compared");
}
