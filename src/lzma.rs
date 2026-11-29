//! Built-in LZMA decoding for FreeArc's "lzma:..." method (raw LZMA1 stream, no header).

use crate::method::Method;
use anyhow::{Context, Result};
use std::io::{BufRead, Read, Write};

#[derive(Debug, Clone, Copy)]
pub struct LzmaParams {
    pub dict: u32,
    pub lc: u32,
    pub lp: u32,
    pub pb: u32,
}

impl LzmaParams {
    /// Reads the dictionary size and lc/lp/pb from the method params, the way FreeArc's
    /// parse_LZMA does (Compression/LZMA2/C_LZMA.cpp): `d<mem>` is the dictionary, `h<mem>` the
    /// hash size; a parameter without a name is a match finder (`bt4`, `hc4`, ...), else a plain
    /// number, which is the fast bytes (FreeArc writes its methods as `lzma:16mb:normal:bt4:32`),
    /// else a size, which is the dictionary. Encoder-only options (a, fb, mc, mf, fast, max, ...)
    /// are ignored. (Reading the fast bytes as the dictionary made every match past 4 KB "dist
    /// overflow": Cricket 19's bigger archive directories.)
    pub fn from_method(m: &Method) -> Self {
        let mut p = LzmaParams { dict: 64 << 20, lc: 3, lp: 0, pb: 2 };
        let set_dict = |p: &mut LzmaParams, v: u64| p.dict = v.clamp(4096, u32::MAX as u64) as u32;
        for param in &m.params {
            let lower = param.to_ascii_lowercase();
            let param = lower.strip_prefix('*').unwrap_or(&lower);
            let int = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u32>().ok()).flatten();
            if let Some(v) = param.strip_prefix('d') {
                if let Some(v) = freearc_mem(v) {
                    set_dict(&mut p, v);
                }
            } else if param.strip_prefix('h').is_some_and(|v| freearc_mem(v).is_some()) {
                // the hash size
            } else if ["a", "fb", "mc", "mf"].iter().any(|k| param.starts_with(k)) {
                // encoder-only
            } else if let Some(v) = param.strip_prefix("lc").and_then(int) {
                p.lc = v;
            } else if let Some(v) = param.strip_prefix("lp").and_then(int) {
                p.lp = v;
            } else if let Some(v) = param.strip_prefix("pb").and_then(int) {
                p.pb = v;
            } else if ["fastest", "fast", "normal", "max", "ultra"].contains(&param) || MATCH_FINDERS.contains(&param) || int(param).is_some() {
                // a preset, a match finder, or the fast bytes
            } else if let Some(v) = freearc_mem(param) {
                set_dict(&mut p, v);
            }
        }
        p
    }

    #[cfg(test)]
    fn header(&self) -> [u8; 5] {
        let props = ((self.pb * 5 + self.lp) * 9 + self.lc) as u8;
        let d = self.dict.to_le_bytes();
        [props, d[0], d[1], d[2], d[3]]
    }
}

/// FreeArc's LZMA match finders (kMatchFinderIDs).
const MATCH_FINDERS: [&str; 5] = ["bt2", "bt3", "bt4", "hc4", "ht4"];

/// A memory size as FreeArc's parseMem reads it: digits, then `b`, `k`, `m` or `g` (what follows
/// is ignored: `16mb`), or `^` or nothing: a power of two (`d24` is 16 MB). An optional `=` first.
fn freearc_mem(s: &str) -> Option<u64> {
    let s = s.strip_prefix('=').unwrap_or(s);
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if s.is_empty() {
        return None;
    }
    let n: u64 = if digits == 0 { 0 } else { s[..digits].parse().ok()? };
    match s.as_bytes().get(digits) {
        Some(b'b') => Some(n),
        Some(b'k') => n.checked_mul(1 << 10),
        Some(b'm') => n.checked_mul(1 << 20),
        Some(b'g') => n.checked_mul(1 << 30),
        Some(b'^') | None => (n < 64).then(|| 1u64 << n),
        _ => None,
    }
}

/// Decodes a raw LZMA1 stream. With `unpacked = None` the stream must carry an end marker.
/// (lzma-rust2: FS17 setup-fitgirl-03, 809 MB at lc8:lp3:pb3, in 10 s instead of lzma-rs's 15 s.)
pub fn decode(params: &LzmaParams, input: &mut impl BufRead, output: &mut impl Write, unpacked: Option<u64>) -> Result<()> {
    let mut r = lzma_rust2::LzmaReader::new(input, unpacked.unwrap_or(u64::MAX), params.lc, params.lp, params.pb, params.dict, None)
        .map_err(|e| anyhow::anyhow!("lzma: {e}"))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("lzma decode failed"),
        };
        output.write_all(&buf[..n])?;
        total += n as u64;
    }
    if let Some(want) = unpacked {
        anyhow::ensure!(total == want, "lzma decode failed: {total} of {want} bytes");
    }
    Ok(())
}

/// The previous decoder (lzma-rs), kept to check the new one against.
#[cfg(test)]
fn decode_reference(params: &LzmaParams, input: &mut impl BufRead, output: &mut impl Write, unpacked: Option<u64>) -> Result<()> {
    let header = params.header();
    let mut stream = std::io::BufReader::with_capacity(1 << 20, (&header[..]).chain(input));
    let opts = lzma_rs::decompress::Options {
        unpacked_size: lzma_rs::decompress::UnpackedSize::UseProvided(unpacked),
        memlimit: None,
        allow_incomplete: false,
    };
    lzma_rs::lzma_decompress_with_options(&mut stream, output, &opts)
        .map_err(|e| anyhow::anyhow!("{e:?}"))
        .context("lzma decode failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(method: &str) -> LzmaParams {
        LzmaParams::from_method(&crate::method::parse_chain(method)[0])
    }

    #[test]
    fn method_params_read_as_freearc_reads_them() {
        // FreeArc's own spelling: the trailing number is the fast bytes, not the dictionary.
        let p = params("lzma:16mb:normal:bt4:32");
        assert_eq!((p.dict, p.lc, p.lp, p.pb), (16 << 20, 3, 0, 2));
        let p = params("lzma:96mb:h64mb:max:bt4:128:mc16:pb0:lc8:lp0");
        assert_eq!((p.dict, p.lc, p.lp, p.pb), (96 << 20, 8, 0, 0));
        // FitGirl's spelling.
        let p = params("lzma:ultra:512m:a2:mfbt4:fb1024:mc10000:lc8");
        assert_eq!((p.dict, p.lc), (512 << 20, 8));
        assert_eq!(params("lzma:a1:mfbt4:d32m:fb32:mc32:lc3:lp0:pb2").dict, 32 << 20);
        // d and a bare size without a unit: a power of two. hc4 is a match finder, not a hash.
        assert_eq!(params("lzma:d24").dict, 16 << 20);
        assert_eq!(params("lzma:hc4:fast:24m").dict, 24 << 20);
        assert_eq!(params("lzma:fast").dict, 64 << 20);
        assert_eq!(freearc_mem("=8k"), Some(8192));
        assert_eq!(freearc_mem("x"), None);
    }

    #[test]
    fn matches_the_previous_decoder() {
        // Mixed data, compressed by lzma-rs (lc3 lp0 pb2, 13-byte .lzma header in front).
        let mut data = Vec::new();
        let mut x = 7u64;
        while data.len() < 3 << 20 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            match x >> 62 {
                0 => data.extend(std::iter::repeat_n((x >> 8) as u8, (x >> 20) as usize % 5000)),
                1 => data.extend(b"lzma raw stream test ".iter().cycle().take((x >> 24) as usize % 3000)),
                _ => data.extend((0..(x >> 30) as usize % 2000).map(|i| (x >> (i % 50)) as u8)),
            }
        }
        let mut packed = Vec::new();
        lzma_rs::lzma_compress(&mut &data[..], &mut packed).unwrap();
        let raw = &packed[13..];
        let params = LzmaParams { dict: u32::from_le_bytes(packed[1..5].try_into().unwrap()), lc: 3, lp: 0, pb: 2 };
        let (mut ours, mut theirs) = (Vec::new(), Vec::new());
        decode(&params, &mut &raw[..], &mut ours, Some(data.len() as u64)).unwrap();
        decode_reference(&params, &mut &raw[..], &mut theirs, Some(data.len() as u64)).unwrap();
        assert!(ours == data && theirs == data);
        // lzma-rs writes an end marker: an unknown size works too, and a wrong one fails.
        let mut ours = Vec::new();
        decode(&params, &mut &raw[..], &mut ours, None).unwrap();
        assert!(ours == data);
        assert!(decode(&params, &mut &raw[..], &mut Vec::new(), Some(data.len() as u64 + 1)).is_err());
    }
}
