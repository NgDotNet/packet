//! Hawk HTTP authentication (header, version 1).
use anyhow::bail;
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use super::{Outgoing, Params, flag, get, get_or};

pub(super) fn apply(p: &Params, out: &mut Outgoing) -> anyhow::Result<()> {
    let algorithm = get_or(p, "algorithm", "sha256").to_ascii_lowercase();
    let random = uuid::Uuid::new_v4().simple().to_string();
    let nonce = get_or(p, "nonce", &random[..6]);
    let now = chrono::Utc::now().timestamp().to_string();
    let ts = get_or(p, "timestamp", &now);
    let (ext, app, dlg) = (get(p, "extraData"), get(p, "app"), get(p, "delegation"));

    let hash = if flag(p, "includePayloadHash", false) {
        let ct = out.header("content-type").unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        let data = [format!("hawk.1.payload\n{ct}\n").as_bytes(), out.body, b"\n"].concat();
        Some(match algorithm.as_str() {
            "sha1" => STANDARD.encode(<Sha1 as sha1::Digest>::digest(&data)),
            _ => STANDARD.encode(Sha256::digest(&data)),
        })
    } else { None };

    let resource = match out.url.query() { Some(q) => format!("{}?{q}", out.url.path()), None => out.url.path().into() };
    let mut normalized = format!(
        "hawk.1.header\n{ts}\n{nonce}\n{}\n{resource}\n{}\n{}\n{}\n{}\n",
        out.method.to_ascii_uppercase(),
        out.url.host_str().unwrap_or_default().to_ascii_lowercase(),
        out.url.port_or_known_default().unwrap_or(80),
        hash.as_deref().unwrap_or_default(),
        ext.replace('\\', "\\\\").replace('\n', "\\n"),
    );
    if !app.is_empty() { normalized += &format!("{app}\n{dlg}\n"); }

    macro_rules! mac {
        ($h:ty) => {{
            let mut m = Hmac::<$h>::new_from_slice(get(p, "authKey").as_bytes()).expect("HMAC accepts any key length");
            m.update(normalized.as_bytes());
            STANDARD.encode(m.finalize().into_bytes())
        }};
    }
    let mac = match algorithm.as_str() {
        "sha1" => mac!(Sha1),
        "sha256" => mac!(Sha256),
        other => bail!("unsupported Hawk algorithm '{other}'"),
    };

    let q = |s: &str| s.replace(['"', '\r', '\n', '\\'], "");
    let mut h = format!("Hawk id=\"{}\", ts=\"{}\", nonce=\"{}\"", q(get(p, "authId")), q(ts), q(nonce));
    if let Some(x) = &hash { h += &format!(", hash=\"{x}\""); }
    if !ext.is_empty() { h += &format!(", ext=\"{}\"", q(ext)); }
    h += &format!(", mac=\"{mac}\"");
    if !app.is_empty() {
        h += &format!(", app=\"{}\"", q(app));
        if !dlg.is_empty() { h += &format!(", dlg=\"{}\"", q(dlg)); }
    }
    out.set_header("Authorization", h);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use packet_core::KeyValue;

    /// Examples from the Hawk README.
    #[test]
    fn readme_vectors() {
        let base = [("authId", "dh37fgj492je"), ("authKey", "werxhqb98rpaxn39848xrunpaw3489ruxnpa98w4rxn"), ("timestamp", "1353832234"), ("nonce", "j4h3g2"), ("extraData", "some-app-ext-data")];
        let mut p: Params = base.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut url = url::Url::parse("http://example.com:8000/resource/1?b=1&a=2").unwrap();
        let mut h = vec![];
        apply(&p, &mut Outgoing { method: "GET", url: &mut url, headers: &mut h, body: b"" }).unwrap();
        assert!(h[0].value.contains("mac=\"6R4rV5iE+NPoym+WwjeHzjAGXUtLNIxmo1vpMofpLAE=\""), "{}", h[0].value);

        p.insert("includePayloadHash".into(), "true".into());
        let mut h = vec![KeyValue::new("Content-Type", "text/plain")];
        apply(&p, &mut Outgoing { method: "POST", url: &mut url, headers: &mut h, body: b"Thank you for flying Hawk" }).unwrap();
        let v = &h[1].value;
        assert!(v.contains("hash=\"Yi9LfIIFRtBEPt74PVmbTF/xVAwPn7ub15ePICfgnuY=\""), "{v}");
        assert!(v.contains("mac=\"aSe1DERmZuRl3pI36/9BdZmnErTw3sNzOOAUlfeKjVw=\""), "{v}");
    }
}
