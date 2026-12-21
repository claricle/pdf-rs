//! Acceptance for the navigation writer (s12.3/s12.5): PDF.js reads the
//! link annotations, the outline tree and the named destinations back
//! from a document written by [`eikogram_pdf::writer::write`].
//!
//! Needs `node` and a pdfjs-dist checkout — set `PDFJS_MODULE` to its
//! `legacy/build/pdf.mjs`; without it the test skips.

use std::process::Command;

use eikogram_pdf::navigation::{
    Destination, LinkAnnotation, LinkTarget, OutlineItem, PageLabelRange, PageLabelStyle,
};
use eikogram_pdf::writer::write;
use eikogram_pdf::{Document, Object, Value};

fn two_page_document() -> Document {
    let mut document = Document::default();
    document.insert(Object::indirect(
        Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"Catalog")),
            (Value::name(b"Pages"), Value::Reference { oid: 2, gen: 0 }),
        ]),
        1,
        0,
    ));
    document.insert(Object::indirect(
        Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"Pages")),
            (
                Value::name(b"Kids"),
                Value::Array(vec![
                    Value::Reference { oid: 3, gen: 0 },
                    Value::Reference { oid: 4, gen: 0 },
                ]),
            ),
            (Value::name(b"Count"), Value::Integer(2)),
        ]),
        2,
        0,
    ));
    for oid in [3, 4] {
        document.insert(Object::indirect(
            Value::Dictionary(vec![
                (Value::name(b"Type"), Value::name(b"Page")),
                (Value::name(b"Parent"), Value::Reference { oid: 2, gen: 0 }),
                (
                    Value::name(b"MediaBox"),
                    Value::Array(vec![
                        Value::Integer(0),
                        Value::Integer(0),
                        Value::Integer(600),
                        Value::Integer(800),
                    ]),
                ),
            ]),
            oid,
            0,
        ));
    }
    document.trailer = Some(Value::Dictionary(vec![(
        Value::name(b"Root"),
        Value::Reference { oid: 1, gen: 0 },
    )]));
    document
}

fn navigation_document() -> Document {
    let mut document = two_page_document();
    document
        .set_named_destinations(&[("chapter-one".to_string(), Destination::page(0))])
        .unwrap();
    document
        .set_page_labels(&[PageLabelRange::new(0, PageLabelStyle::Decimal)])
        .unwrap();
    document
        .add_link_annotation(
            0,
            &LinkAnnotation::new(
                [50.0, 700.0, 200.0, 720.0],
                LinkTarget::Uri("https://example.org/".into()),
            )
            .with_contents("Example link"),
        )
        .unwrap();
    document
        .add_link_annotation(
            0,
            &LinkAnnotation::new(
                [50.0, 650.0, 200.0, 670.0],
                LinkTarget::Destination(Destination::xyz(1, None, Some(780.0), None)),
            ),
        )
        .unwrap();
    document
        .add_link_annotation(
            1,
            &LinkAnnotation::new(
                [50.0, 700.0, 200.0, 720.0],
                LinkTarget::NamedDestination(b"chapter-one".to_vec()),
            ),
        )
        .unwrap();
    document
        .set_outline(&[
            OutlineItem::new("Chapter 1")
                .with_target(LinkTarget::Destination(Destination::page(0)))
                .with_child(
                    OutlineItem::new("Section 1.1").with_target(LinkTarget::Destination(
                        Destination::xyz(0, None, Some(700.0), None),
                    )),
                ),
            OutlineItem::new("Chapter 2")
                .with_target(LinkTarget::Destination(Destination::page(1))),
        ])
        .unwrap();
    document
}

#[test]
fn pdfjs_reads_links_outlines_and_named_destinations() {
    let Some(module) = std::env::var_os("PDFJS_MODULE") else {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
        .join("pdfjs_navigation.mjs");
    let path = std::env::temp_dir().join(format!(
        "eikogram-pdf-navigation-{}.pdf",
        std::process::id()
    ));
    std::fs::write(&path, write(&navigation_document()).unwrap()).unwrap();
    let output = Command::new("node")
        .arg(&script)
        .arg(&path)
        .env("PDFJS_MODULE", &module)
        .output()
        .expect("node runs the PDF.js navigation probe");
    std::fs::remove_file(&path).ok();
    assert!(
        output.status.success(),
        "PDF.js probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("PDF.js probe prints JSON");

    assert_eq!(observed["numPages"], 2);

    let page_one = &observed["annotations"][0];
    let page_two = &observed["annotations"][1];
    assert_eq!(page_one.as_array().map(Vec::len), Some(2));
    assert_eq!(page_two.as_array().map(Vec::len), Some(1));
    assert_eq!(page_one[0]["subtype"], "Link");
    assert_eq!(page_one[0]["url"], "https://example.org/");
    assert!(page_one[1]["dest"].is_array());
    assert_eq!(page_two[0]["dest"], "chapter-one");

    let outline = observed["outline"].as_array().expect("outline is an array");
    assert_eq!(outline.len(), 2);
    assert_eq!(outline[0]["title"], "Chapter 1");
    let items = outline[0]["items"].as_array().expect("children");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "Section 1.1");
    assert_eq!(outline[1]["title"], "Chapter 2");

    let names: Vec<&str> = observed["destinationNames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["chapter-one"]);

    let labels: Vec<&str> = observed["pageLabels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| label.as_str().unwrap())
        .collect();
    assert_eq!(labels, vec!["1", "2"]);
}
