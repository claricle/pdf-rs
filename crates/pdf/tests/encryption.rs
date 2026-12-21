//! The standard security handler read path (s7.6.3): the four mutool
//! fixtures (rc4-40, rc4-128, aes-128, aes-256 — revisions 2, 3, 4 and 6)
//! decrypt with the user or owner password and yield the same page
//! content as the plaintext source.

use std::fs;

use eikogram_pdf::{parse, parse_with_password, Error};

fn fixture(name: &str) -> Vec<u8> {
    fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap_or_else(|_| panic!("fixture {name} is readable"))
}

const ENCRYPTED: [&str; 4] = [
    "encrypted-rc4-40.pdf",
    "encrypted-rc4-128.pdf",
    "encrypted-aes-128.pdf",
    "encrypted-aes-256.pdf",
];

#[test]
fn encrypted_fixtures_decrypt_with_the_user_password() {
    let source = parse(&fixture("encrypted-source.pdf")).unwrap();
    let expected: Vec<Vec<u8>> = source
        .pages()
        .iter()
        .map(|page| page.content_bytes().unwrap())
        .collect();
    assert!(!expected.is_empty());
    assert!(expected.iter().any(|content| !content.is_empty()));

    for name in ENCRYPTED {
        let document = parse_with_password(&fixture(name), b"user")
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let pages = document.pages();
        assert_eq!(pages.len(), expected.len(), "{name}: page count");
        for (index, (page, expected)) in pages.iter().zip(expected.iter()).enumerate() {
            let mut content = page
                .content_bytes()
                .unwrap_or_else(|error| panic!("{name} page {index}: {error}"));
            // mutool clean may normalise the trailing newline of the stream.
            let mut expected = expected.clone();
            while content
                .last()
                .is_some_and(|byte| byte.is_ascii_whitespace())
            {
                content.pop();
            }
            while expected
                .last()
                .is_some_and(|byte| byte.is_ascii_whitespace())
            {
                expected.pop();
            }
            assert_eq!(content, expected, "{name} page {index}: decrypted content");
        }
    }
}

#[test]
fn the_owner_password_also_decrypts() {
    for name in ENCRYPTED {
        let document = parse_with_password(&fixture(name), b"owner")
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(document.pages().len(), 1, "{name}");
    }
}

#[test]
fn a_missing_or_wrong_password_is_a_typed_encryption_error() {
    for name in ENCRYPTED {
        let bytes = fixture(name);
        assert!(
            matches!(parse(&bytes), Err(Error::Encryption { .. })),
            "{name}: no password"
        );
        assert!(
            matches!(
                parse_with_password(&bytes, b"wrong"),
                Err(Error::Encryption { .. })
            ),
            "{name}: wrong password"
        );
    }
}
