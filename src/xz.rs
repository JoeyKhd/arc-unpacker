//! FitGirl's `lzma2` method, decoded inside arc-unpack instead of by the repack's 7-Zip.
//!
//! The repacks that use it (Farming Simulator 17 and 22, Pro Evolution Soccer 2017, Call of Duty:
//! Black Ops) define it in arc.ini as `unpackcmd = lzma2.dll x -txz -an -y -si -so <stdin>
//! <stdout>` with `header = 0`: lzma2.dll is the 7-Zip 15.14 console renamed ("7-Zip [32] 15.14",
//! OriginalFilename 7z.exe), the 7z.dll 15.14 beside it does the decoding, and the stage's data is
//! one xz stream. FitGirl's have no check, one block without size fields and a 512 MB
//! dictionary (FS17 setup-fitgirl-02, -04 and -05 all start `FD 37 7A 58 5A 00 00 00`, then the
//! block header `02 00 21 01 22 00 00 00`). FS22's fg-03.bin is 11.4 GB of it, decoded on one core
//! while the block's other stage waits: "lzma2: 176s cpu / 187s wall (0.9 cores)", with the
//! install's step 11 waiting 135.5 s for it (bench log of 2026-11-28 21:15). That 7-Zip is a
//! 32-bit build with the C decode loop; the x64 assembly loop came in 7-Zip 18.03.
//!
//! This decodes the same stream with the LZMA SDK 25.01's LZMA2 decoder (Lzma2Dec.c over
//! LzmaDec.c, on x64 its assembly loop; src/lzma_sdk.c), and reads the xz container around it as
//! 7-Zip 15.14 does (C/XzDec.c of 2015-11-09, XzUnpacker_Code, driven by
//! CPP/7zip/Archive/XzHandler.cpp's CDecoder::Decode as `x -si -so` runs it), so that it decodes
//! what that 7-Zip decodes, to the same bytes, and fails where it fails (exits with 2):
//! - one or more streams, each followed by stream padding: zero bytes, a multiple of 4. The input
//!   must end there; anything else after a stream (another stream that doesn't start right,
//!   padding that isn't a multiple of 4) is an error, as 7-Zip's "data after the end" is;
//! - a stream header: the magic, flags of at most 0x0F (one check type and nothing else), their
//!   CRC-32;
//! - blocks: a header of 4 x its first byte + 4 bytes with its CRC-32; the flags' filter count;
//!   the compressed and uncompressed sizes when the flags have them, read but not compared with
//!   the block (15.14 doesn't); the other flag bits not looked at (nor are they by 15.14); zeros
//!   after the filters. The LZMA2 data up to its end marker, zero padding to a multiple of 4 of
//!   it, the check: CRC-32, CRC-64 or SHA-256 compared, any other check type's bytes skipped;
//! - the index: the block count and every block's (unpadded, uncompressed) size byte for byte as
//!   the blocks gave them, zero padding, its CRC-32; the footer: the index size, the flags, their
//!   CRC-32, `YZ`.
//!
//! Each block's LZMA2 chunks are read by the SDK 25.01's Lzma2Dec.c, whose rules match 15.14's
//! (Lzma2Dec.c of 2015-11-09) as far as a stream can tell: the first chunk of a block resets the
//! dictionary (control 01 or E0-FF), an LZMA chunk after 01 sets new properties (C0 and up),
//! properties with lc + lp at most 4, control bytes 03-7F refused, and an LZMA chunk must end
//! exactly at its sizes.
//!
//! The stage takes over only from exactly that 7-Zip (lzma2.dll and its 7z.dll, by SHA-256), run
//! exactly so (`known`). Every block must have LZMA2 alone as its filters: 7-Zip 15.14 also takes
//! delta and the branch filters in front of it, so `probe` leaves a stream whose first block has
//! any to that 7-Zip, as before, and a later block with them is an error here (7-Zip writes one
//! filter chain for a whole stream). `ARC_UNPACK_NO_XZ=1` leaves every such stage to the 7-Zip.
//!
//! testdata/xz holds streams made by tools/xz_vectors.py with Python's lzma module (liblzma), with
//! what 7-Zip 15.14 itself, FitGirl's lzma2.dll and 7z.dll, made of each: the tests below check
//! this decoder against it, then against lzma-rust2's LZMA2 decoder on streams made here.

use crate::stage::Stream;
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::io::{BufRead, Read, Write};
use std::path::Path;

/// FitGirl's lzma2.dll (7-Zip 15.14's 7z.exe, the same file in all four repacks) and the 7z.dll
/// it loads from its own folder: (size, SHA-256).
const SEVEN_ZIP: (u64, &str) = (265_728, "9f0a1984aaf5a7e150d0201545f7a1125abee2f8a49b4a2526cd0e326880b702");
const SEVEN_ZIP_DLL: (u64, &str) = (1_062_912, "6e7a2eca0582cb40f204b7be38e3bc3405571fbce322af2eeb902ff488e1ae5b");
/// arc.ini's switches for it, in its order.
const SWITCHES: [&str; 6] = ["x", "-txz", "-an", "-y", "-si", "-so"];

/// Whether `argv` (both ends piped, no flag byte) is FitGirl's 7-Zip 15.14 decoding xz from
/// stdin to stdout, exactly as arc.ini runs it.
pub fn known(argv: &[String]) -> bool {
    if std::env::var_os("ARC_UNPACK_NO_XZ").is_some() || !is_xz_command(argv) {
        return false;
    }
    let exe = Path::new(&argv[0]);
    is_file(exe, SEVEN_ZIP) && is_file(&exe.with_file_name("7z.dll"), SEVEN_ZIP_DLL)
}

fn is_xz_command(argv: &[String]) -> bool {
    argv.len() == 1 + SWITCHES.len() && argv[1..].iter().zip(SWITCHES).all(|(a, s)| a == s)
}

fn is_file(p: &Path, (len, sha): (u64, &str)) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.len() == len) && crate::stage::file_sha256(p).as_deref() == Some(sha)
}

/// What `probe` found at the start of the stage's data.
pub enum Probe {
    /// Decode it here (`decode`): the stream, read from its start again.
    Here(Stream),
    /// Leave it to the 7-Zip, with why, and the stream from its start.
    SevenZip { reason: String, replay: Stream },
}

/// The stream header and the biggest block header.
const HEAD: usize = 12 + 1024;

/// Reads the start of the stage's data: it is decoded here when it is an xz stream whose first
/// block, if it has one, has LZMA2 alone as its filters.
pub fn probe(mut input: Stream) -> Result<Probe> {
    let mut head = Vec::with_capacity(HEAD);
    input.by_ref().take(HEAD as u64).read_to_end(&mut head).context("reading the start of the xz stream")?;
    let verdict = first_block(&head);
    let replay: Stream = Box::new(std::io::Cursor::new(head).chain(input));
    Ok(match verdict {
        Ok(()) => Probe::Here(replay),
        Err(reason) => Probe::SevenZip { reason, replay },
    })
}

fn first_block(head: &[u8]) -> std::result::Result<(), String> {
    let Some(header) = head.get(..12) else { return Err("shorter than an xz stream header".into()) };
    stream_header(header, 0).map_err(|e| format!("{e:#}"))?;
    match head.get(12) {
        None => Err("nothing after the xz stream header".into()),
        // No block: the index.
        Some(0) => Ok(()),
        Some(&b) => {
            let h = head.get(12..12 + usize::from(b) * 4 + 4).ok_or("the first xz block header is cut short")?;
            let block = block_header(h).map_err(|e| format!("{e:#}"))?;
            block.lzma2_prop().map(|_| ()).ok_or_else(|| format!("its first block has the filters {}", block.describe()))
        }
    }
}

/// The CRC-32 of xz (and zip, zlib).
fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

/// Reads a stream header (12 bytes). `streams` is how many came before, for the message.
/// Returns the stream flags (Xz_ParseHeader: their CRC, then at most 0x0F).
fn stream_header(h: &[u8], streams: u64) -> Result<u16> {
    // (After the first stream 7-Zip counts anything that isn't one as data after the end.)
    let what = if streams == 0 { "not an xz stream" } else { "data after the end of the xz stream" };
    ensure!(h[..6] == *b"\xFD7zXZ\x00", "{what}");
    ensure!(crc32(&h[6..8]) == le32(&h[8..12]), "{what} (stream header CRC mismatch)");
    let flags = u16::from_be_bytes([h[6], h[7]]);
    ensure!(flags <= 0x0F, "xz: unsupported stream flags {flags:#06x}");
    Ok(flags)
}

/// The size of a check (XzFlags_GetCheckSize): none, then 4, 8, 16, 32, 64 bytes for each three
/// types.
fn check_size(flags: u16) -> usize {
    match flags & 0x0F {
        0 => 0,
        t => 4 << ((t - 1) / 3),
    }
}

/// An xz variable-length integer (Xz_ReadVarInt): at most 9 bytes, of which there are `b.len()`;
/// a 0 byte can't end one of more than one byte. Returns the value and its length.
fn varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &c) in b.iter().take(9).enumerate() {
        v |= u64::from(c & 0x7F) << (7 * i);
        if c & 0x80 == 0 {
            return (c != 0 || i == 0).then_some((v, i + 1));
        }
    }
    None
}

fn write_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// The dictionary an LZMA2 dictionary byte (0-40) gives (Lzma2Dec_GetOldProps).
fn dict_size(prop: u8) -> u32 {
    if prop == 40 { u32::MAX } else { (2 | u32::from(prop & 1)) << (prop / 2 + 11) }
}

/// A block's filters, in the order of the header (id, properties).
struct BlockHeader {
    filters: Vec<(u64, Vec<u8>)>,
}

impl BlockHeader {
    /// The LZMA2 dictionary byte, when LZMA2 is the one filter.
    fn lzma2_prop(&self) -> Option<u8> {
        match self.filters.as_slice() {
            [(0x21, p)] if p.len() == 1 => Some(p[0]),
            _ => None,
        }
    }

    fn describe(&self) -> String {
        self.filters.iter().map(|(id, p)| format!("{id:#x} ({} property bytes)", p.len())).collect::<Vec<_>>().join(" + ")
    }
}

/// Reads a block header (XzBlock_Parse), all `4 x h[0] + 4` bytes of it with its CRC.
fn block_header(h: &[u8]) -> Result<BlockHeader> {
    let size = usize::from(h[0]) * 4;
    ensure!(crc32(&h[..size]) == le32(&h[size..]), "xz: block header CRC mismatch");
    let bad = || anyhow!("xz: bad block header");
    let mut pos = 1;
    let flags = h[pos];
    pos += 1;
    let field = |pos: &mut usize| -> Result<u64> {
        let (v, n) = varint(&h[*pos..size]).ok_or_else(bad)?;
        *pos += n;
        Ok(v)
    };
    if flags & 0x40 != 0 {
        let packed = field(&mut pos)?;
        ensure!(packed != 0 && packed.checked_add(size as u64).is_some_and(|s| s < 1 << 63), "xz: bad compressed size in a block header");
    }
    if flags & 0x80 != 0 {
        field(&mut pos)?;
    }
    let mut filters = Vec::new();
    for _ in 0..(flags & 3) + 1 {
        let id = field(&mut pos)?;
        let len = field(&mut pos)?;
        ensure!(len <= (size - pos) as u64 && len <= 20, "xz: bad filter properties in a block header");
        let len = len as usize;
        filters.push((id, h[pos..pos + len].to_vec()));
        pos += len;
    }
    ensure!(h[pos..size].iter().all(|&b| b == 0), "xz: bad block header padding");
    Ok(BlockHeader { filters })
}

/// CRC-64 of xz (ECMA-182, reflected; XzCrc64.c), by slices of 8 bytes.
struct Crc64(u64);

static CRC64_TABLES: [[u64; 256]; 8] = {
    let mut t = [[0u64; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u64;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xC96C_5795_D787_0F42 } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut s = 1;
    while s < 8 {
        let mut i = 0;
        while i < 256 {
            t[s][i] = (t[s - 1][i] >> 8) ^ t[0][(t[s - 1][i] & 0xFF) as usize];
            i += 1;
        }
        s += 1;
    }
    t
};

impl Crc64 {
    fn new() -> Self {
        Crc64(!0)
    }

    fn update(&mut self, data: &[u8]) {
        let t = &CRC64_TABLES;
        let mut c = self.0;
        let (words, rest) = data.as_chunks::<8>();
        for w in words {
            let v = c ^ u64::from_le_bytes(*w);
            let b = |k: u32| ((v >> (8 * k)) & 0xFF) as usize;
            c = t[7][b(0)] ^ t[6][b(1)] ^ t[5][b(2)] ^ t[4][b(3)] ^ t[3][b(4)] ^ t[2][b(5)] ^ t[1][b(6)] ^ t[0][b(7)];
        }
        for &x in rest {
            c = t[0][((c ^ u64::from(x)) & 0xFF) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }

    fn finish(&self) -> u64 {
        !self.0
    }
}

/// A block's check (XzCheck): computed over what the block decodes to.
enum Check {
    /// No check, or a type 7-Zip 15.14 doesn't compute: its bytes are skipped.
    Skip,
    Crc32(crc32fast::Hasher),
    Crc64(Crc64),
    Sha256(sha2::Sha256),
}

impl Check {
    fn new(flags: u16) -> Self {
        use sha2::Digest;
        match flags & 0x0F {
            1 => Check::Crc32(crc32fast::Hasher::new()),
            4 => Check::Crc64(Crc64::new()),
            10 => Check::Sha256(sha2::Sha256::new()),
            _ => Check::Skip,
        }
    }

    fn update(&mut self, data: &[u8]) {
        use sha2::Digest;
        match self {
            Check::Skip => {}
            Check::Crc32(h) => h.update(data),
            Check::Crc64(h) => h.update(data),
            Check::Sha256(h) => h.update(data),
        }
    }

    /// The check's bytes as the stream stores them; None when it isn't computed.
    fn finish(self) -> Option<Vec<u8>> {
        use sha2::Digest;
        match self {
            Check::Skip => None,
            Check::Crc32(h) => Some(h.finalize().to_le_bytes().to_vec()),
            Check::Crc64(h) => Some(h.finish().to_le_bytes().to_vec()),
            Check::Sha256(h) => Some(h.finalize().to_vec()),
        }
    }
}

/// The input's next bytes (none at its end).
fn fill(input: &mut impl BufRead) -> Result<&[u8]> {
    loop {
        match input.fill_buf() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(anyhow::Error::new(e).context("reading the xz stream")),
            Ok(_) => break,
        }
    }
    // (Again, to hand the buffer out: it has it now, or is at the end.)
    input.fill_buf().context("reading the xz stream")
}

fn read_exact(input: &mut impl BufRead, buf: &mut [u8], what: &str) -> Result<()> {
    input.read_exact(buf).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => anyhow!("xz: the input ends inside {what}"),
        _ => anyhow::Error::new(e).context("reading the xz stream"),
    })
}

fn read_byte(input: &mut impl BufRead, what: &str) -> Result<u8> {
    let mut b = [0u8];
    read_exact(input, &mut b, what)?;
    Ok(b[0])
}

/// How much one decoder call puts out at most: it goes on to `output` straight from the window.
const CHUNK: usize = 1 << 20;

/// Decodes the xz data `input` holds, all of it, to `output`, as 7-Zip 15.14 does (see the
/// module's comment). Returns the number of bytes written.
pub fn decode(input: &mut impl BufRead, output: &mut impl Write) -> Result<u64> {
    let mut total = 0u64;
    let mut streams = 0u64;
    // (Kept from block to block while the dictionary byte stays the same.)
    let mut dec: Option<Lzma2Decoder> = None;
    loop {
        let mut h = [0u8; 12];
        read_exact(input, &mut h, "a stream header")?;
        let flags = stream_header(&h, streams)?;
        let check_len = check_size(flags);
        // Each block's (unpadded size, uncompressed size), as the index must have them.
        let mut records = Vec::new();
        let mut blocks = 0u64;
        loop {
            let first = read_byte(input, "a block header")?;
            if first == 0 {
                break;
            }
            let mut head = vec![0u8; usize::from(first) * 4 + 4];
            head[0] = first;
            read_exact(input, &mut head[1..], "a block header")?;
            let block = block_header(&head)?;
            let prop = block
                .lzma2_prop()
                .ok_or_else(|| anyhow!("xz: a block with the filters {}, which arc-unpack doesn't decode (ARC_UNPACK_NO_XZ=1 leaves it to the repack's 7-Zip)", block.describe()))?;
            let reuse = dec.as_ref().is_some_and(|d| d.prop == prop);
            if !reuse {
                // (The window goes before the next one is allocated.)
                drop(dec.take());
                dec = Some(Lzma2Decoder::new(prop)?);
            }
            let d = dec.as_mut().expect("a decoder for this block");
            if reuse {
                d.init();
            }
            let mut check = Check::new(flags);
            let (packed, unpacked) = lzma2_block(d, input, output, &mut check, total)?;
            total += unpacked;
            // Zero padding to a multiple of 4 of the LZMA2 data, then the check.
            for _ in 0..(4 - packed % 4) % 4 {
                ensure!(read_byte(input, "a block's padding")? == 0, "xz: block padding isn't zero");
            }
            let mut stored = vec![0u8; check_len];
            read_exact(input, &mut stored, "a block's check")?;
            if let Some(computed) = check.finish() {
                ensure!(computed == stored, "xz: the check of block {} doesn't match its data", blocks + 1);
            }
            write_varint(&mut records, packed + head.len() as u64 + check_len as u64);
            write_varint(&mut records, unpacked);
            blocks += 1;
        }
        // The index (its first byte, 0, read above): the block count, the records, padding, CRC.
        let mut index = vec![0u8];
        write_varint(&mut index, blocks);
        let count_end = index.len();
        index.extend_from_slice(&records);
        index.resize(index.len().next_multiple_of(4), 0);
        let mut stored = vec![0u8; index.len() + 4];
        read_exact(input, &mut stored[1..], "the index")?;
        ensure!(stored[..count_end] == index[..count_end], "xz: the index doesn't have {blocks} blocks");
        ensure!(stored[count_end..index.len()] == index[count_end..], "xz: the index doesn't match the blocks");
        ensure!(crc32(&stored[..index.len()]) == le32(&stored[index.len()..]), "xz: index CRC mismatch");
        let mut f = [0u8; 12];
        read_exact(input, &mut f, "the stream footer")?;
        ensure!(
            (u64::from(le32(&f[4..8])) + 1) << 2 == stored.len() as u64
                && crc32(&f[4..10]) == le32(&f[..4])
                && u16::from_be_bytes([f[8], f[9]]) == flags
                && f[10..] == *b"YZ",
            "xz: bad stream footer"
        );
        streams += 1;
        // Stream padding, then the end or the next stream.
        let mut zeros = 0u64;
        loop {
            let (n, all) = {
                let buf = fill(input)?;
                if buf.is_empty() {
                    ensure!(zeros.is_multiple_of(4), "xz: the input ends inside stream padding");
                    return Ok(total);
                }
                let n = buf.iter().take_while(|&&b| b == 0).count();
                (n, n == buf.len())
            };
            input.consume(n);
            zeros += n as u64;
            if !all {
                break;
            }
        }
        ensure!(zeros.is_multiple_of(4), "data after the end of the xz stream (stream padding that isn't a multiple of 4)");
    }
}

/// One block's LZMA2 data, up to and with its end marker. Returns the bytes it took (its
/// compressed size) and the bytes it put out. `before`: the output before it, for messages.
fn lzma2_block(dec: &mut Lzma2Decoder, input: &mut impl BufRead, output: &mut impl Write, check: &mut Check, before: u64) -> Result<(u64, u64)> {
    let (mut packed, mut unpacked) = (0u64, 0u64);
    loop {
        if dec.pos() == dec.len {
            dec.rewind();
        }
        let pos = dec.pos();
        let room = (dec.len - pos).min(CHUNK);
        let buf = fill(input)?;
        let at_end = buf.is_empty();
        let (used, status) = dec.decode(pos + room, buf).with_context(|| format!("xz: LZMA2 decode failed after {} bytes", before + unpacked))?;
        input.consume(used);
        packed += used as u64;
        let out = dec.written_since(pos);
        check.update(out);
        output.write_all(out)?;
        unpacked += out.len() as u64;
        match status {
            sdk::FINISHED_WITH_MARK => return Ok((packed, unpacked)),
            sdk::NEEDS_MORE_INPUT => ensure!(!at_end, "xz: the input ends inside a block, after {} bytes", before + unpacked),
            // (The SDK always gets on with room in the window, but never loop on nothing.)
            _ => ensure!(used > 0 || !out.is_empty(), "xz: LZMA2 decode made no progress after {} bytes", before + unpacked),
        }
    }
}

/// The C side: src/lzma_sdk.c, over the LZMA SDK's Lzma2Dec.c (built by build.rs).
mod sdk {
    use std::ffi::c_int;

    /// The SDK's CLzma2Dec, only ever behind a pointer.
    #[repr(C)]
    pub struct State {
        _opaque: [u8; 0],
    }

    // SRes (7zTypes.h).
    pub const SZ_OK: c_int = 0;
    pub const SZ_ERROR_DATA: c_int = 1;
    pub const SZ_ERROR_MEM: c_int = 2;
    pub const SZ_ERROR_UNSUPPORTED: c_int = 4;
    // ELzmaStatus (LzmaDec.h).
    pub const FINISHED_WITH_MARK: c_int = 1;
    pub const NEEDS_MORE_INPUT: c_int = 3;

    unsafe extern "C" {
        pub fn arcu_lzma2_new(prop: u8, dic: *mut u8, dic_size: usize, res: *mut c_int) -> *mut State;
        pub fn arcu_lzma2_init(p: *mut State);
        pub fn arcu_lzma2_decode(p: *mut State, dic_limit: usize, src: *const u8, src_len: *mut usize, status: *mut c_int) -> c_int;
        pub fn arcu_lzma2_pos(p: *const State) -> usize;
        pub fn arcu_lzma2_rewind(p: *mut State);
        pub fn arcu_lzma2_free(p: *mut State);
    }

    pub fn describe(res: c_int) -> String {
        match res {
            SZ_ERROR_DATA => "corrupt data".into(),
            SZ_ERROR_MEM => "out of memory".into(),
            SZ_ERROR_UNSUPPORTED => "unsupported dictionary size".into(),
            r => format!("LZMA SDK error {r}"),
        }
    }
}

/// The SDK's LZMA2 decoder and the window it decodes into.
struct Lzma2Decoder {
    state: std::ptr::NonNull<sdk::State>,
    /// The dictionary byte it was made for.
    prop: u8,
    /// Owns the window. It stays empty (capacity only): the decoder writes through `base`, and
    /// only bytes it has written are read back (`written_since`).
    _window: Vec<u8>,
    base: *mut u8,
    /// The window's size: the dictionary's, as 7-Zip allocates it (no size is known before the
    /// end). Windows commits it up front but gives it memory only as the decoder writes to it.
    len: usize,
}

impl Lzma2Decoder {
    fn new(prop: u8) -> Result<Self> {
        ensure!(prop <= 40, "xz: unsupported LZMA2 dictionary byte {prop}");
        let len = usize::try_from(dict_size(prop)).context("xz: the dictionary doesn't fit in memory")?;
        let mut window = Vec::new();
        window.try_reserve_exact(len).map_err(|_| anyhow!("xz: no memory for a {} MB dictionary", len >> 20))?;
        let base = window.as_mut_ptr();
        let mut res = sdk::SZ_OK;
        // SAFETY: `base` is `len` writable bytes, owned by `window`, which lives (and doesn't move
        // its buffer) as long as the state.
        let state = unsafe { sdk::arcu_lzma2_new(prop, base, len, &mut res) };
        let state = std::ptr::NonNull::new(state).ok_or_else(|| anyhow!("xz: the LZMA2 decoder can't start: {}", sdk::describe(res)))?;
        Ok(Lzma2Decoder { state, prop, _window: window, base, len })
    }

    /// Ready for the next block: the window from its start, a dictionary reset expected first.
    fn init(&mut self) {
        // SAFETY: a live state from arcu_lzma2_new.
        unsafe { sdk::arcu_lzma2_init(self.state.as_ptr()) }
    }

    /// Where the next decoded byte goes in the window. Every byte below it has been written.
    fn pos(&self) -> usize {
        // SAFETY: as in `init`.
        unsafe { sdk::arcu_lzma2_pos(self.state.as_ptr()) }
    }

    /// Starts the window over (it is full: the history wraps around).
    fn rewind(&mut self) {
        // SAFETY: as in `init`.
        unsafe { sdk::arcu_lzma2_rewind(self.state.as_ptr()) }
    }

    /// Decodes up to window position `limit` (from `pos()`, at most the window's end) from `src`.
    /// Returns the input bytes used and the ELzmaStatus.
    fn decode(&mut self, limit: usize, src: &[u8]) -> Result<(usize, std::ffi::c_int)> {
        assert!(self.pos() <= limit && limit <= self.len);
        let (mut used, mut status) = (src.len(), 0);
        // SAFETY: the SDK reads at most `used` bytes of `src` and writes the window only below
        // `limit`, which is inside it.
        let res = unsafe { sdk::arcu_lzma2_decode(self.state.as_ptr(), limit, src.as_ptr(), &mut used, &mut status) };
        if res != sdk::SZ_OK {
            bail!("{}", sdk::describe(res));
        }
        Ok((used, status))
    }

    /// The window from `from` to the current position.
    fn written_since(&self, from: usize) -> &[u8] {
        let to = self.pos();
        assert!(from <= to && to <= self.len);
        // SAFETY: every byte below `pos()` has been written by the decoder, and the window lives
        // as long as `self`.
        unsafe { std::slice::from_raw_parts(self.base.add(from), to - from) }
    }
}

impl Drop for Lzma2Decoder {
    fn drop(&mut self) {
        // SAFETY: the state came from arcu_lzma2_new and is freed once; it doesn't free the window.
        unsafe { sdk::arcu_lzma2_free(self.state.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sha256_hex(d: &[u8]) -> String {
        use sha2::Digest;
        crate::extract::hex(&sha2::Sha256::digest(d))
    }

    fn run(data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let n = decode(&mut &data[..], &mut out)?;
        assert_eq!(n, out.len() as u64);
        Ok(out)
    }

    /// `run` from a reader that hands over `cap` bytes at a time.
    fn run_in_pieces(data: &[u8], cap: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        decode(&mut std::io::BufReader::with_capacity(cap, data), &mut out)?;
        Ok(out)
    }

    fn testdata() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/xz")
    }

    /// testdata/xz/expected.tsv: what FitGirl's lzma2.dll and 7z.dll (7-Zip 15.14) made of each
    /// stream there, run as the repack's arc.ini runs them (tools/xz_vectors.py). This decodes what it
    /// decodes, to the same bytes, from reads of any size, and fails where it exits with 2: on
    /// wrong size fields, reserved check types and reserved block flags it decodes as that 7-Zip
    /// does, where liblzma refuses some of them.
    #[test]
    fn decodes_what_fitgirls_7zip_decodes_and_fails_where_it_fails() {
        let table = std::fs::read_to_string(testdata().join("expected.tsv")).unwrap();
        let mut seen = 0;
        for line in table.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let [name, _liblzma, code, len, sha] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
            let data = std::fs::read(testdata().join(format!("{name}.xz"))).unwrap();
            let ours = run(&data);
            for cap in [1, 7, 4096] {
                assert!(run_in_pieces(&data, cap).ok() == ours.as_ref().ok().cloned(), "{name}, read {cap} bytes at a time");
            }
            match (name, code) {
                // Delta or x86 in front of LZMA2: 7-Zip's to decode (`probe` leaves them to it).
                ("bcj-x86" | "delta", "0") => {
                    assert!(format!("{:#}", ours.unwrap_err()).contains("filters"), "{name}");
                    let Probe::SevenZip { reason, mut replay } = probe(Box::new(std::io::Cursor::new(data.clone()))).unwrap() else { panic!("{name}: decoded here") };
                    assert!(reason.contains("filters"), "{name}: {reason}");
                    let mut again = Vec::new();
                    replay.read_to_end(&mut again).unwrap();
                    assert!(again == data, "{name}: the 7-Zip gets other bytes");
                }
                (_, "0") => {
                    let out = ours.unwrap_or_else(|e| panic!("{name}: 7-Zip 15.14 decodes it, this fails: {e:#}"));
                    assert_eq!((out.len().to_string(), sha256_hex(&out)), (len.to_string(), sha.to_string()), "{name}");
                }
                _ => assert!(ours.is_err(), "{name}: 7-Zip 15.14 fails (exit code {code}), this decodes it"),
            }
            seen += 1;
        }
        assert_eq!(seen, 44);
    }

    /// The stream and block headers FS17's setup-fitgirl-02, -04 and -05 start with: no check,
    /// LZMA2 alone with a 512 MB dictionary, no size fields. Decoded here.
    #[test]
    fn fitgirls_headers() {
        let head: Vec<u8> = (0..24).map(|i| u8::from_str_radix(&"fd377a585a000000ff12d94102002101220000008240acdc"[2 * i..2 * i + 2], 16).unwrap()).collect();
        assert_eq!(stream_header(&head[..12], 0).unwrap(), 0);
        let block = block_header(&head[12..]).unwrap();
        assert_eq!(block.lzma2_prop(), Some(34));
        assert_eq!(dict_size(34), 512 << 20);
        assert_eq!(first_block(&head), Ok(()));
        let Probe::Here(mut replay) = probe(Box::new(std::io::Cursor::new(head.clone()))).unwrap() else { panic!("not decoded here") };
        let mut again = Vec::new();
        replay.read_to_end(&mut again).unwrap();
        assert_eq!(again, head);
        // A stream cut short, or no xz at all: 7-Zip says what is wrong, as before.
        for start in [&head[..20], &head[..12], &head[..5], b"not xz at all, no".as_slice()] {
            assert!(matches!(probe(Box::new(std::io::Cursor::new(start.to_vec()))).unwrap(), Probe::SevenZip { .. }), "{start:?}");
        }
        // The dictionary bytes: 4 KB at 0, 6 KB at 1, ..., 3 GB at 39, 4 GB - 1 at 40.
        assert_eq!((dict_size(0), dict_size(1), dict_size(39), dict_size(40)), (4096, 6144, 3 << 30, u32::MAX));
    }

    /// Only arc.ini's command line for that 7-Zip: `x -txz -an -y -si -so`, nothing more or less,
    /// and only that program.
    #[test]
    fn only_the_xz_command_line() {
        let argv = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(is_xz_command(&argv(r"C:\codecs\lzma2.dll x -txz -an -y -si -so")));
        for other in [
            r"C:\codecs\lzma2.dll x -txz -an -y -si",
            r"C:\codecs\lzma2.dll x -txz -an -y -si -so -mmt",
            r"C:\codecs\lzma2.dll e -txz -an -y -si -so",
            r"C:\codecs\lzma2.dll x -t7z -an -y -si -so",
            r"C:\codecs\lzma2.dll x -an -txz -y -si -so",
            r"C:\codecs\lzma2.dll",
        ] {
            assert!(!is_xz_command(&argv(other)), "{other}");
        }
        // Another program with those names and switches isn't it.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lzma2.dll"), b"MZ not 7-Zip").unwrap();
        std::fs::write(dir.path().join("7z.dll"), b"MZ not 7-Zip either").unwrap();
        let exe = dir.path().join("lzma2.dll").to_string_lossy().into_owned();
        assert!(!known(&[exe].into_iter().chain(SWITCHES.iter().map(|s| s.to_string())).collect::<Vec<_>>()));
    }

    #[test]
    fn crc64_is_xzs() {
        let mut c = Crc64::new();
        c.update(b"123456789");
        // CRC-64/XZ's check value.
        assert_eq!(c.finish(), 0x995D_C9BB_DF19_39FA);
        let data: Vec<u8> = (0..1000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let bytewise = |d: &[u8]| {
            let mut c = !0u64;
            for &b in d {
                c = CRC64_TABLES[0][((c ^ u64::from(b)) & 0xFF) as usize] ^ (c >> 8);
            }
            !c
        };
        for (from, to) in [(0, 0), (0, 1), (3, 11), (1, 1000), (7, 999), (0, 1000)] {
            let mut c = Crc64::new();
            c.update(&data[from..to]);
            assert_eq!(c.finish(), bytewise(&data[from..to]), "{from}..{to}");
        }
        let mut c = Crc64::new();
        for piece in data.chunks(13) {
            c.update(piece);
        }
        assert_eq!(c.finish(), bytewise(&data));
    }

    fn noise_bytes(len: usize, seed: u64) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    /// Words, runs of one byte and repeats; with `noise`, two stretches of 150 KB of noise among
    /// them, which an LZMA2 encoder stores as they are (chunks 02, then A0 for what follows).
    fn data(len: usize, seed: u64, noise: bool) -> Vec<u8> {
        if noise {
            let part = len / 5;
            return [data(part, seed, false), noise_bytes(150_000, seed), data(part, seed + 1, false), noise_bytes(150_000, seed + 2), data(part, seed + 3, false)].concat();
        }
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = |m: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % m
        };
        let words: Vec<Vec<u8>> = (0..50).map(|_| (0..2 + next(7)).map(|_| b'a' + next(26) as u8).collect()).collect();
        let mut out = Vec::new();
        while out.len() < len {
            match next(10) {
                1 => out.extend(std::iter::repeat_n(next(256) as u8, next(3000) as usize)),
                2 if out.len() > 5000 => {
                    let from = next(out.len() as u64 - 4000) as usize;
                    out.extend_from_within(from..from + next(4000) as usize);
                }
                _ => (0..next(400)).for_each(|_| {
                    out.extend_from_slice(&words[next(50) as usize]);
                    out.push(b' ');
                }),
            }
        }
        out.truncate(len);
        out
    }

    /// Raw LZMA2 by lzma-rust2's encoder (test builds have it: sevenz-rust2's "compress" turns it
    /// on). `chunk`: a dictionary reset every that many bytes.
    fn lzma2(data: &[u8], dict: u32, (lc, lp, pb): (u32, u32, u32), chunk: Option<u64>) -> Vec<u8> {
        let mut o = lzma_rust2::Lzma2Options::with_preset(1);
        (o.lzma_options.dict_size, o.lzma_options.lc, o.lzma_options.lp, o.lzma_options.pb) = (dict, lc, lp, pb);
        o.chunk_size = chunk.and_then(std::num::NonZeroU64::new);
        let mut w = lzma_rust2::Lzma2Writer::new(Vec::new(), o);
        w.write_all(data).unwrap();
        let lz = w.finish().unwrap();
        // lzma-rust2's own decoder reads it back.
        let mut back = Vec::new();
        lzma_rust2::Lzma2Reader::new(&lz[..], dict, None).read_to_end(&mut back).unwrap();
        assert!(back == data, "lzma-rust2 doesn't read its own LZMA2 back");
        lz
    }

    /// The kinds of LZMA2 chunks in `lz` and how many of each: control bytes 01 and 02, and the
    /// LZMA ones by their top three bits (80, A0, C0, E0).
    fn chunk_kinds(lz: &[u8]) -> BTreeMap<u8, usize> {
        let (mut p, mut kinds) = (0, BTreeMap::new());
        while lz[p] != 0 {
            let c = lz[p];
            let size = |at: usize| usize::from(u16::from_be_bytes([lz[p + at], lz[p + at + 1]])) + 1;
            let (kind, len) = if c < 0x80 { (c, 3 + size(1)) } else { (c & 0xE0, if c >= 0xC0 { 6 } else { 5 } + size(3)) };
            *kinds.entry(kind).or_insert(0) += 1;
            p += len;
        }
        kinds
    }

    /// The smallest dictionary byte for `dict`.
    fn prop_for(dict: u32) -> u8 {
        (0..=40).find(|&p| dict_size(p) >= dict).unwrap()
    }

    /// The check of `data` as xz stores it, computed here a byte at a time.
    fn check_of(check: u8, data: &[u8]) -> Vec<u8> {
        use sha2::Digest;
        match check {
            0 => Vec::new(),
            1 => crc32fast::hash(data).to_le_bytes().to_vec(),
            4 => {
                let mut c = !0u64;
                for &b in data {
                    c = CRC64_TABLES[0][((c ^ u64::from(b)) & 0xFF) as usize] ^ (c >> 8);
                }
                (!c).to_le_bytes().to_vec()
            }
            10 => sha2::Sha256::digest(data).to_vec(),
            _ => unreachable!(),
        }
    }

    /// An xz stream of blocks (data, its raw LZMA2, dictionary byte, with size fields).
    fn xz(blocks: &[(&[u8], &[u8], u8, bool)], check: u8) -> Vec<u8> {
        let flags = [0, check];
        let mut s = b"\xFD7zXZ\x00".to_vec();
        s.extend_from_slice(&flags);
        s.extend_from_slice(&crc32(&flags).to_le_bytes());
        let mut index = vec![0u8];
        write_varint(&mut index, blocks.len() as u64);
        for &(data, lz, prop, sizes) in blocks {
            let mut h = vec![0u8, if sizes { 0xC0 } else { 0 }];
            if sizes {
                write_varint(&mut h, lz.len() as u64);
                write_varint(&mut h, data.len() as u64);
            }
            h.extend_from_slice(&[0x21, 1, prop]);
            h.resize(h.len().next_multiple_of(4), 0);
            h[0] = (h.len() / 4) as u8;
            let crc = crc32(&h);
            h.extend_from_slice(&crc.to_le_bytes());
            let chk = check_of(check, data);
            s.extend_from_slice(&h);
            s.extend_from_slice(lz);
            s.resize(s.len() + (4 - lz.len() % 4) % 4, 0);
            s.extend_from_slice(&chk);
            write_varint(&mut index, (h.len() + lz.len() + chk.len()) as u64);
            write_varint(&mut index, data.len() as u64);
        }
        index.resize(index.len().next_multiple_of(4), 0);
        let crc = crc32(&index);
        index.extend_from_slice(&crc.to_le_bytes());
        s.extend_from_slice(&index);
        let mut f = ((index.len() / 4 - 1) as u32).to_le_bytes().to_vec();
        f.extend_from_slice(&flags);
        s.extend_from_slice(&crc32(&f).to_le_bytes());
        s.extend_from_slice(&f);
        s.extend_from_slice(b"YZ");
        s
    }

    /// Streams made here around lzma-rust2's LZMA2: stored chunks in the middle (02, then A0),
    /// dictionary resets in a block (E0 again), the lc/lp/pb extremes, windows of 4 KB to 1 MB that
    /// wrap, every check, size fields or none.
    #[test]
    fn decodes_lzma_rust2s_lzma2() {
        // (Noise only with dictionaries of 64 KB and up: lzma-rust2's encoder overflows storing a
        // chunk bigger than a 4 KB one, lz_encoder.rs:356 on the CI runner. The stored chunks
        // through a 4 KB window are made by hand below.)
        /// (Dictionary, lc/lp/pb, dictionary resets every that many bytes, with noise.)
        type Case = (u32, (u32, u32, u32), Option<u64>, bool);
        let cases: [Case; 6] = [
            (1 << 16, (3, 0, 2), None, true),
            (1 << 16, (0, 4, 4), None, true),
            (1 << 20, (4, 0, 0), None, true),
            (4096, (1, 3, 1), Some(10_000), false),
            (1 << 16, (3, 0, 2), Some(70_000), false),
            (1 << 16, (2, 2, 3), None, false),
        ];
        for (i, &(dict, lclppb, chunk, noise)) in cases.iter().enumerate() {
            // (lzma-rust2 resets the dictionary only once an LZMA chunk is full, at 64 KB packed,
            // some 300 KB of these words: those cases get more of them.)
            let d = data(if chunk.is_some() { 1_500_000 } else { 300_000 } + i * 12_345, i as u64 + 1, noise);
            let lz = lzma2(&d, dict, lclppb, chunk);
            let kinds = chunk_kinds(&lz);
            if noise {
                assert!(kinds.contains_key(&0x02) && kinds.contains_key(&0xA0), "case {i}: {kinds:x?}");
            }
            if chunk.is_some() {
                assert!(kinds.get(&0xE0).is_some_and(|&n| n > 1), "case {i}: {kinds:x?}");
            }
            for check in [0, 1, 4, 10] {
                let s = xz(&[(&d[..], &lz[..], prop_for(dict), check % 2 == 1)], check);
                assert!(run(&s).unwrap() == d, "case {i}, check {check}");
                assert!(run_in_pieces(&s, 7).unwrap() == d, "case {i}, check {check}, in pieces");
            }
        }
        // Blocks of another dictionary (a new decoder) and of the same one (started over), and
        // two streams with stream padding between and after them.
        let parts = [(data(50_000, 10, false), 4096u32), (data(150_000, 11, true), 1 << 16), (data(30_000, 12, false), 1 << 16)];
        let lzs: Vec<Vec<u8>> = parts.iter().map(|(d, dict)| lzma2(d, *dict, (3, 0, 2), None)).collect();
        let blocks: Vec<(&[u8], &[u8], u8, bool)> = parts.iter().zip(&lzs).enumerate().map(|(i, ((d, dict), lz))| (&d[..], &lz[..], prop_for(*dict), i == 1)).collect();
        let all: Vec<u8> = parts.iter().flat_map(|(d, _)| d.iter().copied()).collect();
        let one = xz(&blocks, 4);
        assert!(run(&one).unwrap() == all);
        let two = [one.clone(), vec![0; 8], xz(&blocks[..1], 10), vec![0; 4]].concat();
        let both = [&all[..], &parts[0].0[..]].concat();
        assert!(run(&two).unwrap() == both);
        assert!(run_in_pieces(&two, 3).unwrap() == both);
        // Stored chunks bigger than a 4 KB window (01, then 02), then a dictionary reset (E0):
        // made by hand, and read as lzma-rust2 reads them.
        let (n1, n2, text) = (noise_bytes(65_536, 3), noise_bytes(20_000, 5), data(30_000, 14, false));
        let mut lz = Vec::new();
        for (control, part) in [(1u8, &n1), (2, &n2)] {
            lz.push(control);
            lz.extend_from_slice(&((part.len() - 1) as u16).to_be_bytes());
            lz.extend_from_slice(part);
        }
        lz.extend_from_slice(&lzma2(&text, 4096, (3, 0, 2), None));
        let stored = [n1, n2, text].concat();
        let mut back = Vec::new();
        lzma_rust2::Lzma2Reader::new(&lz[..], 4096, None).read_to_end(&mut back).unwrap();
        assert!(back == stored);
        assert!(run(&xz(&[(&stored[..], &lz[..], prop_for(4096), false)], 4)).unwrap() == stored);
        // A block whose header gives a dictionary smaller than its matches reach (20 KB back,
        // in a 4 KB one): refused.
        let rep = data(20_000, 13, false).repeat(3);
        let far = lzma2(&rep, 1 << 16, (3, 0, 2), None);
        assert!(run(&xz(&[(&rep[..], &far[..], prop_for(1 << 16), false)], 1)).unwrap() == rep);
        assert!(run(&xz(&[(&rep[..], &far[..], prop_for(4096), false)], 1)).is_err());
    }

    /// The checks still run: on a stream with one, every byte changed and every cut makes an
    /// error (its LZMA2 data, the check, the headers', index's and footer's CRCs).
    #[test]
    fn every_changed_byte_and_every_cut_is_an_error() {
        let d = data(20_000, 20, false);
        let lz = lzma2(&d, 1 << 16, (3, 0, 2), None);
        for check in [1, 4, 10] {
            let s = xz(&[(&d[..], &lz[..], prop_for(1 << 16), true)], check);
            assert!(run(&s).unwrap() == d);
            for at in 0..s.len() {
                assert!(run(&s[..at]).is_err(), "check {check}, cut at {at}");
                let mut bad = s.clone();
                bad[at] ^= 1 << (at % 8);
                assert!(run(&bad).is_err(), "check {check}, byte {at} changed");
            }
        }
    }
}
