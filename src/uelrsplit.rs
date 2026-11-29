//! Parallel decoding of FitGirl's cls-lzo1xl.dll streams.
//!
//! Unreal Engine 3 stores textures (.tfc) and packages (.upk) LZO1X-compressed, in chunks of
//! 128 KiB blocks. FitGirl's cls-lzo1xl.dll (Batman: Arkham Asylum GotY) restores them from the
//! raw data: it compresses every block again, the way the game's files were made, on one core
//! (LZO1X-999 at about 1.7 MB/s: Asylum's build steps spend 10 of their 11 minutes in it).
//!
//! Stream (reverse-engineered: ClsMain, op 4, the only one it has): `U E L R`, version 0x10, n
//! (the width of the chunk header's fields: 4 bytes with n = 0), the table's size (u32), the
//! table, then the data. The table is a list of records, which the DLL carries out in order:
//! - 0xFF, len (u32): the next len bytes of data, copied to the output as they are;
//! - any other type t, count (u16), for t = 9 a parameter (u16), then count + 1 blocks of
//!   (compressed size, uncompressed size), u32 each: the DLL writes UE3's chunk header (tag
//!   0x9E2A83C1, block size 0x20000, the two sums) and the block table, then compresses each
//!   block, its uncompressed size of data, to exactly its compressed size (type 8 with
//!   LZO1X-999, the others with an inline LZO1X-1 whose dictionary it fills with the type's
//!   constant for every block), and fails if one comes out at another size.
//!
//! After the last record the DLL returns: it reads nothing after the data the table names.
//!
//! No record depends on another (every block starts from fresh state), so this cuts the table
//! between records into parts, gives every part the header with its own records and their data,
//! decodes several parts at once with copies of the DLL (each in its own codec host), and passes
//! the outputs on in order. Big raw records are copied here, as the DLL copies them. A part must
//! come out at the size its records say; the CRC of every file is the final check. A stream that
//! doesn't parse goes to one copy of the DLL, as before, and so does the rest of one from a record
//! too big to hold.

use crate::bikzsplit::{Single, Stop, Worker};
use crate::stage::Stream;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// The cls-lzo1xl.dll of Batman: Arkham Asylum GotY (32-bit, 2017).
const CLS_LZO1XL: (u64, &str) = (38_400, "465b659427800d6bc087887243f8ec450cee38196ee09b9422febe1127592a9d");
const MAGIC: &[u8; 4] = b"UELR";
const VERSION: u8 = 0x10;
/// A bigger table isn't read here (Asylum's are 24-35 KB).
const TABLE_MAX: u64 = 64 << 20;
/// A part ends after this much work: data of type 8 (LZO1X-999) counts in full, other data at a
/// 64th (the inline compressor does hundreds of MB/s).
const PART_WORK: u64 = 4 << 20;
const LIGHT: u64 = 64;
/// At most this much data in one part, of any type.
const PART_MAX: u64 = 64 << 20;
/// A raw record at least this big is copied here, in pieces of at most `RAW_PIECE`.
const RAW_ALONE: u64 = 1 << 20;
const RAW_PIECE: u64 = 16 << 20;
/// A record with more data than this isn't held: one copy of the DLL does the rest.
const RECORD_MAX: u64 = 256 << 20;

/// Set after a split decode failed: later streams go to one copy of the DLL, as before.
static DISABLED: AtomicBool = AtomicBool::new(false);

/// cls-lzo1xl processes at once per stream: `ARC_UNPACK_LZO1XL_WORKERS`, else the hardware
/// threads (2 to 16; each takes one core and a few MB). 1 = don't split.
pub fn workers() -> usize {
    if DISABLED.load(Ordering::Relaxed) {
        return 1;
    }
    if let Some(n) = std::env::var("ARC_UNPACK_LZO1XL_WORKERS").ok().and_then(|v| v.trim().parse::<usize>().ok()) {
        return n.max(1);
    }
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 16)
}

/// Whether `dll` is the known cls-lzo1xl.dll.
pub fn known(dll: &Path) -> bool {
    dll.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("cls-lzo1xl.dll"))
        && std::fs::metadata(dll).is_ok_and(|m| m.len() == CLS_LZO1XL.0)
        && crate::stage::file_sha256(dll).as_deref() == Some(CLS_LZO1XL.1)
}

/// Parts being decoded plus output not yet passed on, before no more parts are handed out (the
/// part in turn always goes): as for cls-zstd.
fn budget() -> u64 {
    let (free, _) = crate::guard::memory();
    let mut b = (1u64 << 30).min(free / 4);
    if let Some(limit) = crate::memlimit::get() {
        b = b.min(limit / 8);
    }
    b.max(256 << 20)
}

/// One record of the table.
#[derive(Debug, Clone, PartialEq)]
struct Record {
    /// Its bytes in the table.
    start: usize,
    end: usize,
    /// 0xFF: copied as it is.
    raw: bool,
    /// Type 8 (LZO1X-999).
    heavy: bool,
    /// Data bytes it reads, and output bytes it writes.
    data: u64,
    out: u64,
}

/// The table's records, or why it doesn't parse as the DLL reads it.
fn parse_table(t: &[u8], n: u8) -> std::result::Result<Vec<Record>, String> {
    let w = (u64::from(n) + 1) * 4;
    let field = |i: usize, k: usize| t.get(i..i + k).ok_or_else(|| format!("the table ends inside a record (at byte {i})"));
    let u32_at = |i: usize| field(i, 4).map(|b| u64::from(u32::from_le_bytes(b.try_into().unwrap())));
    let mut recs = Vec::new();
    let mut i = 0usize;
    while i < t.len() {
        let start = i;
        let typ = t[i];
        i += 1;
        if typ == 0xFF {
            let len = u32_at(i)?;
            i += 4;
            recs.push(Record { start, end: i, raw: true, heavy: false, data: len, out: len });
            continue;
        }
        let blocks = u64::from(u16::from_le_bytes(field(i, 2)?.try_into().unwrap())) + 1;
        i += 2;
        if typ == 9 {
            field(i, 2)?;
            i += 2;
        }
        let (mut comp, mut uncomp) = (0u64, 0u64);
        for _ in 0..blocks {
            comp += u32_at(i)?;
            uncomp += u32_at(i + 4)?;
            i += 8;
        }
        recs.push(Record { start, end: i, raw: false, heavy: typ == 8, data: uncomp, out: 4 * w + blocks * 2 * w + comp });
    }
    Ok(recs)
}

enum Plan {
    /// A cls-lzo1xl stream: its header's first six bytes (magic, version, n), its table and
    /// records, then the data.
    Split { head: [u8; 6], table: Vec<u8>, records: Vec<Record>, rest: Stream },
    /// Something else: one copy of the DLL decodes it. The bytes already read are put back in
    /// front.
    Single { reason: String, replay: Stream },
}

/// Reads `n` more bytes onto `buf`; false if the stream ends first (what it had is in `buf`).
fn read_exact_into(input: &mut Stream, buf: &mut Vec<u8>, n: u64) -> io::Result<bool> {
    let got = input.by_ref().take(n).read_to_end(buf)? as u64;
    Ok(got == n)
}

fn probe(mut input: Stream) -> Result<Plan> {
    let mut got = Vec::with_capacity(10);
    let single = |reason: String, got: Vec<u8>, input: Stream| -> Result<Plan> { Ok(Plan::Single { reason, replay: Box::new(io::Cursor::new(got).chain(input)) }) };
    if !read_exact_into(&mut input, &mut got, 10)? {
        return single("shorter than its header".into(), got, input);
    }
    if &got[..4] != MAGIC {
        return single("not a UELR stream".into(), got, input);
    }
    if got[4] != VERSION || got[5] > 1 {
        return single(format!("version {:#x}, field width {} (known: 0x10, 0 or 1)", got[4], got[5]), got, input);
    }
    let tsize = u64::from(u32::from_le_bytes(got[6..10].try_into().unwrap()));
    if tsize > TABLE_MAX {
        return single(format!("a table of {tsize} bytes"), got, input);
    }
    if !read_exact_into(&mut input, &mut got, tsize)? {
        return single("it ends inside its table".into(), got, input);
    }
    match parse_table(&got[10..], got[5]) {
        Ok(records) => {
            let head: [u8; 6] = got[..6].try_into().unwrap();
            let table = got.split_off(10);
            Ok(Plan::Split { head, table, records, rest: input })
        }
        Err(why) => single(why, got, input),
    }
}

#[derive(Default)]
struct Shared {
    running: usize,
    /// Each item's output, once done.
    done: BTreeMap<u64, Vec<u8>>,
    /// The last item: the rest of the stream, for one copy of the DLL.
    rest: Option<(u64, Stream)>,
    next_out: u64,
    /// Input being decoded, plus output done or expected but not yet passed on.
    pending: u64,
    items: Option<u64>,
    failed: Option<String>,
}

struct Coord {
    s: Mutex<Shared>,
    cv: Condvar,
    stop: Stop,
}

impl Coord {
    fn fail(&self, msg: String) {
        let mut s = self.s.lock().unwrap();
        if s.failed.is_none() {
            s.failed = Some(msg);
        }
        self.cv.notify_all();
    }

    /// A block being torn down stops the split too, so it starts no process after the others
    /// were killed.
    fn check(&self, s: &mut Shared) {
        if self.stop.aborted.load(Ordering::Relaxed) && s.failed.is_none() {
            s.failed = Some("stopped".into());
            self.cv.notify_all();
        }
    }

    /// Waits for a change, or 200 ms (the stop flag is only set, never signalled).
    fn wait<'a>(&self, s: MutexGuard<'a, Shared>) -> MutexGuard<'a, Shared> {
        let mut s = self.cv.wait_timeout(s, Duration::from_millis(200)).unwrap().0;
        self.check(&mut s);
        s
    }
}

/// Decodes a cls-lzo1xl stream with one process per part (whole records), at most `max_workers`
/// at a time, started by `spawn`; big raw records are passed on here, and a stream that doesn't
/// parse goes to `single` (all of it). `abort` stops every process of the block (on any
/// failure); `stop` says it was stopped. The stream is read on its own thread only, so this
/// returns at once.
#[allow(clippy::too_many_arguments)]
pub fn run(
    input: Stream,
    max_workers: usize,
    spawn: impl Fn(u64) -> Result<Worker> + Send + 'static,
    single: Single,
    stop: Stop,
    abort: impl Fn() + Send + Sync + 'static,
    run_thread: impl Fn(String, Box<dyn FnOnce() -> Result<()> + Send>),
    label: &str,
) -> Result<Stream> {
    let coord = Arc::new(Coord { s: Mutex::new(Shared::default()), cv: Condvar::new(), stop });
    let abort: Arc<dyn Fn() + Send + Sync> = Arc::new(abort);
    let (coord2, abort2, label2) = (coord.clone(), abort.clone(), label.to_string());
    let budget = budget();
    let dispatcher = move || -> Result<()> {
        let r = match probe(input) {
            Ok(Plan::Split { head, table, records, rest }) => dispatch(&head, &table, &records, rest, max_workers, budget, &spawn, &coord2, &abort2, &label2),
            Ok(Plan::Single { reason, replay }) => {
                eprintln!("note: {label2}: not split ({reason}); one cls-lzo1xl decodes it");
                let mut s = coord2.s.lock().unwrap();
                s.rest = Some((0, replay));
                s.items = Some(1);
                coord2.cv.notify_all();
                Ok(())
            }
            Err(e) => Err(e),
        };
        if let Err(e) = &r {
            coord2.fail(format!("{e:#}"));
            abort2();
        }
        r
    };
    run_thread(format!("{label} (split)"), Box::new(dispatcher));
    Ok(Box::new(Output { coord, single, cur: None }))
}

/// One part as its process gets it: the header with the part's table, then its data.
struct Part {
    table: Vec<u8>,
    data: Vec<u8>,
    out: u64,
    work: u64,
}

#[allow(clippy::too_many_arguments)]
fn dispatch(
    head: &[u8; 6],
    table: &[u8],
    records: &[Record],
    mut input: Stream,
    max_workers: usize,
    budget: u64,
    spawn: &dyn Fn(u64) -> Result<Worker>,
    coord: &Arc<Coord>,
    abort: &Arc<dyn Fn() + Send + Sync>,
    label: &str,
) -> Result<()> {
    let mut item = 0u64;
    let mut part = Part { table: Vec::new(), data: Vec::new(), out: 0, work: 0 };
    let flush = |part: &mut Part, item: &mut u64| -> Result<()> {
        if part.table.is_empty() {
            return Ok(());
        }
        let p = std::mem::replace(part, Part { table: Vec::new(), data: Vec::new(), out: 0, work: 0 });
        let mut data = Vec::with_capacity(10 + p.table.len() + p.data.len());
        data.extend_from_slice(head);
        data.extend_from_slice(&(p.table.len() as u32).to_le_bytes());
        data.extend_from_slice(&p.table);
        data.extend_from_slice(&p.data);
        drop(p.data);
        let (inlen, expected) = (data.len() as u64, p.out);
        {
            let mut s = coord.s.lock().unwrap();
            loop {
                coord.check(&mut s);
                if let Some(f) = &s.failed {
                    bail!("{f}");
                }
                let room = s.pending + inlen + expected <= budget || *item == s.next_out;
                if room && s.running < max_workers {
                    s.running += 1;
                    s.pending += inlen + expected;
                    break;
                }
                s = coord.wait(s);
            }
        }
        let wk = match spawn(*item) {
            Ok(w) => w,
            Err(e) => {
                coord.s.lock().unwrap().running -= 1;
                return Err(e);
            }
        };
        let n = *item;
        let (coord3, abort3, mut output, wait) = (coord.clone(), abort.clone(), wk.output, wk.wait);
        std::thread::Builder::new()
            .name(format!("{label} part {n}"))
            .spawn(move || {
                let r = (|| -> Result<Vec<u8>> {
                    let mut out = Vec::with_capacity(expected as usize);
                    output.read_to_end(&mut out).context("reading cls-lzo1xl's output")?;
                    drop(output);
                    wait()?;
                    if out.len() as u64 != expected {
                        bail!("cls-lzo1xl part {n} came out at {} bytes; its records say {expected}", out.len());
                    }
                    Ok(out)
                })();
                match r {
                    Ok(out) => {
                        let mut s = coord3.s.lock().unwrap();
                        s.running -= 1;
                        s.done.insert(n, out);
                        coord3.cv.notify_all();
                    }
                    // Killed with the rest of the block (stopped, or another stage failed): that
                    // says nothing about the split. A copy that made no progress until the
                    // watchdog stopped the block may be one this split fed wrongly.
                    Err(_) if coord3.stop.aborted.load(Ordering::Relaxed) => {
                        if coord3.stop.stalled.load(Ordering::Relaxed) {
                            DISABLED.store(true, Ordering::Relaxed);
                        }
                        coord3.fail("stopped".into());
                    }
                    Err(e) => {
                        DISABLED.store(true, Ordering::Relaxed);
                        coord3.fail(format!("{e:#}"));
                        abort3();
                    }
                }
            })
            .expect("spawn thread");
        // Its input from its own thread, so the next part is gathered meanwhile.
        let (coord3, abort3, feed) = (coord.clone(), abort.clone(), wk.input);
        std::thread::Builder::new()
            .name(format!("{label} part {n} in"))
            .spawn(move || match feed(&data) {
                Ok(()) => {
                    let mut s = coord3.s.lock().unwrap();
                    s.pending -= inlen;
                    coord3.cv.notify_all();
                }
                // The process died or stopped reading: the output side reports it (a short
                // output fails its size check).
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    let mut s = coord3.s.lock().unwrap();
                    s.pending -= inlen;
                    coord3.cv.notify_all();
                }
                Err(e) => {
                    coord3.fail(format!("writing to cls-lzo1xl: {e}"));
                    abort3();
                }
            })
            .expect("spawn thread");
        *item += 1;
        Ok(())
    };
    // Passes data on as it is (a raw record), after the part before it.
    let emit = |data: Vec<u8>, item: &mut u64| -> Result<()> {
        let mut s = coord.s.lock().unwrap();
        coord.check(&mut s);
        while s.pending > 0 && s.pending + data.len() as u64 > budget && *item != s.next_out && s.failed.is_none() {
            s = coord.wait(s);
        }
        if let Some(f) = &s.failed {
            bail!("{f}");
        }
        s.pending += data.len() as u64;
        s.done.insert(*item, data);
        coord.cv.notify_all();
        *item += 1;
        Ok(())
    };
    let cut_short = || anyhow::anyhow!("the cls-lzo1xl stream ended before the data its table names");
    let mut rest_from = None;
    for (k, r) in records.iter().enumerate() {
        if r.raw && r.data >= RAW_ALONE {
            flush(&mut part, &mut item)?;
            let mut left = r.data;
            while left > 0 {
                let piece = left.min(RAW_PIECE);
                let mut d = Vec::new();
                if !read_exact_into(&mut input, &mut d, piece)? {
                    return Err(cut_short());
                }
                emit(d, &mut item)?;
                left -= piece;
            }
            continue;
        }
        if r.data > RECORD_MAX {
            rest_from = Some(k);
            break;
        }
        part.table.extend_from_slice(&table[r.start..r.end]);
        if !read_exact_into(&mut input, &mut part.data, r.data)? {
            return Err(cut_short());
        }
        part.out += r.out;
        part.work += if r.heavy { r.data } else { r.data / LIGHT };
        if part.work >= PART_WORK || part.data.len() as u64 >= PART_MAX {
            flush(&mut part, &mut item)?;
        }
    }
    flush(&mut part, &mut item)?;
    let mut s = coord.s.lock().unwrap();
    if let Some(k) = rest_from {
        // One copy of the DLL from this record on: the header with the rest of the table, then
        // the rest of the data, as if the stream were made of those records only.
        eprintln!("note: {label}: not split from record {} on ({} bytes of data); one cls-lzo1xl decodes the rest", k + 1, records[k].data);
        let tail = &table[records[k].start..];
        let mut pre = head.to_vec();
        pre.extend_from_slice(&(tail.len() as u32).to_le_bytes());
        pre.extend_from_slice(tail);
        s.rest = Some((item, Box::new(io::Cursor::new(pre).chain(input))));
        item += 1;
    }
    // (After the data its table names the DLL reads nothing: neither does this.)
    s.items = Some(item);
    coord.cv.notify_all();
    Ok(())
}

/// The decoded stream, item by item in order.
struct Output {
    coord: Arc<Coord>,
    single: Single,
    cur: Option<Box<dyn Read + Send>>,
}

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(r) = &mut self.cur {
                let n = r.read(buf)?;
                if n > 0 {
                    return Ok(n);
                }
                self.cur = None;
                let mut s = self.coord.s.lock().unwrap();
                s.next_out += 1;
                self.coord.cv.notify_all();
                continue;
            }
            let mut s = self.coord.s.lock().unwrap();
            loop {
                self.coord.check(&mut s);
                if let Some(f) = &s.failed {
                    return Err(io::Error::other(f.clone()));
                }
                let next = s.next_out;
                if s.items.is_some_and(|t| next >= t) {
                    return Ok(0);
                }
                if let Some(out) = s.done.remove(&next) {
                    s.pending -= out.len() as u64;
                    self.coord.cv.notify_all();
                    drop(s);
                    self.cur = Some(Box::new(io::Cursor::new(out)));
                    break;
                }
                if s.rest.as_ref().is_some_and(|(i, _)| *i == next) {
                    let (_, rest) = s.rest.take().unwrap();
                    drop(s);
                    let r = (self.single)(rest).map_err(|e| io::Error::other(format!("{e:#}")))?;
                    self.cur = Some(r);
                    break;
                }
                s = self.coord.wait(s);
            }
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // Stops the dispatcher if the stream wasn't read to the end.
        let mut s = self.coord.s.lock().unwrap();
        if s.failed.is_none() && !s.items.is_some_and(|t| s.next_out >= t) {
            s.failed = Some("stopped".into());
        }
        self.coord.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A stand-in for the DLL, as the module doc describes it, with a made-up compressor: each
    /// block's output is its compressed size of bytes, each its data's bytes summed with the
    /// block's type and position (so a part fed the wrong data or records comes out wrong).
    fn fake_decode(mut input: Stream) -> Vec<u8> {
        let mut h = Vec::new();
        if !read_exact_into(&mut input, &mut h, 10).unwrap() || &h[..4] != MAGIC {
            return b"not a stream".to_vec();
        }
        let n = h[5];
        let w = (usize::from(n) + 1) * 4;
        let tsize = u32::from_le_bytes(h[6..10].try_into().unwrap()) as u64;
        let mut t = Vec::new();
        read_exact_into(&mut input, &mut t, tsize).unwrap();
        let mut out = Vec::new();
        let mut i = 0;
        while i < t.len() {
            let typ = t[i];
            i += 1;
            if typ == 0xFF {
                let len = u32::from_le_bytes(t[i..i + 4].try_into().unwrap()) as u64;
                i += 4;
                let mut d = Vec::new();
                read_exact_into(&mut input, &mut d, len).unwrap();
                out.extend(d);
                continue;
            }
            let Some(c) = t.get(i..i + 2) else { return b"bad table".to_vec() };
            let blocks = usize::from(u16::from_le_bytes(c.try_into().unwrap())) + 1;
            i += 2 + if typ == 9 { 2 } else { 0 };
            if i + blocks * 8 > t.len() {
                return b"bad table".to_vec();
            }
            let sizes: Vec<(usize, usize)> = (0..blocks)
                .map(|b| {
                    let e = &t[i + b * 8..i + b * 8 + 8];
                    (u32::from_le_bytes(e[..4].try_into().unwrap()) as usize, u32::from_le_bytes(e[4..].try_into().unwrap()) as usize)
                })
                .collect();
            i += blocks * 8;
            let field = |v: u64, out: &mut Vec<u8>| {
                out.extend(v.to_le_bytes().iter().take(4));
                out.extend(std::iter::repeat_n(0, w - 4));
            };
            for v in [0x9E2A_83C1u64, 0x20000, sizes.iter().map(|s| s.0 as u64).sum(), sizes.iter().map(|s| s.1 as u64).sum()] {
                field(v, &mut out);
            }
            for &(a, b) in &sizes {
                field(a as u64, &mut out);
                field(b as u64, &mut out);
            }
            for (k, &(a, b)) in sizes.iter().enumerate() {
                let mut d = Vec::new();
                read_exact_into(&mut input, &mut d, b as u64).unwrap();
                let sum = d.iter().fold(0u8, |s, &x| s.wrapping_add(x));
                out.extend((0..a).map(|j| sum.wrapping_add(typ).wrapping_add(k as u8).wrapping_add(j as u8)));
            }
        }
        out
    }

    enum Rec {
        Raw(Vec<u8>),
        /// type, (compressed size, data) per block
        Chunk(u8, Vec<(u32, Vec<u8>)>),
    }

    fn stream(n: u8, recs: &[Rec]) -> Vec<u8> {
        let (mut t, mut d): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
        for r in recs {
            match r {
                Rec::Raw(b) => {
                    t.push(0xFF);
                    t.extend((b.len() as u32).to_le_bytes());
                    d.extend_from_slice(b);
                }
                Rec::Chunk(typ, blocks) => {
                    t.push(*typ);
                    t.extend(((blocks.len() - 1) as u16).to_le_bytes());
                    if *typ == 9 {
                        t.extend(0x1234u16.to_le_bytes());
                    }
                    for (a, b) in blocks {
                        t.extend(a.to_le_bytes());
                        t.extend((b.len() as u32).to_le_bytes());
                    }
                    for (_, b) in blocks {
                        d.extend_from_slice(b);
                    }
                }
            }
        }
        let mut s = MAGIC.to_vec();
        s.extend([VERSION, n]);
        s.extend((t.len() as u32).to_le_bytes());
        s.extend(t);
        s.extend(d);
        s
    }

    /// Records of every kind, with data big enough for several parts (and a raw record copied
    /// here).
    fn sample(n: u8) -> Vec<u8> {
        let bytes = |len: usize, seed: u8| -> Vec<u8> { (0..len).map(|i| (i as u8).wrapping_mul(31) ^ seed).collect() };
        let mut recs = Vec::new();
        for k in 0..40u8 {
            let typ = [8, 1, 8, 9, 0, 8, 2, 3][usize::from(k) % 8];
            let blocks: Vec<(u32, Vec<u8>)> = (0..(usize::from(k) % 5 + 1)).map(|b| (1000 + u32::from(k) * 7 + b as u32, bytes(131_072 - b * 999, k ^ b as u8))).collect();
            recs.push(Rec::Chunk(typ, blocks));
            recs.push(Rec::Raw(bytes(usize::from(k) * 100 + 1, k)));
        }
        recs.push(Rec::Raw(bytes((RAW_ALONE + 12_345) as usize, 7)));
        recs.push(Rec::Chunk(8, vec![(77, bytes(5000, 1))]));
        stream(n, &recs)
    }

    fn split(data: &[u8], workers: usize) -> (Result<Vec<u8>>, u64) {
        let spawned = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let sp = spawned.clone();
        let spawn = move |_| -> Result<Worker> {
            sp.fetch_add(1, Ordering::Relaxed);
            let (w, r) = crate::pipe::pipe(4);
            let (mut ow, or) = crate::pipe::pipe(4);
            let t = std::thread::spawn(move || {
                let out = fake_decode(Box::new(r));
                ow.write_all(&out).unwrap();
                ow.finish().unwrap();
            });
            Ok(Worker {
                input: Box::new(move |d| {
                    let mut w = w;
                    w.write_all(d)?;
                    w.finish()
                }),
                output: Box::new(or),
                wait: Box::new(move || t.join().map_err(|_| anyhow::anyhow!("stand-in panicked"))),
            })
        };
        let single: Single = Box::new(|s| Ok(Box::new(io::Cursor::new(fake_decode(s))) as Stream));
        let r = (|| {
            let input: Stream = Box::new(io::Cursor::new(data.to_vec()));
            let mut out = run(input, workers, spawn, single, Stop::default(), || {}, |_, f| {
                std::thread::spawn(f);
            }, "test")?;
            let mut v = Vec::new();
            out.read_to_end(&mut v)?;
            Ok(v)
        })();
        (r, spawned.load(Ordering::Relaxed))
    }

    #[test]
    fn split_output_is_the_single_output() {
        for n in [0, 1] {
            let s = sample(n);
            let whole = fake_decode(Box::new(io::Cursor::new(s.clone())));
            for workers in [1, 3, 16] {
                let (out, spawned) = split(&s, workers);
                assert_eq!(out.unwrap(), whole, "n {n}, {workers} workers");
                assert!(spawned >= 2, "several parts: {spawned}");
            }
        }
    }

    #[test]
    fn the_table_parses_as_the_dll_reads_it() {
        let s = sample(0);
        let tsize = u32::from_le_bytes(s[6..10].try_into().unwrap()) as usize;
        let recs = parse_table(&s[10..10 + tsize], 0).unwrap();
        assert_eq!(recs.len(), 82);
        let data: u64 = recs.iter().map(|r| r.data).sum();
        assert_eq!(10 + tsize as u64 + data, s.len() as u64);
        let out: u64 = recs.iter().map(|r| r.out).sum();
        assert_eq!(out, fake_decode(Box::new(io::Cursor::new(s.clone()))).len() as u64);
        // A record cut off by the table's end.
        assert!(parse_table(&s[10..10 + tsize - 3], 0).is_err());
    }

    #[test]
    fn other_streams_go_to_one_copy_whole() {
        for s in [b"UELQ\x10\x00\x00\x00\x00\x00rest".to_vec(), b"UELR\x11\x00\x00\x00\x00\x00".to_vec(), b"UEL".to_vec(), {
            // A table whose last record is cut short.
            let mut s = b"UELR\x10\x00\x05\x00\x00\x00".to_vec();
            s.extend([8, 0, 0, 1, 0]);
            s
        }] {
            let (out, spawned) = split(&s, 4);
            assert_eq!(out.unwrap(), fake_decode(Box::new(io::Cursor::new(s.clone()))));
            assert_eq!(spawned, 0);
        }
    }

    #[test]
    fn a_part_that_comes_out_wrong_fails_the_stream() {
        // A stand-in whose output is one byte short.
        let s = sample(0);
        let spawn = move |_| -> Result<Worker> {
            let (w, r) = crate::pipe::pipe(4);
            let (mut ow, or) = crate::pipe::pipe(4);
            let t = std::thread::spawn(move || {
                let mut out = fake_decode(Box::new(r));
                out.pop();
                ow.write_all(&out).unwrap();
                ow.finish().unwrap();
            });
            Ok(Worker {
                input: Box::new(move |d| {
                    let mut w = w;
                    w.write_all(d)?;
                    w.finish()
                }),
                output: Box::new(or),
                wait: Box::new(move || t.join().map_err(|_| anyhow::anyhow!("panicked"))),
            })
        };
        let single: Single = Box::new(|s| Ok(Box::new(io::Cursor::new(fake_decode(s))) as Stream));
        let mut out = run(Box::new(io::Cursor::new(s)), 4, spawn, single, Stop::default(), || {}, |_, f| {
            std::thread::spawn(f);
        }, "test")
        .unwrap();
        let mut v = Vec::new();
        let e = out.read_to_end(&mut v).unwrap_err();
        assert!(e.to_string().contains("its records say"), "{e}");
        DISABLED.store(false, Ordering::Relaxed);
    }
}
