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
    /// Reads the dictionary size and lc/lp/pb from the method params exactly as FreeArc 0.67's
    /// parse_LZMA does (Compression/LZMA2/C_LZMA.cpp), the parser of the unarc.dll FitGirl ships.
    /// A parameter is tried, case-sensitively and in this order, as `d<mem>` (the dictionary),
    /// `h<mem>` (the hash size), `a<int>`, `fb<int>`, `mc<int>`, `lc<int>`, `lp<int>`, `pb<int>`,
    /// `mf<match finder>`, or one of the presets fastest/fast/normal/max/ultra. Anything else (and
    /// an `h` that isn't a size: `hc4`) has no name: a match finder (`bt4`, any case), else a
    /// plain number, which is the fast bytes (FreeArc writes its methods as
    /// `lzma:16mb:normal:bt4:32`), else a size, which is the dictionary. Numbers and sizes may
    /// start with one `=` (Common.cpp parseInt/parseMem): `lc=8`, `d=64mb`, `=32`.
    ///
    /// A value FreeArc can't read makes it reject the whole method, so FitGirl's own installer
    /// could not unpack such a block either: that is an error here too (a data block then has no
    /// decoder and goes to unarc, if there is one). A `*` in front makes a parameter optional:
    /// its error is not fatal and the value is still taken, but FreeArc's error flag stays set
    /// until a parameter without a name clears it, so the next non-optional parameter still
    /// fails. lc/lp/pb are not range-checked here (0.67 doesn't either); `decode` rejects lc > 8,
    /// lp > 4 or pb > 4, which no LZMA encoder writes.
    ///
    /// (Reading the fast bytes as the dictionary made every match past 4 KB "dist overflow":
    /// Cricket 19's bigger archive directories.)
    pub fn from_method(m: &Method) -> Result<Self> {
        let mut p = LzmaParams { dict: 64 << 20, lc: 3, lp: 0, pb: 2 };
        // FreeArc parses into a 32-bit size_t; sizes of 4 GB and more (which no LZMA encoder
        // takes) are clamped instead, as before.
        let set_dict = |p: &mut LzmaParams, v: u64| p.dict = v.clamp(4096, u32::MAX as u64) as u32;
        // parse_LZMA's `error`: set by any failed parse, cleared only by the unnamed case.
        let mut error = false;
        // Whether the match finder is one FreeArc doesn't know (`mfxx`): `p->matchFinder < 0`.
        let mut bad_match_finder = false;
        for full in &m.params {
            let (optional, param) = match full.strip_prefix('*') {
                Some(rest) => (true, rest),
                None => (false, full.as_str()),
            };
            let mut unnamed = false;
            if let Some(v) = param.strip_prefix('d') {
                let v = parse_mem(v, &mut error);
                set_dict(&mut p, v);
            } else if let Some(v) = param.strip_prefix('h') {
                parse_mem(v, &mut error);
                unnamed = error;
            } else if let Some(v) = param.strip_prefix('a').or_else(|| param.strip_prefix("fb")).or_else(|| param.strip_prefix("mc")) {
                // the algorithm, the fast bytes and the match finder cycles: encoder-only
                parse_int(v, &mut error);
            } else if let Some(v) = param.strip_prefix("lc") {
                p.lc = parse_int(v, &mut error);
            } else if let Some(v) = param.strip_prefix("lp") {
                p.lp = parse_int(v, &mut error);
            } else if let Some(v) = param.strip_prefix("pb") {
                p.pb = parse_int(v, &mut error);
            } else if let Some(v) = param.strip_prefix("mf") {
                bad_match_finder = !is_match_finder(v.strip_prefix('=').unwrap_or(v));
            } else if !["fastest", "fast", "normal", "max", "ultra"].contains(&param) {
                // (the presets set only encoder options)
                unnamed = true;
            }
            if unnamed {
                error = false;
                if is_match_finder(param) {
                    bad_match_finder = false;
                } else {
                    parse_int(param, &mut error);
                    if error {
                        error = false;
                        let v = parse_mem(param, &mut error);
                        if !error {
                            set_dict(&mut p, v);
                        }
                    }
                }
            }
            anyhow::ensure!(optional || !(error || bad_match_finder), "lzma: FreeArc rejects the method parameter '{full}' (in '{}')", m.full());
        }
        Ok(p)
    }

    #[cfg(test)]
    fn header(&self) -> [u8; 5] {
        let props = ((self.pb * 5 + self.lp) * 9 + self.lc) as u8;
        let d = self.dict.to_le_bytes();
        [props, d[0], d[1], d[2], d[3]]
    }
}

/// FreeArc's LZMA match finders (kMatchFinderIDs, matched without regard to case).
fn is_match_finder(s: &str) -> bool {
    ["bt2", "bt3", "bt4", "hc4", "ht4"].iter().any(|m| m.eq_ignore_ascii_case(s))
}

/// An integer as FreeArc's parseInt reads it: an optional `=`, then digits only. Anything else
/// sets `error`; the digits before it are still returned (FreeArc assigns them). The number
/// wraps like the 32-bit size_t of FitGirl's unarc.dll.
fn parse_int(s: &str, error: &mut bool) -> u32 {
    let s = s.strip_prefix('=').unwrap_or(s);
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if s.is_empty() || digits < s.len() {
        *error = true;
    }
    s.bytes().take(digits).fold(0u32, |n, d| n.wrapping_mul(10).wrapping_add(u32::from(d - b'0')))
}

/// A memory size as FreeArc's parseMem64 reads it: an optional `=`, at least one digit, then
/// `b`, `k`, `m` or `g` (what follows is ignored: `16mb`), or `^` or nothing: a power of two
/// (`d24` is 16 MB). Anything else (`16MB`, `x`) sets `error` and gives 0.
fn parse_mem(s: &str, error: &mut bool) -> u64 {
    let s = s.strip_prefix('=').unwrap_or(s);
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        *error = true;
        return 0;
    }
    let n = s.bytes().take(digits).fold(0u64, |n, d| n.wrapping_mul(10).wrapping_add(u64::from(d - b'0')));
    match s.as_bytes().get(digits) {
        Some(b'b') => n,
        Some(b'k') => n.wrapping_mul(1 << 10),
        Some(b'm') => n.wrapping_mul(1 << 20),
        Some(b'g') => n.wrapping_mul(1 << 30),
        Some(b'^') | None => 1u64.wrapping_shl(n as u32),
        _ => {
            *error = true;
            0
        }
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
        try_params(method).unwrap()
    }

    fn try_params(method: &str) -> Result<LzmaParams> {
        LzmaParams::from_method(&crate::method::parse_chain(method)[0])
    }

    #[test]
    fn method_params_read_as_freearc_reads_them() {
        let mb = 1u32 << 20;
        // (method, dictionary, lc, lp, pb). First every lzma method in the benchmark's 128 games
        // (C:\Users\santi\arc-bench-loop\coverage.jsonl, 2026-11-29), then FreeArc's own spelling.
        let table: &[(&str, u32, u32, u32, u32)] = &[
            ("lzma:512m:a2:mfbt4:d512m:fb1024:mc10000:lc8", 512 * mb, 8, 0, 2),
            ("lzma:512m:a2:mfbt4:fb1024:mc10000:lc8", 512 * mb, 8, 0, 2),
            ("lzma:ultra:512m:a2:mfbt4:fb1024:mc10000:lc8:lp4:pb4", 512 * mb, 8, 4, 4),
            ("lzma:ultra:512m:a2:mfbt4:fb273:mc100000:lc8", 512 * mb, 8, 0, 2),
            ("lzma:d512m:a2:bt4:1024:mc1000000000:lc8", 512 * mb, 8, 0, 2),
            ("lzma:ultra:512m:a2:mfbt4:fb1024:mc10000:lc8:lp3:pb3", 512 * mb, 8, 3, 3),
            ("lzma:512m:a1:mfbt4:fb273:mc10000:lc8:lp2:pb3", 512 * mb, 8, 2, 3),
            ("lzma:ultra:512m:a2:mfbt4:fb1024:mc10000:lc8:lp3:pb4", 512 * mb, 8, 3, 4),
            // FreeArc's ShowCompressionMethod: the trailing number is the fast bytes, not the
            // dictionary.
            ("lzma:16mb:normal:bt4:32", 16 * mb, 3, 0, 2),
            ("lzma:96mb:h64mb:max:bt4:128:mc16:pb0:lc8:lp0", 96 * mb, 8, 0, 0),
            ("lzma:a1:mfbt4:d32m:fb32:mc32:lc3:lp0:pb2", 32 * mb, 3, 0, 2),
            // d and a bare size without a unit: a power of two. hc4 is a match finder, not a hash
            // size; match finders are found in any case.
            ("lzma:d24", 16 * mb, 3, 0, 2),
            ("lzma:hc4:fast:24m", 24 * mb, 3, 0, 2),
            ("lzma:HT4:BT4:fastest:1g", 1024 * mb, 3, 0, 2),
            ("lzma:fast", 64 * mb, 3, 0, 2),
            ("lzma", 64 * mb, 3, 0, 2),
            ("lzma:d16k", 16 << 10, 3, 0, 2),
            ("lzma:d1k", 4096, 3, 0, 2),
            // One '=' after the name, or in front of an unnamed value (Common.cpp parseInt and
            // parseMem skip it): the same as without.
            ("lzma:d=64mb:lc=8:lp=4:pb=4", 64 * mb, 8, 4, 4),
            ("lzma:ultra:=512m:a=2:mf=bt4:fb=1024:mc=10000:lc=8:lp=3:pb=3", 512 * mb, 8, 3, 3),
            ("lzma:16mb:normal:bt4:=32", 16 * mb, 3, 0, 2),
            ("lzma:=24", 64 * mb, 3, 0, 2),
            ("lzma:d=24", 16 * mb, 3, 0, 2),
            ("lzma:h=64mb:=8m", 8 * mb, 3, 0, 2),
            // `*`: an optional parameter. Its bad value doesn't reject the method and is still
            // taken (the digits before the error), as FreeArc does.
            ("lzma:d8m:*lc=x", 8 * mb, 0, 0, 2),
            ("lzma:d8m:*lc7x:*mfxx", 8 * mb, 7, 0, 2),
            ("lzma:*mfxx:bt4:lc4", 64 * mb, 4, 0, 2),
            ("lzma:*lc5", 64 * mb, 5, 0, 2),
            // An optional parameter's error stays set until one without a name clears it.
            ("lzma:*lc=x:24m", 24 * mb, 0, 0, 2),
            ("lzma:*dx:bt4", 4096, 3, 0, 2),
            // lc/lp/pb aren't range-checked here (decode refuses them).
            ("lzma:lc9:lp5:pb5", 64 * mb, 9, 5, 5),
        ];
        for &(method, dict, lc, lp, pb) in table {
            let p = params(method);
            assert_eq!((p.dict, p.lc, p.lp, p.pb), (dict, lc, lp, pb), "{method}");
        }
        // What FreeArc 0.67 rejects (so FitGirl's own unarc.dll couldn't unpack it either).
        for method in [
            "lzma:lc=x",
            "lzma:lc",
            "lzma:lc=",
            "lzma:lc8x",
            "lzma:d",
            "lzma:dx",
            "lzma:d=",
            "lzma:==32",
            "lzma:16MB", // units are lower case
            "lzma:LC8",  // and so are the names
            "lzma:Fast",
            "lzma:x",
            "lzma:mfxx",
            "lzma:mf",
            "lzma:a",
            "lzma:fbx",
            "lzma:mc=",
            "lzma:h",
            "lzma:hx",
            // An optional parameter's error is still set at the next non-optional one.
            "lzma:*lc=x:d1m",
            "lzma:*mfxx:lc8",
            "lzma:*dx:h64m",
        ] {
            assert!(try_params(method).is_err(), "{method}");
        }
        let (mut e, mut f) = (false, false);
        assert_eq!((parse_mem("=8k", &mut e), e), (8192, false));
        assert_eq!((parse_mem("x", &mut f), f), (0, true));
    }

    /// Mixed data: runs of one byte, repeated text and pseudo-random stretches.
    fn mixed(len: usize, seed: u64) -> Vec<u8> {
        let mut data = Vec::new();
        let mut x = seed;
        while data.len() < len {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            match x >> 62 {
                0 => data.extend(std::iter::repeat_n((x >> 8) as u8, (x >> 20) as usize % 5000)),
                1 => data.extend(b"lzma raw stream test ".iter().cycle().take((x >> 24) as usize % 3000)),
                _ => data.extend((0..(x >> 30) as usize % 2000).map(|i| (x >> (i % 50)) as u8)),
            }
        }
        data.truncate(len);
        data
    }

    /// A raw LZMA1 stream (no header) by lzma-rust2's encoder, which test builds have:
    /// sevenz-rust2's "compress" dev-dependency feature turns on lzma-rust2/encoder.
    fn encode(data: &[u8], p: &LzmaParams, end_marker: bool) -> Vec<u8> {
        let mut o = lzma_rust2::LzmaOptions::with_preset(1);
        (o.dict_size, o.lc, o.lp, o.pb) = (p.dict, p.lc, p.lp, p.pb);
        let mut w = lzma_rust2::LzmaWriter::new_no_header(Vec::new(), &o, end_marker).unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    #[test]
    fn decodes_the_lc_lp_pb_fitgirl_uses() {
        // lc8:lp4:pb4 (PES 2017 fg-01) and lc8:lp3:pb3 (FS17 fg-03), with a dictionary smaller
        // than the data so that the window wraps. Without an end marker the size is needed; with
        // one it isn't.
        let data = mixed(3 << 20, 11);
        for (lc, lp, pb) in [(8, 4, 4), (8, 3, 3)] {
            let p = LzmaParams { dict: 1 << 20, lc, lp, pb };
            let raw = encode(&data, &p, false);
            let mut out = Vec::new();
            decode(&p, &mut &raw[..], &mut out, Some(data.len() as u64)).unwrap();
            assert!(out == data, "lc{lc}:lp{lp}:pb{pb}, known size");
            let raw = encode(&data, &p, true);
            let mut out = Vec::new();
            decode(&p, &mut &raw[..], &mut out, None).unwrap();
            assert!(out == data, "lc{lc}:lp{lp}:pb{pb}, end marker");
            // With FreeArc's default lc3 it fails or decodes something else.
            let wrong = LzmaParams { lc: 3, ..p };
            let mut out = Vec::new();
            assert!(decode(&wrong, &mut &raw[..], &mut out, Some(data.len() as u64)).is_err() || out != data);
        }
        // lc > 8, lp > 4, pb > 4: no LZMA decoder takes them.
        let raw = encode(&data[..1000], &LzmaParams { dict: 1 << 20, lc: 3, lp: 0, pb: 2 }, true);
        for (lc, lp, pb) in [(9, 0, 2), (3, 5, 2), (3, 0, 5)] {
            assert!(decode(&LzmaParams { dict: 1 << 20, lc, lp, pb }, &mut &raw[..], &mut Vec::new(), None).is_err());
        }
    }

    #[test]
    fn matches_the_previous_decoder() {
        // Mixed data, compressed by lzma-rs (lc3 lp0 pb2, 13-byte .lzma header in front).
        let data = mixed(3 << 20, 7);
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
