//! Writer acceptance for #17: incremental updates (s7.5.6) and the
//! linearized layout (Annex F).

use claricle_pdf::writer::{write, write_incremental, write_linearized};
use claricle_pdf::{parse, Document, Object, Value};

fn three_page_document() -> Document {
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
                    Value::Reference { oid: 5, gen: 0 },
                ]),
            ),
            (Value::name(b"Count"), Value::Integer(3)),
        ]),
        2,
        0,
    ));
    for (index, page_oid) in [3i64, 4, 5].into_iter().enumerate() {
        let contents_oid = 6 + index as i64;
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
                (
                    Value::name(b"Contents"),
                    Value::Reference {
                        oid: contents_oid,
                        gen: 0,
                    },
                ),
            ]),
            page_oid,
            0,
        ));
        document.insert(Object::indirect(
            Value::Stream {
                dict: Vec::new(),
                bytes: format!("{} 0 0 1 0 0 cm", index + 1).into_bytes(),
            },
            contents_oid,
            0,
        ));
    }
    document.trailer = Some(Value::Dictionary(vec![(
        Value::name(b"Root"),
        Value::Reference { oid: 1, gen: 0 },
    )]));
    document
}

#[test]
fn an_incremental_update_appends_the_changed_objects_and_reparses() {
    let original = write(&three_page_document()).unwrap();
    let mut updated = parse(&original).unwrap();
    // Change the catalog: add /Lang.
    let catalog = &mut updated.objects.get_mut(&1).unwrap().value;
    let Value::Dictionary(entries) = catalog else {
        panic!("catalog is not a dictionary");
    };
    entries.push((Value::name(b"Lang"), Value::string(b"en-US")));

    let bytes = write_incremental(&original, &updated).unwrap();
    assert!(bytes.starts_with(&original), "the original bytes are kept");
    assert!(
        bytes.len() - original.len() < 1024,
        "only the changed object is appended ({} new bytes)",
        bytes.len() - original.len()
    );
    assert!(bytes.windows(5).any(|window| window == b"/Prev"));

    let reparsed = parse(&bytes).unwrap();
    assert_eq!(reparsed.pages().len(), 3);
    assert_eq!(
        reparsed
            .catalog()
            .unwrap()
            .get(b"Lang")
            .and_then(Value::as_bytes),
        Some(b"en-US".as_slice())
    );
    assert_eq!(
        reparsed.pages()[2].content_bytes().unwrap(),
        b"3 0 0 1 0 0 cm".to_vec()
    );
}

#[test]
fn an_incremental_update_without_changes_still_reparses() {
    let original = write(&three_page_document()).unwrap();
    let unchanged = parse(&original).unwrap();
    let bytes = write_incremental(&original, &unchanged).unwrap();
    let reparsed = parse(&bytes).unwrap();
    assert_eq!(reparsed.pages().len(), 3);
}

#[test]
fn linearized_output_declares_and_matches_its_layout() {
    let document = three_page_document();
    let first_page_oid = document.pages()[0].oid().unwrap();
    let bytes = write_linearized(&document).unwrap();

    let reparsed = parse(&bytes).unwrap();
    assert_eq!(reparsed.pages().len(), 3);
    assert_eq!(
        reparsed.pages()[0].content_bytes().unwrap(),
        b"1 0 0 1 0 0 cm".to_vec()
    );
    assert_eq!(
        reparsed.pages()[2].content_bytes().unwrap(),
        b"3 0 0 1 0 0 cm".to_vec()
    );

    let linearization = reparsed
        .linearization
        .as_ref()
        .expect("the linearization dictionary is the first object");
    assert_eq!(linearization.file_length, Some(bytes.len() as i64));
    assert_eq!(linearization.page_count, Some(3));
    assert_eq!(linearization.first_page_offset, Some(first_page_oid));
    let (hint_offset, hint_length) = linearization.primary_hint.unwrap();
    assert!(hint_offset > 0);
    assert!(hint_offset as usize + hint_length as usize <= bytes.len());
    let first_page_end = linearization.first_page_end.unwrap() as usize;
    assert!(first_page_end <= bytes.len());
    assert!(linearization.hint_stream_offset.unwrap() > 0);

    // startxref points at the first-page cross-reference stream, whose
    // /Prev points at the main one (Annex F Part 11).
    let text = String::from_utf8_lossy(&bytes);
    let startxref_at = text.rfind("startxref").unwrap();
    let startxref: usize = text[startxref_at + "startxref".len()..]
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // oids 1..=8 exist; hint=9, lin=10, first-page xref=11, main xref=12.
    assert!(bytes[startxref..].starts_with(b"11 0 obj"));
    assert!(
        bytes[startxref..].starts_with(b"11 0 obj")
            && text[startxref..startxref + 400].contains("/XRef")
    );
    // The linearization dictionary is the first indirect object.
    let first_obj = text.find(" 0 obj").unwrap();
    assert!(first_obj < 1024);
}
