//! Acceptance for the AES-256 writer (s7.6.4): PDF.js opens a file
//! written with [`eikogram_pdf::writer::write_encrypted`] with the user
//! or owner password and rejects a wrong or missing one.
//!
//! Needs `node` and a pdfjs-dist checkout — set `PDFJS_MODULE` to its
//! `legacy/build/pdf.mjs`; without it the test skips.

use std::process::Command;

use eikogram_pdf::writer::write_encrypted;
use eikogram_pdf::{Document, EncryptionOptions, Object, Value};

fn document() -> Document {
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
        ]),
        3,
        0,
    ));
    document.trailer = Some(Value::Dictionary(vec![(
        Value::name(b"Root"),
        Value::Reference { oid: 1, gen: 0 },
    )]));
    document
}

fn probe(
    script: &std::path::Path,
    path: &std::path::Path,
    password: &str,
    module: &std::ffi::OsStr,
) -> serde_json::Value {
    let output = Command::new("node")
        .arg(script)
        .arg(path)
        .arg(password)
        .env("PDFJS_MODULE", module)
        .output()
        .expect("node runs the PDF.js unlock probe");
    assert!(
        output.status.success(),
        "PDF.js probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("PDF.js probe prints JSON")
}

#[test]
fn pdfjs_opens_our_aes256_output_with_the_user_or_owner_password() {
    let Some(module) = std::env::var_os("PDFJS_MODULE") else {
        eprintln!("skipping: PDFJS_MODULE is not set");
        return;
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
        .join("pdfjs_unlock.mjs");
    let path =
        std::env::temp_dir().join(format!("eikogram-pdf-encrypted-{}.pdf", std::process::id()));
    let options = EncryptionOptions {
        user_password: b"secret".to_vec(),
        owner_password: b"owner".to_vec(),
        ..EncryptionOptions::default()
    };
    std::fs::write(&path, write_encrypted(&document(), &options).unwrap()).unwrap();

    let with_user = probe(&script, &path, "secret", &module);
    assert_eq!(with_user["ok"], true, "user password: {with_user}");
    assert_eq!(with_user["pages"], 1);

    let with_owner = probe(&script, &path, "owner", &module);
    assert_eq!(with_owner["ok"], true, "owner password: {with_owner}");
    assert_eq!(with_owner["pages"], 1);

    let wrong = probe(&script, &path, "wrong", &module);
    assert_eq!(wrong["ok"], false);
    assert!(wrong["error"]
        .as_str()
        .unwrap()
        .contains("PasswordException"));

    let missing = probe(&script, &path, "", &module);
    assert_eq!(missing["ok"], false);
    assert!(missing["error"]
        .as_str()
        .unwrap()
        .contains("PasswordException"));

    std::fs::remove_file(&path).ok();
}
