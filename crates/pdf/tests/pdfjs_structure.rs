//! Acceptance for the tagged structure writer (s14.7): PDF.js walks the
//! structure tree back — roles, nesting, marked-content children and
//! alternate text.
//!
//! Needs `node` and a pdfjs-dist checkout — set `PDFJS_MODULE` to its
//! `legacy/build/pdf.mjs`; without it the test skips.

use std::process::Command;

use eikogram_pdf::structure::{artifact, marked_content, StructureElement};
use eikogram_pdf::writer::write;
use eikogram_pdf::{Document, Object, Value};

fn tagged_document() -> Document {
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
                Value::Array(vec![Value::Reference { oid: 3, gen: 0 }]),
            ),
            (Value::name(b"Count"), Value::Integer(1)),
        ]),
        2,
        0,
    ));
    document.insert(Object::indirect(
        Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"Page")),
            (Value::name(b"Parent"), Value::Reference { oid: 2, gen: 0 }),
            (
                Value::name(b"MediaBox"),
                Value::Array(vec![
                    Value::Integer(0),
                    Value::Integer(0),
                    Value::Integer(612),
                    Value::Integer(792),
                ]),
            ),
            (Value::name(b"Resources"), Value::Dictionary(vec![])),
            (
                Value::name(b"Contents"),
                Value::Reference { oid: 4, gen: 0 },
            ),
        ]),
        3,
        0,
    ));
    let content = [
        marked_content("H1", 0, "40 700 200 20 re f"),
        marked_content("P", 1, "40 660 300 20 re f"),
        marked_content("Formula", 2, "40 620 80 20 re f"),
        artifact("40 40 500 1 re f"),
    ]
    .concat();
    document.insert(Object::indirect(
        Value::Stream {
            dict: Vec::new(),
            bytes: content.into_bytes(),
        },
        4,
        0,
    ));
    document.trailer = Some(Value::Dictionary(vec![(
        Value::name(b"Root"),
        Value::Reference { oid: 1, gen: 0 },
    )]));

    let root = StructureElement::new("Document")
        .with_page(0)
        .with_child(
            StructureElement::new("H1")
                .with_mcid(0)
                .with_alt("The heading"),
        )
        .with_child(StructureElement::new("P").with_mcid(1))
        .with_child(
            StructureElement::new("Formula").with_child(
                StructureElement::mathml("math")
                    .with_child(StructureElement::mathml("mrow").with_mcid(2)),
            ),
        );
    document.set_structure_tree(&root).unwrap();
    document
}

fn roles(node: &serde_json::Value) -> Vec<String> {
    let mut out = vec![node["role"].as_str().unwrap_or_default().to_string()];
    if let Some(children) = node["children"].as_array() {
        for child in children {
            if child.get("role").is_some() {
                out.extend(roles(child));
            }
        }
    }
    out
}

#[test]
fn pdfjs_walks_the_structure_tree_back() {
    let Some(module) = std::env::var_os("PDFJS_MODULE") else {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
        .join("pdfjs_structure.mjs");
    let path =
        std::env::temp_dir().join(format!("eikogram-pdf-structure-{}.pdf", std::process::id()));
    std::fs::write(&path, write(&tagged_document()).unwrap()).unwrap();
    let output = Command::new("node")
        .arg(&script)
        .arg(&path)
        .env("PDFJS_MODULE", &module)
        .output()
        .expect("node runs the PDF.js structure probe");
    std::fs::remove_file(&path).ok();
    assert!(
        output.status.success(),
        "PDF.js probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("PDF.js probe prints JSON");

    let page_tree = &observed["pages"][0];
    assert_eq!(page_tree["role"], "Root");
    let document_node = &page_tree["children"][0];
    assert_eq!(document_node["role"], "Document");
    // The heading carries its /Alt.
    let heading = &document_node["children"][0];
    assert_eq!(heading["role"], "H1");
    assert_eq!(heading["alt"], "The heading");
    // Its marked content is a content child (p<page obj id>_mc0).
    let content_child = &heading["children"][0];
    assert_eq!(content_child["type"], "content");
    assert!(content_child["id"].as_str().unwrap().ends_with("_mc0"));

    // The Formula nests the MathML namespace roles.
    let formula = &document_node["children"][2];
    assert_eq!(formula["role"], "Formula");
    assert_eq!(formula["children"][0]["role"], "math");
    assert_eq!(formula["children"][0]["children"][0]["role"], "mrow");

    let all_roles = roles(page_tree);
    for role in ["Document", "H1", "P", "Formula", "math", "mrow"] {
        assert!(all_roles.iter().any(|r| r == role), "missing role {role}");
    }
}
