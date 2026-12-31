//! Hashing and AES for CryptoJS and the web `crypto` object. Bytes travel as hex.
use aes_gcm::aes::{Aes128, Aes192, Aes256, Block, cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit as _}};
use anyhow::{anyhow, bail, ensure};
use hmac::{Hmac, Mac};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
use super::text;

mod digests;

fn bytes(a: &Json, key: &str) -> anyhow::Result<Vec<u8>> { Ok(hex::decode(text(a, key)?)?) }

fn hash(alg: &str, data: &[u8]) -> anyhow::Result<Vec<u8>> {
    Ok(match alg {
        "MD5" => md5::Md5::digest(data).to_vec(),
        "SHA1" => sha1::Sha1::digest(data).to_vec(),
        "SHA224" => Sha224::digest(data).to_vec(),
        "SHA256" => Sha256::digest(data).to_vec(),
        "SHA384" => Sha384::digest(data).to_vec(),
        "SHA512" => Sha512::digest(data).to_vec(),
        "RIPEMD160" => digests::ripemd160(data),
        "KECCAK224" => digests::keccak(data, 28),
        "KECCAK256" => digests::keccak(data, 32),
        "KECCAK384" => digests::keccak(data, 48),
        "KECCAK512" => digests::keccak(data, 64),
        _ => bail!("unsupported hash {alg}"),
    })
}

fn mac(alg: &str, key: &[u8], data: &[u8]) -> anyhow::Result<Vec<u8>> {
    macro_rules! run {
        ($h:ty) => {{
            use hmac::KeyInit;
            let mut m = <Hmac<$h>>::new_from_slice(key).map_err(|e| anyhow!("hmac key: {e}"))?;
            m.update(data);
            m.finalize().into_bytes().to_vec()
        }};
    }
    Ok(match alg {
        "MD5" => run!(md5::Md5),
        "SHA1" => run!(sha1::Sha1),
        "SHA224" => run!(Sha224),
        "SHA256" => run!(Sha256),
        "SHA384" => run!(Sha384),
        "SHA512" => run!(Sha512),
        _ => bail!("unsupported HMAC hash {alg}"),
    })
}

fn pbkdf2(alg: &str, password: &[u8], salt: &[u8], iterations: u64, length: usize) -> anyhow::Result<Vec<u8>> {
    ensure!((1..=2_000_000).contains(&iterations) && (1..=1024).contains(&length), "PBKDF2 parameters are out of range");
    let size = hash(alg, b"")?.len() as u64;
    ensure!(iterations * (length as u64).div_ceil(size) <= 4_000_000, "PBKDF2 would take too long");
    let mut out = Vec::new();
    for block in 1u32.. {
        let mut u = mac(alg, password, &[salt, &block.to_be_bytes()].concat())?;
        let mut t = u.clone();
        for _ in 1..iterations {
            u = mac(alg, password, &u)?;
            t.iter_mut().zip(&u).for_each(|(t, u)| *t ^= u);
        }
        out.extend(t);
        if out.len() >= length { break; }
    }
    out.truncate(length);
    Ok(out)
}

enum Aes { A128(Aes128), A192(Aes192), A256(Aes256) }
impl Aes {
    fn new(key: &[u8]) -> anyhow::Result<Aes> {
        let bad = |_| anyhow!("bad AES key");
        Ok(match key.len() {
            16 => Aes::A128(Aes128::new_from_slice(key).map_err(bad)?),
            24 => Aes::A192(Aes192::new_from_slice(key).map_err(bad)?),
            32 => Aes::A256(Aes256::new_from_slice(key).map_err(bad)?),
            n => bail!("AES key must be 16, 24 or 32 bytes, got {n}"),
        })
    }
    fn block(&self, encrypt: bool, block: &mut [u8]) {
        let mut b = Block::default();
        b.copy_from_slice(block);
        match (self, encrypt) {
            (Aes::A128(c), true) => c.encrypt_block(&mut b),
            (Aes::A192(c), true) => c.encrypt_block(&mut b),
            (Aes::A256(c), true) => c.encrypt_block(&mut b),
            (Aes::A128(c), false) => c.decrypt_block(&mut b),
            (Aes::A192(c), false) => c.decrypt_block(&mut b),
            (Aes::A256(c), false) => c.decrypt_block(&mut b),
        }
        block.copy_from_slice(&b);
    }
}

/// `None` when decryption ends in invalid padding (wrong key).
fn aes(a: &Json) -> anyhow::Result<Option<Vec<u8>>> {
    let encrypt = a["encrypt"] == true;
    let (mode, padding) = (text(a, "mode")?, text(a, "padding")?);
    let cipher = Aes::new(&bytes(a, "key")?)?;
    let cbc = match mode { "cbc" => true, "ecb" => false, m => bail!("unsupported AES mode {m}") };
    let mut chain = bytes(a, "iv")?;
    if cbc {
        if chain.is_empty() { bail!("CBC mode needs an iv"); }
        chain.resize(16, 0);
    }
    let mut data = bytes(a, "data")?;
    if encrypt {
        let fill = 16 - data.len() % 16;
        match padding {
            "pkcs7" => data.resize(data.len() + fill, fill as u8),
            "zero" => data.resize(data.len() + fill % 16, 0),
            "none" => ensure!(fill == 16, "data is not a multiple of the AES block size"),
            p => bail!("unsupported padding {p}"),
        }
    } else if !data.len().is_multiple_of(16) || data.is_empty() {
        return Ok(None);
    }
    for block in data.chunks_mut(16) {
        if cbc && encrypt {
            block.iter_mut().zip(&chain).for_each(|(b, c)| *b ^= c);
            cipher.block(true, block);
            chain.copy_from_slice(block);
        } else if cbc {
            let previous = block.to_vec();
            cipher.block(false, block);
            block.iter_mut().zip(&chain).for_each(|(b, c)| *b ^= c);
            chain = previous;
        } else {
            cipher.block(encrypt, block);
        }
    }
    if !encrypt {
        match padding {
            "pkcs7" => {
                let n = *data.last().unwrap_or(&0) as usize;
                if n == 0 || n > 16 || data[data.len() - n..].iter().any(|b| *b as usize != n) { return Ok(None); }
                data.truncate(data.len() - n);
            }
            "zero" => while data.last() == Some(&0) { data.pop(); },
            _ => {}
        }
    }
    Ok(Some(data))
}

pub(super) fn call(op: &str, a: &Json) -> anyhow::Result<Json> {
    Ok(match op {
        "random" => {
            let n = a["n"].as_u64().unwrap_or(0) as usize;
            ensure!(n <= 65_536, "too many random bytes requested");
            let mut out = vec![0u8; n];
            rand::fill(out.as_mut_slice());
            json!(hex::encode(out))
        }
        "hash" => json!(hex::encode(hash(text(a, "alg")?, &bytes(a, "data")?)?)),
        "hmac" => json!(hex::encode(mac(text(a, "alg")?, &bytes(a, "key")?, &bytes(a, "data")?)?)),
        "pbkdf2" => json!(hex::encode(pbkdf2(text(a, "alg")?, &bytes(a, "password")?, &bytes(a, "salt")?, a["iterations"].as_u64().unwrap_or(0), a["length"].as_u64().unwrap_or(0) as usize)?)),
        "aes" => json!(aes(a)?.map(hex::encode)),
        _ => bail!("unknown operation {op}"),
    })
}
