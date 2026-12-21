//! Writer acceptance for #15: a document written with
//! [`eikogram_pdf::writer::write_encrypted`] uses the standard security
//! handler V 5 R 6 (AES-256, s7.6.4) and re-decodes with the user or
//! owner password.

use eikogram_pdf::writer::write_encrypted;
use eikogram_pdf::{parse, parse_with_password, Document, EncryptionOptions, Error, Object, Value};

fn document() -> Document {
    let mut document = Document::default();
    document.insert(Object::indirect(
        Value::Dictionary(vec![
            (Value::name(b"Type"), Value::name(b"Catalog")),
            (Value::name(b"Pages"), Value::Reference { oid: 2, gen: 0 }),
            (Value::name(b"Lang"), Value::string(b"en-US")),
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
            (
                Value::name(b"Contents"),
                Value::Reference { oid: 4, gen: 0 },
            ),
        ]),
        3,
        0,
    ));
    document.insert(Object::indirect(
        Value::Stream {
            dict: Vec::new(),
            bytes: b"1 0 0 1 0 0 cm".to_vec(),
        },
        4,
        0,
    ));
    document.trailer = Some(Value::Dictionary(vec![(
        Value::name(b"Root"),
        Value::Reference { oid: 1, gen: 0 },
    )]));
    document
}

fn options(user: &[u8], owner: &[u8]) -> EncryptionOptions {
    EncryptionOptions {
        user_password: user.to_vec(),
        owner_password: owner.to_vec(),
        ..EncryptionOptions::default()
    }
}

#[test]
fn an_aes256_file_decrypts_with_the_user_or_owner_password() {
    let bytes = write_encrypted(&document(), &options(b"secret", b"owner")).unwrap();
    assert!(bytes.starts_with(b"%PDF-2.0\n"));

    for password in [b"secret".as_slice(), b"owner".as_slice()] {
        let reparsed = parse_with_password(&bytes, password).unwrap_or_else(|error| {
            panic!("password {}: {error}", String::from_utf8_lossy(password))
        });
        assert_eq!(reparsed.pages().len(), 1);
        assert_eq!(
            reparsed
                .catalog()
                .unwrap()
                .get(b"Lang")
                .and_then(Value::as_bytes),
            Some(b"en-US".as_slice())
        );
        assert_eq!(
            reparsed.pages()[0].content_bytes().unwrap(),
            b"1 0 0 1 0 0 cm".to_vec()
        );
    }
}

#[test]
fn the_encrypt_dictionary_is_v5_r6_aesv3() {
    let bytes = write_encrypted(&document(), &options(b"secret", b"owner")).unwrap();
    let reparsed = parse_with_password(&bytes, b"secret").unwrap();
    let encrypt_ref = reparsed.trailer.as_ref().unwrap().get(b"Encrypt").unwrap();
    let Value::Reference { oid, .. } = encrypt_ref else {
        panic!("/Encrypt is not a reference");
    };
    let encrypt = &reparsed.object(*oid, 0).unwrap().value;
    assert_eq!(encrypt.get(b"Filter"), Some(&Value::name(b"Standard")));
    assert_eq!(encrypt.get(b"V"), Some(&Value::Integer(5)));
    assert_eq!(encrypt.get(b"R"), Some(&Value::Integer(6)));
    assert_eq!(encrypt.get(b"Length"), Some(&Value::Integer(256)));
    assert_eq!(encrypt.get(b"StmF"), Some(&Value::name(b"StdCF")));
    assert_eq!(encrypt.get(b"StrF"), Some(&Value::name(b"StdCF")));
    assert_eq!(encrypt.get(b"P"), Some(&Value::Integer(-4)));
    let filter = encrypt
        .get(b"CF")
        .and_then(|cf| cf.get(b"StdCF"))
        .expect("CF has StdCF");
    assert_eq!(filter.get(b"CFM"), Some(&Value::name(b"AESV3")));
    assert_eq!(filter.get(b"Length"), Some(&Value::Integer(32)));
    assert_eq!(filter.get(b"AuthEvent"), Some(&Value::name(b"DocOpen")));
    for key in [b"O", b"U"] {
        assert_eq!(
            encrypt.get(key).and_then(Value::as_bytes).map(<[u8]>::len),
            Some(48),
            "{key:?}"
        );
    }
    for key in [b"OE", b"UE"] {
        assert_eq!(
            encrypt.get(key).and_then(Value::as_bytes).map(<[u8]>::len),
            Some(32),
            "{key:?}"
        );
    }
    assert_eq!(
        encrypt
            .get(b"Perms")
            .and_then(Value::as_bytes)
            .map(<[u8]>::len),
        Some(16)
    );
}

#[test]
fn a_missing_or_wrong_password_is_refused() {
    let bytes = write_encrypted(&document(), &options(b"secret", b"owner")).unwrap();
    assert!(matches!(parse(&bytes), Err(Error::Encryption { .. })));
    assert!(matches!(
        parse_with_password(&bytes, b"wrong"),
        Err(Error::Encryption { .. })
    ));
}

#[test]
fn strings_are_not_readable_in_the_encrypted_bytes() {
    let bytes = write_encrypted(&document(), &options(b"secret", b"owner")).unwrap();
    assert!(!bytes.windows(5).any(|window| window == b"en-US"));
    assert!(!bytes.windows(13).any(|window| window == b"1 0 0 1 0 0 cm"));
}

#[test]
fn the_metadata_stream_follows_encrypt_metadata() {
    let mut document = document();
    document.insert(Object::indirect(
        Value::Stream {
            dict: vec![
                (Value::name(b"Type"), Value::name(b"Metadata")),
                (Value::name(b"Subtype"), Value::name(b"XML")),
            ],
            bytes: b"<x:xmpmeta/>".to_vec(),
        },
        5,
        0,
    ));

    // Encrypted metadata (the default): the stream decrypts with the password.
    let options_default = EncryptionOptions {
        user_password: b"secret".to_vec(),
        owner_password: b"owner".to_vec(),
        ..EncryptionOptions::default()
    };
    let bytes = write_encrypted(&document, &options_default).unwrap();
    let reparsed = parse_with_password(&bytes, b"secret").unwrap();
    let metadata = &reparsed.object(5, 0).unwrap().value;
    assert_eq!(metadata.get(b"Type"), Some(&Value::name(b"Metadata")));
    let Value::Stream { bytes, .. } = metadata else {
        panic!("metadata is not a stream");
    };
    assert_eq!(bytes, b"<x:xmpmeta/>");
    // Unencrypted metadata: the metadata stream bytes stay readable.
    let options_clear = EncryptionOptions {
        encrypt_metadata: false,
        ..options_default
    };
    let bytes = write_encrypted(&document, &options_clear).unwrap();
    assert!(bytes
        .windows(b"<x:xmpmeta/>".len())
        .any(|window| window == b"<x:xmpmeta/>"));
    let reparsed = parse_with_password(&bytes, b"secret").unwrap();
    let metadata = &reparsed.object(5, 0).unwrap().value;
    assert_eq!(metadata.get(b"Type"), Some(&Value::name(b"Metadata")));
    assert!(reparsed.trailer.as_ref().unwrap().get(b"Encrypt").is_some());
}
