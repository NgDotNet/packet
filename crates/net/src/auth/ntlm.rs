//! NTLMv2 (MS-NLMP). No signing or sealing and no MIC: only HTTP authentication is needed.
use anyhow::{Context, ensure};
use hmac::{Hmac, KeyInit, Mac};
use md4::{Digest, Md4};
use md5::Md5;
use super::{Params, get};

const UNICODE: u32 = 0x0000_0001;
const OEM: u32 = 0x0000_0002;
const REQUEST_TARGET: u32 = 0x0000_0004;
const NTLM: u32 = 0x0000_0200;
const DOMAIN_SUPPLIED: u32 = 0x0000_1000;
const WORKSTATION_SUPPLIED: u32 = 0x0000_2000;
const ALWAYS_SIGN: u32 = 0x0000_8000;
const EXTENDED_SECURITY: u32 = 0x0008_0000;
const TARGET_INFO: u32 = 0x0080_0000;
const K128: u32 = 0x2000_0000;
const K56: u32 = 0x8000_0000;

/// Scheme to answer with and the server token, if the response offers NTLM or Negotiate.
pub(super) fn offer<'a>(values: &[&'a str]) -> Option<(&'static str, Option<&'a str>)> {
    let items = || values.iter().flat_map(|v| v.split(',')).map(str::trim);
    for scheme in ["NTLM", "Negotiate"] {
        for item in items() {
            let (name, token) = item.split_once(' ').unwrap_or((item, ""));
            if name.eq_ignore_ascii_case(scheme) {
                return Some((scheme, (!token.is_empty()).then(|| token.trim())));
            }
        }
    }
    None
}

fn identity(params: &Params) -> (String, String) {
    let user = get(params, "username");
    let domain = get(params, "domain");
    match user.split_once('\\') {
        Some((d, u)) => (u.to_string(), if domain.is_empty() { d } else { domain }.to_string()),
        None => (user.to_string(), domain.to_string()),
    }
}

fn utf16(s: &str) -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() }

fn security_buffer(msg: &mut Vec<u8>, at: usize, data: &[u8]) {
    let (len, offset) = (data.len() as u16, msg.len() as u32);
    msg[at..at + 2].copy_from_slice(&len.to_le_bytes());
    msg[at + 2..at + 4].copy_from_slice(&len.to_le_bytes());
    msg[at + 4..at + 8].copy_from_slice(&offset.to_le_bytes());
    msg.extend_from_slice(data);
}

pub(super) fn negotiate(params: &Params) -> Vec<u8> {
    let (_, domain) = identity(params);
    let workstation = get(params, "workstation");
    let mut flags = UNICODE | OEM | REQUEST_TARGET | NTLM | ALWAYS_SIGN | EXTENDED_SECURITY | K128 | K56;
    if !domain.is_empty() { flags |= DOMAIN_SUPPLIED; }
    if !workstation.is_empty() { flags |= WORKSTATION_SUPPLIED; }
    let mut m = vec![0; 32];
    m[..8].copy_from_slice(b"NTLMSSP\0");
    m[8] = 1;
    m[12..16].copy_from_slice(&flags.to_le_bytes());
    security_buffer(&mut m, 16, domain.to_ascii_uppercase().as_bytes());
    security_buffer(&mut m, 24, workstation.to_ascii_uppercase().as_bytes());
    m
}

fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut m = Hmac::<Md5>::new_from_slice(key).expect("HMAC accepts any key length");
    for p in parts { m.update(p); }
    m.finalize().into_bytes().into()
}

fn ntowf_v2(password: &str, user: &str, domain: &str) -> [u8; 16] {
    let nt: [u8; 16] = Md4::digest(utf16(password)).into();
    hmac_md5(&nt, &[&utf16(&(user.to_uppercase() + domain))])
}

/// (NT response, LM response)
fn responses(key: &[u8; 16], server: &[u8], client: &[u8; 8], time: u64, target_info: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut temp = vec![1, 1, 0, 0, 0, 0, 0, 0];
    temp.extend_from_slice(&time.to_le_bytes());
    temp.extend_from_slice(client);
    temp.extend_from_slice(&[0; 4]);
    temp.extend_from_slice(target_info);
    temp.extend_from_slice(&[0; 4]);
    let proof = hmac_md5(key, &[server, &temp]);
    let nt = [&proof[..], &temp].concat();
    let lm = [&hmac_md5(key, &[server, client])[..], client].concat();
    (nt, lm)
}

/// MsvAvTimestamp (id 7) from the server's AV pair list.
fn server_time(mut info: &[u8]) -> Option<u64> {
    while info.len() >= 4 {
        let id = u16::from_le_bytes([info[0], info[1]]);
        let len = u16::from_le_bytes([info[2], info[3]]) as usize;
        let value = info.get(4..4 + len)?;
        if id == 0 { break; }
        if id == 7 { return Some(u64::from_le_bytes(value.try_into().ok()?)); }
        info = &info[4 + len..];
    }
    None
}

pub(super) fn authenticate(params: &Params, type2: &[u8]) -> anyhow::Result<Vec<u8>> {
    ensure!(type2.len() >= 32 && &type2[..8] == b"NTLMSSP\0" && type2[8] == 2, "invalid NTLM challenge message");
    let server_flags = u32::from_le_bytes(type2[20..24].try_into()?);
    let server = &type2[24..32];
    let target_info = if type2.len() >= 48 {
        let len = u16::from_le_bytes(type2[40..42].try_into()?) as usize;
        let at = u32::from_le_bytes(type2[44..48].try_into()?) as usize;
        type2.get(at..at.saturating_add(len)).context("truncated NTLM target info")?
    } else { &[][..] };

    let (user, domain) = identity(params);
    let key = ntowf_v2(get(params, "password"), &user, &domain);
    let client: [u8; 8] = uuid::Uuid::new_v4().into_bytes()[..8].try_into()?;
    let stamped = server_time(target_info);
    // FILETIME: 100 ns ticks since 1601-01-01.
    let time = stamped.unwrap_or_else(|| (chrono::Utc::now().timestamp() as u64 + 11_644_473_600) * 10_000_000);
    let (nt, mut lm) = responses(&key, server, &client, time, target_info);
    if stamped.is_some() { lm = vec![0; 24]; }

    let unicode = server_flags & UNICODE != 0;
    let text = |s: &str| if unicode { utf16(s) } else { s.as_bytes().to_vec() };
    let mut flags = (if unicode { UNICODE } else { OEM }) | REQUEST_TARGET | NTLM | ALWAYS_SIGN;
    flags |= server_flags & (EXTENDED_SECURITY | TARGET_INFO | K128 | K56);
    let mut m = vec![0; 64];
    m[..8].copy_from_slice(b"NTLMSSP\0");
    m[8] = 3;
    security_buffer(&mut m, 12, &lm);
    security_buffer(&mut m, 20, &nt);
    security_buffer(&mut m, 28, &text(&domain));
    security_buffer(&mut m, 36, &text(&user));
    security_buffer(&mut m, 44, &text(get(params, "workstation")));
    security_buffer(&mut m, 52, &[]);
    m[60..64].copy_from_slice(&flags.to_le_bytes());
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MS-NLMP section 4.2.4.
    #[test]
    fn ms_nlmp_v2_vectors() {
        let key = ntowf_v2("Password", "User", "Domain");
        assert_eq!(hex::encode(key), "0c868a403bfd7a93a3001ef22ef02e3f");
        let mut info = vec![];
        for (id, v) in [(2u16, "Domain"), (1, "Server")] {
            info.extend(id.to_le_bytes());
            info.extend((utf16(v).len() as u16).to_le_bytes());
            info.extend(utf16(v));
        }
        info.extend([0; 4]);
        let server = hex::decode("0123456789abcdef").unwrap();
        let (nt, lm) = responses(&key, &server, &[0xaa; 8], 0, &info);
        assert_eq!(hex::encode(&nt[..16]), "68cd0ab851e51c96aabc927bebef6a1c");
        assert_eq!(hex::encode(lm), "86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa");
    }
}
