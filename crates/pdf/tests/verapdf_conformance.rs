//! The conformance gate: the writer's `write_conforming` output passes
//! the veraPDF 1.30.4 profiles — PDF/A-4 (4, 4e, 4f), PDF/UA-2 (ua2) and
//! WTPDF 1.0 (wt1r, wt1a).
//!
//! Needs a veraPDF Greenfield CLI installation: set `VERAPDF_HOME` to
//! the install directory (the `bin/` jars are the classpath); without it
//! the test skips.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use claricle_pdf::model::{Document, Object, Value};
use claricle_pdf::writer::{self, Conformance, PdfA4Level, WtpdfLevel};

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

fn conformance_for(flavour: &str) -> Conformance {
    match flavour {
        "4" => Conformance {
            pdfa4: Some(PdfA4Level::Basic),
            ..Conformance::default()
        },
        "4e" => Conformance {
            pdfa4: Some(PdfA4Level::Engineering),
            ..Conformance::default()
        },
        "4f" => Conformance {
            pdfa4: Some(PdfA4Level::FileAttachments),
            ..Conformance::default()
        },
        "ua2" => Conformance {
            pdfua2: true,
            ..Conformance::default()
        },
        "wt1r" => Conformance {
            wtpdf: Some(WtpdfLevel::Reuse),
            ..Conformance::default()
        },
        "wt1a" => Conformance {
            wtpdf: Some(WtpdfLevel::Accessibility),
            ..Conformance::default()
        },
        other => panic!("unknown flavour {other}"),
    }
}

#[test]
fn write_conforming_output_passes_the_verapdf_profiles() {
    let Some(home) = std::env::var_os("VERAPDF_HOME").map(PathBuf::from) else {
        eprintln!("skipping: VERAPDF_HOME is not set");
        return;
    };
    let classpath = format!("{}/bin/*", home.display());
    let directory = std::env::temp_dir().join("claricle-pdf-verapdf");
    fs::create_dir_all(&directory).expect("temp directory is writable");

    for flavour in ["4", "4e", "4f", "ua2", "wt1r", "wt1a"] {
        let bytes = writer::write_conforming(&minimal_document(), conformance_for(flavour))
            .expect("write_conforming succeeds");
        let path = directory.join(format!("conformance-{flavour}.pdf"));
        fs::write(&path, &bytes).expect("fixture is writable");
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
            .arg(&path)
            .output()
            .expect("java runs veraPDF");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("PASS") && !stdout.contains("FAIL"),
            "{flavour}: veraPDF did not pass: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
