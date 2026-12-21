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

use eikogram_pdf::model::{Document, Object, Value};
use eikogram_pdf::writer::{self, Conformance, PdfA4Level, WtpdfLevel};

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
    let directory = std::env::temp_dir().join("eikogram-pdf-verapdf");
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

fn tagged_sample() -> Document {
    use eikogram_pdf::structure::{artifact, marked_content, StructureElement};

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
        marked_content("FENote", 3, "40 80 200 10 re f"),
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
        .with_child(StructureElement::new("H1").with_mcid(0))
        .with_child(StructureElement::new("P").with_mcid(1).with_ref(6))
        .with_child(
            StructureElement::new("Formula").with_child(
                StructureElement::mathml("math")
                    .with_child(StructureElement::mathml("mrow").with_mcid(2)),
            ),
        )
        .with_child(StructureElement::new("FENote").with_mcid(3).with_ref(2));
    document.set_structure_tree(&root).unwrap();
    document
}

#[test]
fn the_tagged_structure_sample_passes_verapdf_ua2_and_wtpdf() {
    let Some(home) = std::env::var_os("VERAPDF_HOME").map(PathBuf::from) else {
        eprintln!("skipping: VERAPDF_HOME is not set");
        return;
    };
    let classpath = format!("{}/bin/*", home.display());
    let directory = std::env::temp_dir().join("eikogram-pdf-verapdf");
    fs::create_dir_all(&directory).expect("temp directory is writable");

    for flavour in ["ua2", "wt1a", "wt1r"] {
        let bytes = writer::write_conforming(&tagged_sample(), conformance_for(flavour))
            .expect("write_conforming succeeds");
        let path = directory.join(format!("tagged-structure-{flavour}.pdf"));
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
