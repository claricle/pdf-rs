//! veraPDF parse smoke: our writer's output is parsed by veraPDF (a
//! verdict, never "could not be parsed"), a conforming file passes, and a
//! corrupt file is rejected as unparsable.
//!
//! Needs a veraPDF Greenfield CLI installation: set `VERAPDF_HOME` to
//! the install directory (the `bin/` jars are the classpath); without it
//! the test skips.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eikogram_pdf::model::{Document, Object, Value};
use eikogram_pdf::writer;

fn minimal_document() -> Document {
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

/// Run veraPDF and return its combined output.
fn verapdf(home: &Path, flavour: &str, path: &Path) -> String {
    let classpath = format!("{}/bin/*", home.display());
    let output = Command::new("java")
        .arg("-Djava.awt.headless=true")
        .arg("-classpath")
        .arg(&classpath)
        .arg("-Dfile.encoding=UTF8")
        .arg("--add-exports=java.base/sun.security.pkcs=ALL-UNNAMED")
        .arg("org.verapdf.apps.GreenfieldCliWrapper")
        .arg("-f")
        .arg(flavour)
        .arg("--format")
        .arg("text")
        .arg(path)
        .output()
        .expect("java runs veraPDF");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn verapdf_parses_the_writers_output_and_rejects_a_corrupt_file() {
    let Some(home) = std::env::var_os("VERAPDF_HOME").map(PathBuf::from) else {
        eprintln!("skipping: VERAPDF_HOME is not set");
        return;
    };
    let directory = std::env::temp_dir().join("eikogram-pdf-verapdf-parse");
    fs::create_dir_all(&directory).expect("temp directory is writable");

    // A conforming PDF/UA-2 file passes.
    let conforming = writer::write_pdfua2(&minimal_document()).unwrap();
    let path = directory.join("parse-ua2.pdf");
    fs::write(&path, &conforming).unwrap();
    let text = verapdf(&home, "ua2", &path);
    assert!(
        text.contains("PASS") && !text.contains("FAIL"),
        "a conforming file must pass: {text}"
    );

    // The plain writer output is parsed: a verdict, not a parse error.
    let plain = writer::write(&minimal_document()).unwrap();
    let path = directory.join("parse-plain.pdf");
    fs::write(&path, &plain).unwrap();
    let text = verapdf(&home, "4", &path);
    assert!(
        !text.contains("could not be parsed"),
        "the plain writer output must parse: {text}"
    );

    // A truncated file is rejected as unparsable.
    let path = directory.join("parse-corrupt.pdf");
    fs::write(&path, &conforming[..conforming.len() / 2]).unwrap();
    let text = verapdf(&home, "ua2", &path);
    assert!(
        text.contains("could not be parsed"),
        "a corrupt file must be rejected as unparsable: {text}"
    );
}
