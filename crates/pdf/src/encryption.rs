//! The standard security handler read path (s7.6.3): password verification
//! and per-object decryption for revisions 2–6.
//!
//! Revisions 2–4: Algorithm 2 key derivation (MD5 over password / O / P /
//! ID), user-password verification (Algorithm 6), owner-password recovery
//! (Algorithm 7), and the per-object key of Algorithm 1 (MD5 over the file
//! key, the object and generation numbers, plus "sAlT" for AES).
//!
//! Revisions 5–6 (V 5): Algorithm 2.A — the Algorithm 2.B hash (SHA-256
//! followed by 64+ AES-128-CBC rounds) verifies the password and derives
//! the key that unwraps /UE or /OE; the file key is used directly
//! (Algorithm 1.A).

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use md5::{Digest, Md5};
use sha2::{Sha256, Sha384, Sha512};

use crate::error::{Error, Result};
use crate::model::Value;

/// The 32-byte password padding string (s7.6.3.3, Algorithm 2.1).
const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// How a string or stream payload is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CryptMethod {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// The verified standard security handler of one encrypted document.
pub(crate) struct StandardSecurityHandler {
    file_key: Vec<u8>,
    stream_method: CryptMethod,
    string_method: CryptMethod,
    encrypt_metadata: bool,
}

fn int(value: &Value, key: &[u8]) -> Option<i64> {
    match value.get(key)? {
        Value::Integer(number) => Some(*number),
        _ => None,
    }
}

fn bytes(value: &Value, key: &[u8]) -> Option<Vec<u8>> {
    value.get(key)?.as_bytes().map(<[u8]>::to_vec)
}

impl StandardSecurityHandler {
    /// Verify `password` against the `/Encrypt` dictionary and derive the
    /// file encryption key.
    pub(crate) fn new(encrypt: &Value, trailer: &Value, password: &[u8]) -> Result<Self> {
        let revision = int(encrypt, b"R").ok_or_else(|| Error::Encryption {
            message: "the encryption dictionary has no /R".into(),
        })?;
        let version = int(encrypt, b"V").unwrap_or(0);
        let permissions = int(encrypt, b"P").unwrap_or(0);
        let encrypt_metadata = match encrypt.get(b"EncryptMetadata") {
            Some(Value::Boolean(flag)) => *flag,
            _ => true,
        };
        // s7.6.3.3: the key length is 5 to 16 bytes; a malformed /Length is
        // clamped rather than trusted (a larger slice would panic).
        let key_len = if version <= 1 {
            5
        } else {
            (int(encrypt, b"Length").unwrap_or(40).max(40) / 8).clamp(5, 16) as usize
        };
        let id0: Vec<u8> = trailer
            .get(b"ID")
            .and_then(|id| match id {
                Value::Array(items) => items.first(),
                other => Some(other),
            })
            .and_then(|value| value.as_bytes())
            .map(<[u8]>::to_vec)
            .unwrap_or_default();

        let file_key = if version >= 5 {
            let o = bytes(encrypt, b"O").unwrap_or_default();
            let u = bytes(encrypt, b"U").unwrap_or_default();
            if o.len() < 48 || u.len() < 48 {
                return Err(Error::Encryption {
                    message: "the revision 6 encryption dictionary has short /O or /U".into(),
                });
            }
            let user_hash = hash_r6(password, &u[32..40], None, revision)?;
            if user_hash[..32] == u[..32] {
                let intermediate = hash_r6(password, &u[40..48], None, revision)?;
                let ue = bytes(encrypt, b"UE").unwrap_or_default();
                aes_cbc_decrypt_raw(&intermediate, &[0u8; 16], &ue)?
            } else {
                let owner_hash = hash_r6(password, &o[32..40], Some(&u[..48]), revision)?;
                if owner_hash[..32] != o[..32] {
                    return Err(Error::Encryption {
                        message: "the password does not verify".into(),
                    });
                }
                let intermediate = hash_r6(password, &o[40..48], Some(&u[..48]), revision)?;
                let oe = bytes(encrypt, b"OE").unwrap_or_default();
                aes_cbc_decrypt_raw(&intermediate, &[0u8; 16], &oe)?
            }
        } else {
            let o = bytes(encrypt, b"O").unwrap_or_default();
            let u = bytes(encrypt, b"U").unwrap_or_default();
            let key = legacy_key(
                password,
                &o,
                permissions,
                &id0,
                revision,
                key_len,
                encrypt_metadata,
            );
            if verify_legacy_user(&key, &u, &id0, revision) {
                key
            } else {
                // Algorithm 7: the owner password recovers the user password.
                let candidate = recover_user_password_from_owner(password, &o, revision, key_len);
                let key = legacy_key(
                    &candidate,
                    &o,
                    permissions,
                    &id0,
                    revision,
                    key_len,
                    encrypt_metadata,
                );
                if verify_legacy_user(&key, &u, &id0, revision) {
                    key
                } else {
                    return Err(Error::Encryption {
                        message: "the password does not verify".into(),
                    });
                }
            }
        };

        Ok(Self {
            file_key,
            stream_method: crypt_method(encrypt, b"StmF", version),
            string_method: crypt_method(encrypt, b"StrF", version),
            encrypt_metadata,
        })
    }

    pub(crate) fn encrypts_metadata(&self) -> bool {
        self.encrypt_metadata
    }

    pub(crate) fn decrypt_string(&self, data: &[u8], oid: i64, gen: i64) -> Result<Vec<u8>> {
        self.decrypt_with(self.string_method, data, oid, gen)
    }

    pub(crate) fn decrypt_stream(&self, data: &[u8], oid: i64, gen: i64) -> Result<Vec<u8>> {
        self.decrypt_with(self.stream_method, data, oid, gen)
    }

    fn decrypt_with(
        &self,
        method: CryptMethod,
        data: &[u8],
        oid: i64,
        gen: i64,
    ) -> Result<Vec<u8>> {
        match method {
            CryptMethod::Identity => Ok(data.to_vec()),
            CryptMethod::Rc4 => {
                let key = self.object_key(oid, gen, false);
                Ok(rc4(&key, data))
            }
            CryptMethod::Aes128 => {
                let key = self.object_key(oid, gen, true);
                if data.len() < 16 {
                    return Ok(Vec::new());
                }
                let (iv, body) = data.split_at(16);
                Ok(strip_pkcs7(aes_cbc_decrypt_raw(&key, iv, body)?))
            }
            CryptMethod::Aes256 => {
                // Algorithm 1.A: the 32-byte file key is used directly.
                if data.len() < 16 {
                    return Ok(Vec::new());
                }
                let (iv, body) = data.split_at(16);
                Ok(strip_pkcs7(aes_cbc_decrypt_raw(&self.file_key, iv, body)?))
            }
        }
    }

    /// Algorithm 1: the per-object key for versions 1–4 (MD5 of the file
    /// key, the low three bytes of the object number, the low two bytes of
    /// the generation, and "sAlT" when AES is used), truncated to
    /// `min(file key length + 5, 16)` bytes.
    fn object_key(&self, oid: i64, gen: i64, aes: bool) -> Vec<u8> {
        let mut hasher = Md5::new();
        hasher.update(&self.file_key);
        hasher.update(&(oid as u32).to_le_bytes()[..3]);
        hasher.update((gen as u16).to_le_bytes());
        if aes {
            hasher.update(b"sAlT");
        }
        let digest = hasher.finalize();
        let length = (self.file_key.len() + 5).min(16);
        digest[..length].to_vec()
    }
}

/// The crypt filter method for one of `/StmF` or `/StrF` (s7.6.3.2).
fn crypt_method(encrypt: &Value, key: &[u8], version: i64) -> CryptMethod {
    if version >= 5 {
        return CryptMethod::Aes256;
    }
    if version <= 3 {
        return CryptMethod::Rc4;
    }
    // Version 4: the /CF dictionary's CFM names the cipher of the crypt
    // filter; an absent filter defaults to Identity.
    let Some(Value::Name(name)) = encrypt.get(key) else {
        return CryptMethod::Identity;
    };
    if name == b"Identity" {
        return CryptMethod::Identity;
    }
    let cfm = encrypt
        .get(b"CF")
        .and_then(|cf| cf.get(name))
        .and_then(|filter| filter.get(b"CFM"));
    match cfm {
        Some(Value::Name(cfm)) => match cfm.as_slice() {
            b"AESV2" => CryptMethod::Aes128,
            b"V2" => CryptMethod::Rc4,
            b"AESV3" => CryptMethod::Aes256,
            _ => CryptMethod::Identity,
        },
        _ => CryptMethod::Identity,
    }
}

/// Pad or truncate a password to 32 bytes with the password padding
/// string (s7.6.3.3, Algorithm 2 step a).
fn pad_password(password: &[u8]) -> Vec<u8> {
    let take = password.len().min(32);
    let mut padded = Vec::with_capacity(32);
    padded.extend_from_slice(&password[..take]);
    padded.extend_from_slice(&PADDING[..32 - take]);
    padded
}

/// Algorithm 2: the file encryption key for revisions 2–4.
fn legacy_key(
    password: &[u8],
    o: &[u8],
    permissions: i64,
    id0: &[u8],
    revision: i64,
    key_len: usize,
    encrypt_metadata: bool,
) -> Vec<u8> {
    let mut hasher = Md5::new();
    hasher.update(pad_password(password));
    hasher.update(o);
    hasher.update((permissions as u32).to_le_bytes());
    hasher.update(id0);
    if revision >= 4 && !encrypt_metadata {
        hasher.update([0xFFu8; 4]);
    }
    let mut hash = hasher.finalize().to_vec();
    if revision >= 3 {
        for _ in 0..50 {
            hash = Md5::digest(&hash[..key_len]).to_vec();
        }
    }
    hash.truncate(key_len);
    hash
}

/// Algorithm 6: verify a user password against the `/U` entry.
fn verify_legacy_user(key: &[u8], u: &[u8], id0: &[u8], revision: i64) -> bool {
    if revision == 2 {
        let expected = rc4(key, &PADDING);
        return u.len() >= 32 && expected[..] == u[..32];
    }
    let mut hasher = Md5::new();
    hasher.update(PADDING);
    hasher.update(id0);
    let mut hash = rc4(key, &hasher.finalize());
    for round in 1..=19u8 {
        let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
        hash = rc4(&round_key, &hash);
    }
    u.len() >= 16 && hash[..16] == u[..16]
}

/// Algorithm 7: reconstruct the padded user password from the owner
/// password and the `/O` entry.
fn recover_user_password_from_owner(
    owner_password: &[u8],
    o: &[u8],
    revision: i64,
    key_len: usize,
) -> Vec<u8> {
    let mut hash = Md5::digest(pad_password(owner_password)).to_vec();
    if revision >= 3 {
        for _ in 0..50 {
            hash = Md5::digest(&hash).to_vec();
        }
    }
    let key = hash[..key_len.min(hash.len())].to_vec();
    if revision == 2 {
        return rc4(&key, o);
    }
    let mut data = o.to_vec();
    for round in (0..=19u8).rev() {
        let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
        data = rc4(&round_key, &data);
    }
    data
}

/// Algorithm 2.B: the revision 6 password hash. Revision 5 uses a single
/// SHA-256 of the input.
fn hash_r6(
    password: &[u8],
    salt: &[u8],
    user_key: Option<&[u8]>,
    revision: i64,
) -> Result<Vec<u8>> {
    let mut hasher = Sha256::new();
    hasher.update(password);
    hasher.update(salt);
    if let Some(user_key) = user_key {
        hasher.update(user_key);
    }
    let mut k: Vec<u8> = hasher.finalize().to_vec();
    if revision < 6 {
        return Ok(k);
    }

    let mut rounds = 0usize;
    loop {
        let mut k0 = Vec::with_capacity(password.len() + k.len() + user_key.map_or(0, <[u8]>::len));
        k0.extend_from_slice(password);
        k0.extend_from_slice(&k);
        if let Some(user_key) = user_key {
            k0.extend_from_slice(user_key);
        }
        let mut k1 = Vec::with_capacity(k0.len() * 64);
        for _ in 0..64 {
            k1.extend_from_slice(&k0);
        }
        let e = aes_cbc_encrypt_raw(&k[..16], &k[16..32], &k1)?;
        let mut selector_bytes = [0u8; 16];
        selector_bytes.copy_from_slice(&e[..16]);
        let selector = u128::from_be_bytes(selector_bytes) % 3;
        k = match selector {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        rounds += 1;
        if rounds >= 64 {
            let last_byte = usize::from(*e.last().unwrap_or(&0));
            if last_byte <= rounds.saturating_sub(32) {
                break;
            }
        }
    }
    k.truncate(32);
    Ok(k)
}

/// RC4 (s7.6.3.2): the same operation encrypts and decrypts.
fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    if key.is_empty() {
        return data.to_vec();
    }
    let mut state: [u8; 256] = [0; 256];
    for (index, slot) in state.iter_mut().enumerate() {
        *slot = index as u8;
    }
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
        state.swap(i, usize::from(j));
    }
    let mut i = 0u8;
    let mut j = 0u8;
    let mut out = Vec::with_capacity(data.len());
    for &byte in data {
        i = i.wrapping_add(1);
        j = j.wrapping_add(state[usize::from(i)]);
        state.swap(usize::from(i), usize::from(j));
        let index = state[usize::from(i)].wrapping_add(state[usize::from(j)]);
        out.push(byte ^ state[usize::from(index)]);
    }
    out
}

fn aes_block_encrypt(key: &[u8], block: &mut [u8; 16]) -> Result<()> {
    match key.len() {
        16 => {
            let cipher = Aes128::new_from_slice(key).map_err(|_| cipher_error())?;
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }
        32 => {
            let cipher = Aes256::new_from_slice(key).map_err(|_| cipher_error())?;
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }
        _ => return Err(cipher_error()),
    }
    Ok(())
}

fn aes_block_decrypt(key: &[u8], block: &mut [u8; 16]) -> Result<()> {
    match key.len() {
        16 => {
            let cipher = Aes128::new_from_slice(key).map_err(|_| cipher_error())?;
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
        }
        32 => {
            let cipher = Aes256::new_from_slice(key).map_err(|_| cipher_error())?;
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
        }
        _ => return Err(cipher_error()),
    }
    Ok(())
}

fn cipher_error() -> Error {
    Error::Encryption {
        message: "AES decryption failed".into(),
    }
}

/// AES-CBC without padding: `data` must be a multiple of 16 bytes.
fn aes_cbc_decrypt_raw(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if iv.len() != 16 || !data.len().is_multiple_of(16) {
        return Err(Error::Encryption {
            message: "AES ciphertext is not a multiple of the block size".into(),
        });
    }
    let ciphertext = data.to_vec();
    let mut out = data.to_vec();
    for chunk in out.as_chunks_mut::<16>().0 {
        let mut block = *chunk;
        aes_block_decrypt(key, &mut block)?;
        *chunk = block;
    }
    let mut previous = iv.to_vec();
    for (index, chunk) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        for (byte, prev) in chunk.iter_mut().zip(previous.iter()) {
            *byte ^= prev;
        }
        previous.copy_from_slice(&ciphertext[index * 16..(index + 1) * 16]);
    }
    Ok(out)
}

/// AES-CBC without padding: `data` must be a multiple of 16 bytes.
fn aes_cbc_encrypt_raw(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if iv.len() != 16 || !data.len().is_multiple_of(16) {
        return Err(Error::Encryption {
            message: "AES plaintext is not a multiple of the block size".into(),
        });
    }
    let mut out = Vec::with_capacity(data.len());
    let mut previous = iv.to_vec();
    for chunk in data.as_chunks::<16>().0 {
        let mut block = [0u8; 16];
        for (index, byte) in chunk.iter().enumerate() {
            block[index] = byte ^ previous[index];
        }
        aes_block_encrypt(key, &mut block)?;
        out.extend_from_slice(&block);
        previous = block.to_vec();
    }
    Ok(out)
}

fn strip_pkcs7(mut data: Vec<u8>) -> Vec<u8> {
    let Some(&last) = data.last() else {
        return data;
    };
    let pad = usize::from(last);
    if pad == 0 || pad > 16 || pad > data.len() {
        return data;
    }
    if data[data.len() - pad..].iter().all(|byte| *byte == last) {
        data.truncate(data.len() - pad);
    }
    data
}

fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let pad = 16 - (data.len() % 16);
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.extend(std::iter::repeat_n(pad as u8, pad));
    out
}

fn random_bytes(count: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0u8; count];
    getrandom::fill(&mut bytes).map_err(|_| Error::Encryption {
        message: "no operating-system random source".into(),
    })?;
    Ok(bytes)
}

/// Options for writing a PDF 2.0 standard-security-handler encrypted file
/// (V 5, R 6, AES-256; s7.6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionOptions {
    /// The user (open) password; empty for no user password.
    pub user_password: Vec<u8>,
    /// The owner password; empty falls back to the user password.
    pub owner_password: Vec<u8>,
    /// The `/P` access-permission flags (Table 22); `-4` allows everything.
    pub permissions: i32,
    /// Whether the document-level metadata stream is encrypted.
    pub encrypt_metadata: bool,
}

impl Default for EncryptionOptions {
    fn default() -> Self {
        Self {
            user_password: Vec::new(),
            owner_password: Vec::new(),
            permissions: -4,
            encrypt_metadata: true,
        }
    }
}

/// The revision 6 (V 5, AES-256) writer: Algorithms 8–10 build the `/Encrypt`
/// dictionary, and Algorithm 1.A encrypts each string and stream.
pub(crate) struct EncryptionWriter {
    file_key: [u8; 32],
    encrypt_metadata: bool,
    dictionary: Vec<(Value, Value)>,
}

/// The UTF-8 password truncated to 127 bytes (s7.6.4.3.3).
fn r6_password(password: &[u8]) -> &[u8] {
    &password[..password.len().min(127)]
}

impl EncryptionWriter {
    pub(crate) fn new(options: &EncryptionOptions) -> Result<Self> {
        let key = random_bytes(32)?;
        let mut file_key = [0u8; 32];
        file_key.copy_from_slice(&key);
        let user_password = r6_password(&options.user_password);
        let owner_password = if options.owner_password.is_empty() {
            user_password
        } else {
            r6_password(&options.owner_password)
        };

        // Algorithm 8: U and UE from the user password.
        let user_validation_salt = random_bytes(8)?;
        let user_key_salt = random_bytes(8)?;
        let user_hash = hash_r6(user_password, &user_validation_salt, None, 6)?;
        let mut u = Vec::with_capacity(48);
        u.extend_from_slice(&user_hash[..32]);
        u.extend_from_slice(&user_validation_salt);
        u.extend_from_slice(&user_key_salt);
        let user_key = hash_r6(user_password, &user_key_salt, None, 6)?;
        let ue = aes_cbc_encrypt_raw(&user_key, &[0u8; 16], &file_key)?;

        // Algorithm 9: O and OE from the owner password and the 48-byte U.
        let owner_validation_salt = random_bytes(8)?;
        let owner_key_salt = random_bytes(8)?;
        let owner_hash = hash_r6(owner_password, &owner_validation_salt, Some(&u), 6)?;
        let mut o = Vec::with_capacity(48);
        o.extend_from_slice(&owner_hash[..32]);
        o.extend_from_slice(&owner_validation_salt);
        o.extend_from_slice(&owner_key_salt);
        let owner_key = hash_r6(owner_password, &owner_key_salt, Some(&u), 6)?;
        let oe = aes_cbc_encrypt_raw(&owner_key, &[0u8; 16], &file_key)?;

        // Algorithm 10: the Perms block, AES-256 ECB under the file key.
        let mut perms_block = [0u8; 16];
        perms_block[..4].copy_from_slice(&(options.permissions as u32).to_le_bytes());
        perms_block[4..8].copy_from_slice(&[0xFF; 4]);
        perms_block[8] = if options.encrypt_metadata { b'T' } else { b'F' };
        perms_block[9..12].copy_from_slice(b"adb");
        perms_block[12..16].copy_from_slice(&random_bytes(4)?);
        aes_block_encrypt(&file_key, &mut perms_block)?;

        let name = |text: &[u8]| Value::name(text.to_vec());
        let dictionary = vec![
            (name(b"Filter"), name(b"Standard")),
            (name(b"V"), Value::Integer(5)),
            (name(b"R"), Value::Integer(6)),
            (name(b"Length"), Value::Integer(256)),
            (
                name(b"CF"),
                Value::Dictionary(vec![(
                    name(b"StdCF"),
                    Value::Dictionary(vec![
                        (name(b"Type"), name(b"CryptFilter")),
                        (name(b"AuthEvent"), name(b"DocOpen")),
                        (name(b"CFM"), name(b"AESV3")),
                        (name(b"Length"), Value::Integer(32)),
                    ]),
                )]),
            ),
            (name(b"StmF"), name(b"StdCF")),
            (name(b"StrF"), name(b"StdCF")),
            (name(b"EFF"), name(b"StdCF")),
            (name(b"O"), Value::hex_string(o)),
            (name(b"U"), Value::hex_string(u)),
            (name(b"OE"), Value::hex_string(oe)),
            (name(b"UE"), Value::hex_string(ue)),
            (name(b"Perms"), Value::hex_string(perms_block.to_vec())),
            (name(b"P"), Value::Integer(i64::from(options.permissions))),
            (
                name(b"EncryptMetadata"),
                Value::Boolean(options.encrypt_metadata),
            ),
        ];

        Ok(Self {
            file_key,
            encrypt_metadata: options.encrypt_metadata,
            dictionary,
        })
    }

    pub(crate) fn dictionary(&self) -> Value {
        Value::Dictionary(self.dictionary.clone())
    }

    pub(crate) fn encrypts_metadata(&self) -> bool {
        self.encrypt_metadata
    }

    /// Algorithm 1.A: AES-256-CBC with PKCS#7 padding under the file key,
    /// a fresh random 16-byte IV prepended.
    pub(crate) fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>> {
        let mut iv = [0u8; 16];
        getrandom::fill(&mut iv).map_err(|_| Error::Encryption {
            message: "no operating-system random source".into(),
        })?;
        let padded = pkcs7_pad(data);
        let body = aes_cbc_encrypt_raw(&self.file_key, &iv, &padded)?;
        let mut out = Vec::with_capacity(16 + body.len());
        out.extend_from_slice(&iv);
        out.extend_from_slice(&body);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_matches_the_test_vector() {
        // RFC 6229-style: key "Key", plaintext "Plaintext" -> BBF316E8D940AF0AD3.
        let out = rc4(b"Key", b"Plaintext");
        assert_eq!(
            out,
            vec![0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]
        );
    }

    #[test]
    fn aes_cbc_round_trips() {
        let key = [7u8; 16];
        let iv = [3u8; 16];
        let data = [1u8; 32];
        let ciphertext = aes_cbc_encrypt_raw(&key, &iv, &data).unwrap();
        assert_ne!(ciphertext, data);
        assert_eq!(aes_cbc_decrypt_raw(&key, &iv, &ciphertext).unwrap(), data);
    }

    #[test]
    fn a_huge_length_is_clamped_instead_of_panicking() {
        let encrypt = Value::Dictionary(vec![
            (Value::name(b"Filter"), Value::name(b"Standard")),
            (Value::name(b"V"), Value::Integer(2)),
            (Value::name(b"R"), Value::Integer(3)),
            (Value::name(b"Length"), Value::Integer(1_000_000)),
            (Value::name(b"O"), Value::hex_string(vec![0u8; 32])),
            (Value::name(b"U"), Value::hex_string(vec![0u8; 32])),
            (Value::name(b"P"), Value::Integer(-4)),
        ]);
        let trailer = Value::Dictionary(vec![(
            Value::name(b"ID"),
            Value::Array(vec![Value::string(b"id")]),
        )]);
        assert!(matches!(
            StandardSecurityHandler::new(&encrypt, &trailer, b"x"),
            Err(Error::Encryption { .. })
        ));
    }
}
