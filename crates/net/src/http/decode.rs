//! Content-Encoding decompression with an output cap.
use async_compression::tokio::bufread::{BrotliDecoder, DeflateDecoder, GzipDecoder, ZlibDecoder, ZstdDecoder};
use tokio::io::{AsyncRead, AsyncReadExt};

/// Returns false when the output was cut at `limit`.
async fn drain(r: impl AsyncRead + Unpin, limit: u64, partial_ok: bool, out: &mut Vec<u8>) -> anyhow::Result<bool> {
    let mut r = r.take(limit.saturating_add(1));
    if let Err(e) = r.read_to_end(out).await {
        // A wire body cut at the limit ends mid-stream.
        anyhow::ensure!(partial_ok, "failed to decompress response body: {e}");
    }
    let whole = out.len() as u64 <= limit;
    out.truncate(limit.min(out.len() as u64) as usize);
    Ok(whole)
}

/// Undoes `encodings` (header order) on `data`. Unknown codings leave the bytes as they are.
pub(crate) async fn decode(data: Vec<u8>, encodings: &str, limit: u64, truncated: bool) -> anyhow::Result<(Vec<u8>, bool)> {
    let mut data = data;
    let mut cut = false;
    for enc in encodings.rsplit(',').map(|e| e.trim().to_ascii_lowercase()) {
        if data.is_empty() { break; }
        let mut out = Vec::new();
        let src = data.as_slice();
        let partial = truncated || cut;
        let whole = match enc.as_str() {
            "gzip" | "x-gzip" => { let mut d = GzipDecoder::new(src); d.multiple_members(true); drain(d, limit, partial, &mut out).await? }
            "br" => drain(BrotliDecoder::new(src), limit, partial, &mut out).await?,
            "zstd" => { let mut d = ZstdDecoder::new(src); d.multiple_members(true); drain(d, limit, partial, &mut out).await? }
            // "deflate" is zlib-wrapped by the RFC, but some servers send the raw stream.
            "deflate" if src.len() > 1 && src[0] & 0x0f == 8 && u16::from_be_bytes([src[0], src[1]]) % 31 == 0 => drain(ZlibDecoder::new(src), limit, partial, &mut out).await?,
            "deflate" => drain(DeflateDecoder::new(src), limit, partial, &mut out).await?,
            "identity" | "" => continue,
            _ => break,
        };
        cut |= !whole;
        data = out;
    }
    Ok((data, cut))
}
