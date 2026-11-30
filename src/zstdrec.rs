//! FitGirl's zstdrec (Resident Evil 2, Football Manager 2023) and oo2reck (Oodle Kraken data:
//! Sekiro, Red Dead Redemption 2, Stray, Frontier Paladin, ...), done inside arc-unpack.
//!
//! zstdrec stores the zstd frames of a game's data decompressed, and its decoder (`zstdrec.exe d`,
//! Free Pascal, reverse-engineered) compresses each one again with the repack's own libzstd.dll:
//! one `ZSTD_compress(dst, cap, src, size, level)` per record, with nothing carried between
//! records. It handles one group of records at a time with a barrier after each (groups hold the
//! frames of one 32 MB window of the original data), so it keeps about 6 cores busy and stops
//! reading its input while a group's last records compress, which stalls the stages before it.
//!
//! oo2reck (`oo2reck.exe d`, the same author's, reverse-engineered) is that program for Oodle's
//! Kraken: the same stream and barriers, one `OodleLZ_Compress(Kraken, src, size, dst, level)`
//! per record (no options, dictionary or scratch memory) with the repack's Oodle, the first of
//! oo2core_4, _5 and _6_win64.dll next to it, else oo2core_7_win64.dll; and its workers and its
//! writer wait in Sleep(1) and Sleep(10) loops.
//!
//! This reads the same stream and calls the same function in the same library (the output
//! depends on the library's version, so never another zstd or Oodle), on every core, keeping
//! several groups in flight, and writes the result in order. Oodle 2.8.1 and later also get a
//! caching allocator (`oodle_cache`).
//!
//! Stream (little-endian): groups until a count below 0. A group is `i32 count`; 0 means raw
//! data follows (`i32 n`, n bytes). Otherwise `count` x {`i8 level`, `i32 size`}, `i64 total`,
//! the records' data (`total` bytes, back to back), then `count + 1` gaps (`i32 n`, n bytes).
//! Its output: gap 0, record 0 compressed, gap 1, ..., gap `count`.
//!
//! oo2reck keeps a group's records in one buffer, writes each result back over its own record
//! there, and writes the results out of that buffer at the end. So a result longer than its
//! record (a record of a few bytes, or one that doesn't compress) lands on the next record's data
//! before that one is compressed (its threads take records in order; behind a slow record that's
//! a race, and oo2reck itself doesn't restore the same bytes twice), and the next results land on
//! its tail. Checked against oo2reck.exe with Oodle 2.5.5 and 2.9.5. Here a group with such a
//! result is finished that way, in order (`overlap`). zstdrec's frames are smaller than their data.

use crate::stage::Stream;
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// zstdrec.exe (Resident Evil 2; the same file in Football Manager 2023).
const ZSTDREC: (u64, &str) = (538_611, "d44e72517845076dfe232a523252e33f2775399a19776ca2285a60051450b552");
/// oo2reck.exe (the same file in Sekiro, Red Dead Redemption 2, Stray, Frontier Paladin, ENTITY,
/// Mortal Shell II, REANIMAL, ...).
const OO2RECK: (u64, &str) = (545_222, "e3b6d931082d9eb9a5e9c66449884bdba44c9e64a63aa52294509a98b20950f6");
/// Record data read but not yet passed on, beyond which no new group is started (a group holds
/// at most 256 MB, or one bigger frame).
const BUDGET: u64 = 1 << 30;

/// A program done here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Zstdrec,
    Oo2reck,
}

impl Tool {
    /// The program's name.
    pub fn exe(self) -> &'static str {
        match self {
            Tool::Zstdrec => "zstdrec.exe",
            Tool::Oo2reck => "oo2reck.exe",
        }
    }
}

/// The program and the repack's library it uses, when `argv` is the known `zstdrec.exe d` or
/// `oo2reck.exe d` (both ends piped). `ARC_UNPACK_NO_ZSTDREC` and `ARC_UNPACK_NO_OO2RECK` leave
/// them to the program.
pub fn known(argv: &[String]) -> Option<(Tool, PathBuf)> {
    if argv.len() != 2 || argv[1] != "d" {
        return None;
    }
    let exe = Path::new(&argv[0]);
    let (tool, (size, hash), off) = match exe.file_name()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "zstdrec.exe" => (Tool::Zstdrec, ZSTDREC, "ARC_UNPACK_NO_ZSTDREC"),
        "oo2reck.exe" => (Tool::Oo2reck, OO2RECK, "ARC_UNPACK_NO_OO2RECK"),
        _ => return None,
    };
    if std::env::var_os(off).is_some() || std::fs::metadata(exe).ok()?.len() != size {
        return None;
    }
    // (Even when it is missing: then the stage says so.)
    let dll = match tool {
        Tool::Zstdrec => exe.with_file_name("libzstd.dll"),
        Tool::Oo2reck => oodle_dll(exe.parent().unwrap_or(Path::new(""))),
    };
    crate::tools::sha256_file(exe).is_ok_and(|h| crate::extract::hex(&h) == hash).then_some((tool, dll))
}

/// The Oodle library oo2reck loads: the first of oo2core_4, _5 and _6_win64.dll in its folder,
/// else oo2core_7_win64.dll (reverse-engineered: its OodleDLL.INIT).
fn oodle_dll(dir: &Path) -> PathBuf {
    ["oo2core_4_win64.dll", "oo2core_5_win64.dll", "oo2core_6_win64.dll"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
        .unwrap_or_else(|| dir.join("oo2core_7_win64.dll"))
}

type Compress = unsafe extern "C" fn(*mut u8, usize, *const u8, usize, i32) -> usize;
type IsError = unsafe extern "C" fn(usize) -> u32;
type Bound = unsafe extern "C" fn(usize) -> usize;

#[derive(Clone, Copy)]
struct Zstd {
    compress: Compress,
    is_error: Option<IsError>,
    bound: Option<Bound>,
}

/// Loads the library once per content (it stays loaded). The copy that is loaded lives outside
/// the run's temp folder: a loaded DLL can't be deleted or overwritten, and the next install
/// clears and refills that folder.
fn load(tool: Tool, dll: &Path) -> Result<Codec> {
    static LOADED: Mutex<Vec<(String, Codec)>> = Mutex::new(Vec::new());
    let hash = crate::extract::hex(&crate::tools::sha256_file(dll).with_context(|| format!("read {}", dll.display()))?);
    let mut loaded = LOADED.lock().unwrap();
    if let Some((_, c)) = loaded.iter().find(|(h, _)| *h == hash) {
        return Ok(*c);
    }
    let name = dll.file_name().ok_or_else(|| anyhow!("{} has no file name", dll.display()))?.to_string_lossy().into_owned();
    let folder = match tool {
        Tool::Zstdrec => "arc-unpack-libzstd",
        Tool::Oo2reck => "arc-unpack-oodle",
    };
    let dir = std::env::temp_dir().join(folder).join(&hash[..16]);
    let copy = dir.join(&name);
    if !crate::tools::sha256_file(&copy).is_ok_and(|h| crate::extract::hex(&h) == hash) {
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let part = dir.join(format!("{name}.{}.part", std::process::id()));
        std::fs::copy(dll, &part).with_context(|| format!("copy {}", dll.display()))?;
        // (Another arc-unpack may have put it there first, and may have it loaded.)
        if std::fs::rename(&part, &copy).is_err() {
            let _ = std::fs::remove_file(&part);
        }
        ensure!(crate::tools::sha256_file(&copy).is_ok_and(|h| crate::extract::hex(&h) == hash), "{} is not a copy of {}", copy.display(), dll.display());
    }
    let c = match tool {
        Tool::Zstdrec => Codec::Zstd(load_new(&copy)?),
        Tool::Oo2reck => Codec::Oodle(load_oodle(&copy)?),
    };
    loaded.push((hash, c));
    Ok(c)
}

type OodleCompress =
    unsafe extern "C" fn(i32, *const u8, isize, *mut u8, i32, *const std::ffi::c_void, *const std::ffi::c_void, *const std::ffi::c_void, *mut std::ffi::c_void, isize) -> isize;

#[derive(Clone, Copy)]
struct Oodle {
    compress: OodleCompress,
}

/// The repack's Oodle, with its imports from System32 first and never from arc-unpack's folder
/// (`helpers::load_codec`), and the caching allocator in it unless `ARC_UNPACK_NO_OODLE_CACHE`
/// is set (unused blocks kept up to an eighth of the RAM).
#[cfg(windows)]
fn load_oodle(dll: &Path) -> Result<Oodle> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let lib = crate::helpers::load_codec(dll).with_context(|| format!("can't load {}", dll.display()))?;
    // (It stays loaded, so its functions stay valid.)
    std::mem::forget(lib);
    let wide: Vec<u16> = std::path::absolute(dll)?.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path of a module loaded above and never unloaded.
    unsafe {
        let m = GetModuleHandleW(wide.as_ptr());
        ensure!(!m.is_null(), "{} isn't loaded", dll.display());
        let compress = GetProcAddress(m, c"OodleLZ_Compress".as_ptr().cast()).ok_or_else(|| anyhow!("{} has no OodleLZ_Compress", dll.display()))?;
        if std::env::var_os("ARC_UNPACK_NO_OODLE_CACHE").is_none() {
            let (_, total) = crate::guard::memory();
            crate::oodle_cache::install(m, (total / 8).max(256 << 20) as usize);
        }
        Ok(Oodle { compress: std::mem::transmute::<unsafe extern "system" fn() -> isize, OodleCompress>(compress) })
    }
}

#[cfg(not(windows))]
fn load_oodle(dll: &Path) -> Result<Oodle> {
    bail!("{}: Oodle needs Windows", dll.display())
}

impl Oodle {
    /// One record, as oo2reck compresses it: Kraken at the record's level, with no options,
    /// dictionary, long-range matcher or scratch memory (oo2reck passes the first 8 of Oodle
    /// 2.6's 10 arguments; scratch memory doesn't change the bytes). The buffer is as big as
    /// oo2reck's, twice the record or more, which doesn't change them either.
    fn record(&self, data: &[u8], level: i32) -> Result<Vec<u8>> {
        const KRAKEN: i32 = 8;
        let len = data.len();
        let mut out = vec![0u8; (2 * len).max(len + (64 << 10))];
        let null = std::ptr::null();
        // SAFETY: both buffers are valid for the lengths given; OodleLZ_Compress is thread-safe.
        let n = unsafe { (self.compress)(KRAKEN, data.as_ptr(), len as isize, out.as_mut_ptr(), level, null, null, null, std::ptr::null_mut(), 0) };
        ensure!((n > 0 && n as usize <= out.len()) || (len == 0 && n == 0), "Oodle failed on a {len}-byte record at level {level}");
        out.truncate(n as usize);
        out.shrink_to_fit();
        Ok(out)
    }
}

/// What compresses a record.
#[derive(Clone, Copy)]
enum Codec {
    Zstd(Zstd),
    Oodle(Oodle),
    /// For tests: results that may be longer than their record, as with oo2reck.
    #[cfg(test)]
    Fake(fn(&[u8], i32) -> Vec<u8>),
}

impl Codec {
    fn record(&self, data: &[u8], level: i32) -> Result<Vec<u8>> {
        match self {
            Codec::Zstd(z) => z.record(data, level),
            Codec::Oodle(o) => o.record(data, level),
            #[cfg(test)]
            Codec::Fake(f) => Ok(f(data, level)),
        }
    }

    /// Whether a result longer than its record lands on the records after it (oo2reck).
    fn overlaps(&self) -> bool {
        !matches!(self, Codec::Zstd(_))
    }
}

#[cfg(windows)]
fn load_new(dll: &Path) -> Result<Zstd> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path; the module is never unloaded, so its functions stay valid.
    unsafe {
        let m = LoadLibraryW(wide.as_ptr());
        ensure!(!m.is_null(), "can't load {}", dll.display());
        let compress = GetProcAddress(m, c"ZSTD_compress".as_ptr().cast()).ok_or_else(|| anyhow!("{} has no ZSTD_compress", dll.display()))?;
        let is_error = GetProcAddress(m, c"ZSTD_isError".as_ptr().cast());
        let bound = GetProcAddress(m, c"ZSTD_compressBound".as_ptr().cast());
        Ok(Zstd {
            compress: std::mem::transmute::<unsafe extern "system" fn() -> isize, Compress>(compress),
            is_error: is_error.map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, IsError>(f)),
            bound: bound.map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, Bound>(f)),
        })
    }
}

#[cfg(not(windows))]
fn load_new(dll: &Path) -> Result<Zstd> {
    bail!("{}: libzstd.dll needs Windows", dll.display())
}

impl Zstd {
    /// One record, as zstdrec compresses it. The buffer has zstd's worst-case room: with only
    /// the record's size, a frame a few bytes smaller than its data fails (zstd's bit writer
    /// keeps a margin), where zstdrec.exe's buffer, the largest record that worker has seen,
    /// nearly always has room. When the call succeeds, the room doesn't change the bytes.
    fn record(&self, data: &[u8], level: i32) -> Result<Vec<u8>> {
        let len = data.len();
        // SAFETY: a pure function of its argument.
        let bound = self.bound.map(|f| unsafe { f(len) }).filter(|&b| b >= len && b < len.saturating_mul(2).max(1 << 20));
        let mut out = vec![0u8; bound.unwrap_or(len + len / 128 + 1024).max(len + 1024)];
        // SAFETY: both buffers are valid for the lengths given; ZSTD_compress is thread-safe.
        let n = unsafe { (self.compress)(out.as_mut_ptr(), out.len(), data.as_ptr(), len, level) };
        let error = match self.is_error {
            // SAFETY: as above.
            Some(f) => unsafe { f(n) != 0 },
            None => n > out.len(),
        };
        // (The encoder keeps only frames smaller than their data.)
        ensure!(!error && n < len.max(1), "libzstd failed on a {len}-byte record at level {level}");
        out.truncate(n);
        out.shrink_to_fit();
        Ok(out)
    }
}

enum Item {
    Bytes(Vec<u8>),
    /// A record's result, by id, how much of the budget it holds, and the last id of its group.
    Record(u64, u64, u64),
}

#[derive(Default)]
struct Shared {
    /// Records to compress: (id, level, data).
    jobs: VecDeque<(u64, i32, Vec<u8>)>,
    results: HashMap<u64, Vec<u8>>,
    /// The records themselves (level, data) until passed on, where results can overlap (oo2reck).
    inputs: HashMap<u64, (i32, Vec<u8>)>,
    /// Results already finished as overlapping ones (`overlap`).
    finished: HashSet<u64>,
    /// The output, in order, as far as the stream has been read.
    items: VecDeque<Item>,
    /// Record bytes read but not yet passed on.
    pending: u64,
    read_all: bool,
    failed: Option<String>,
}

struct Coord {
    s: Mutex<Shared>,
    cv: Condvar,
    /// How far ahead the reader may get (`budget`).
    budget: u64,
}

/// The read-ahead budget: 1 GiB, at most a quarter of the free RAM and an eighth of a RAM
/// limit, never below one group (256 MB; a group still starts alone when nothing is held).
fn budget() -> u64 {
    let (free, _) = crate::guard::memory();
    let mut b = BUDGET;
    if free > 0 {
        b = b.min(free / 4);
    }
    if let Some(limit) = crate::memlimit::get() {
        b = b.min(limit / 8);
    }
    b.max(256 << 20)
}

impl Coord {
    /// Waits until `n` more bytes fit in the budget (or nothing else is held), and takes them.
    fn reserve(&self, n: u64) -> Result<()> {
        let mut s = self.s.lock().unwrap();
        while s.pending > 0 && s.pending + n > self.budget && s.failed.is_none() {
            s = self.cv.wait(s).unwrap();
        }
        if let Some(f) = &s.failed {
            bail!("{f}");
        }
        s.pending += n;
        Ok(())
    }

    fn fail(&self, msg: String) {
        let mut s = self.s.lock().unwrap();
        if s.failed.is_none() {
            s.failed = Some(msg);
        }
        self.cv.notify_all();
    }
}

fn read_n(input: &mut Stream, n: usize) -> Result<Vec<u8>> {
    let mut b = vec![0u8; n];
    input.read_exact(&mut b).context("the stream ends early")?;
    Ok(b)
}

fn i32_at(input: &mut Stream) -> Result<i32> {
    Ok(i32::from_le_bytes(read_n(input, 4)?.try_into().unwrap()))
}

/// A loaded libzstd.dll or Oodle library.
pub struct Library(Codec);

/// Loads the repack's library for `tool` (before any input is read, so the original can run
/// instead).
pub fn open(tool: Tool, dll: &Path) -> Result<Library> {
    load(tool, dll).map(Library)
}

/// Restores a zstdrec or oo2reck stream with the library on `workers` threads.
/// `run_thread` starts the block's threads; `report` gets each worker's CPU and wall seconds.
pub fn run(
    lib: &Library,
    input: Stream,
    workers: usize,
    run_thread: impl Fn(String, Box<dyn FnOnce() -> Result<()> + Send>),
    report: impl Fn(f64, f64) + Send + Sync + 'static,
) -> Stream {
    let z = lib.0;
    let coord = Arc::new(Coord { s: Mutex::new(Shared::default()), cv: Condvar::new(), budget: budget() });
    {
        let coord = coord.clone();
        run_thread(
            "records (reader)".into(),
            Box::new(move || {
                let r = read_groups(input, &coord);
                if let Err(e) = &r {
                    coord.fail(format!("{e:#}"));
                }
                r
            }),
        );
    }
    let report = Arc::new(report);
    for w in 0..workers.max(1) {
        let (coord, report) = (coord.clone(), report.clone());
        std::thread::Builder::new()
            .name(format!("records {w}"))
            .spawn(move || {
                let (t0, c0) = (std::time::Instant::now(), crate::perf::thread_cpu_seconds());
                compress_jobs(&coord, z);
                if let (Some(c0), Some(c1)) = (c0, crate::perf::thread_cpu_seconds()) {
                    report(c1 - c0, t0.elapsed().as_secs_f64());
                }
            })
            .expect("spawn thread");
    }
    Box::new(Output { coord, codec: z, cur: Vec::new(), off: 0, release: 0 })
}

fn read_groups(mut input: Stream, coord: &Coord) -> Result<()> {
    let mut id = 0u64;
    loop {
        let count = i32_at(&mut input)?;
        if count < 0 {
            break;
        }
        if count == 0 {
            let n = i32_at(&mut input)?;
            ensure!(n >= 0, "a negative raw length in the stream");
            // In pieces, each within the budget: everything before it is already passed on or
            // ready to be, so the wait always ends.
            let mut left = n as usize;
            while left > 0 {
                let k = left.min(8 << 20);
                coord.reserve(k as u64)?;
                let data = read_n(&mut input, k)?;
                coord.s.lock().unwrap().items.push_back(Item::Bytes(data));
                coord.cv.notify_all();
                left -= k;
            }
            continue;
        }
        ensure!(count <= 1 << 20, "implausible record count {count}");
        let table = read_n(&mut input, 5 * count as usize)?;
        let recs: Vec<(i32, u64)> = table
            .chunks_exact(5)
            .map(|c| (c[0] as i8 as i32, i32::from_le_bytes(c[1..5].try_into().unwrap())))
            .map(|(level, size)| (level, size.max(-1) as i64 as u64))
            .collect();
        ensure!(recs.iter().all(|&(_, size)| size <= i32::MAX as u64), "a negative record size in the stream");
        let total = i64::from_le_bytes(read_n(&mut input, 8)?.try_into().unwrap());
        let sum: u64 = recs.iter().map(|r| r.1).sum();
        ensure!(total >= 0 && total as u64 == sum, "a group of {sum} bytes says {total}");
        // A new group only within the budget (or when nothing else is in flight).
        coord.reserve(sum)?;
        let first = id;
        for &(level, size) in &recs {
            let data = read_n(&mut input, size as usize)?;
            coord.s.lock().unwrap().jobs.push_back((id, level, data));
            coord.cv.notify_all();
            id += 1;
        }
        // (A group's gaps join the budget without waiting: its records can't be passed on
        // before them. They cover one 32 MB window of the original data.)
        let (mut items, mut gaps) = (Vec::with_capacity(2 * recs.len() + 1), 0u64);
        for (i, &(_, size)) in recs.iter().enumerate() {
            let n = i32_at(&mut input)?;
            ensure!(n >= 0, "a negative gap length in the stream");
            items.push(Item::Bytes(read_n(&mut input, n as usize)?));
            items.push(Item::Record(first + i as u64, size, first + recs.len() as u64 - 1));
            gaps += n as u64;
        }
        let n = i32_at(&mut input)?;
        ensure!(n >= 0, "a negative gap length in the stream");
        items.push(Item::Bytes(read_n(&mut input, n as usize)?));
        gaps += n as u64;
        let mut s = coord.s.lock().unwrap();
        s.pending += gaps;
        s.items.extend(items);
        coord.cv.notify_all();
    }
    let mut s = coord.s.lock().unwrap();
    s.read_all = true;
    coord.cv.notify_all();
    Ok(())
}

fn compress_jobs(coord: &Coord, z: Codec) {
    loop {
        let (id, level, data) = {
            let mut s = coord.s.lock().unwrap();
            loop {
                if s.failed.is_some() {
                    return;
                }
                if let Some(j) = s.jobs.pop_front() {
                    break j;
                }
                if s.read_all {
                    return;
                }
                s = coord.cv.wait(s).unwrap();
            }
        };
        match z.record(&data, level) {
            Ok(out) => {
                let mut s = coord.s.lock().unwrap();
                s.results.insert(id, out);
                if z.overlaps() {
                    s.inputs.insert(id, (level, data));
                }
                drop(s);
                coord.cv.notify_all();
            }
            Err(e) => return coord.fail(format!("{e:#}")),
        }
    }
}

/// oo2reck's results for a group's records from the first one whose result is longer than its
/// data on, as `recs` (level, data, result on its own): in order, each record compressed from the
/// group's buffer as the results before it left it, and each result read back from that buffer
/// once all of them are written over it (see the module's notes).
fn overlap(codec: &Codec, recs: Vec<(i32, Vec<u8>, Vec<u8>)>) -> Result<Vec<Vec<u8>>> {
    let mut buf = Vec::with_capacity(recs.iter().map(|r| r.1.len()).sum());
    for r in &recs {
        buf.extend_from_slice(&r.1);
    }
    let mut spans = Vec::with_capacity(recs.len());
    let mut at = 0;
    for (level, data, alone) in recs {
        let len = data.len();
        let out = if buf[at..at + len] == data[..] { alone } else { codec.record(&buf[at..at + len], level)? };
        if buf.len() < at + out.len() {
            buf.resize(at + out.len(), 0);
        }
        buf[at..at + out.len()].copy_from_slice(&out);
        spans.push((at, out.len()));
        at += len;
    }
    Ok(spans.into_iter().map(|(a, n)| buf[a..a + n].to_vec()).collect())
}

/// The restored stream, in order.
struct Output {
    coord: Arc<Coord>,
    codec: Codec,
    cur: Vec<u8>,
    off: usize,
    /// Budget bytes to give back once `cur` is passed on.
    release: u64,
}

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.off == self.cur.len() {
            let mut s = self.coord.s.lock().unwrap();
            if self.release > 0 {
                s.pending -= self.release;
                self.release = 0;
                self.coord.cv.notify_all();
            }
            loop {
                if let Some(f) = &s.failed {
                    return Err(io::Error::other(f.clone()));
                }
                match s.items.front() {
                    Some(Item::Bytes(_)) => {
                        let Some(Item::Bytes(b)) = s.items.pop_front() else { unreachable!() };
                        self.release = b.len() as u64;
                        self.cur = b;
                        break;
                    }
                    Some(&Item::Record(id, size, last)) => {
                        let long = self.codec.overlaps() && !s.finished.contains(&id) && s.results.get(&id).is_some_and(|r| r.len() as u64 > size);
                        if long {
                            // The rest of the group as oo2reck leaves it, once all its results are in.
                            if (id..=last).all(|i| s.results.contains_key(&i)) {
                                let recs: Vec<_> = (id..=last)
                                    .map(|i| {
                                        let (level, data) = s.inputs.remove(&i).unwrap_or_default();
                                        (level, data, s.results.remove(&i).unwrap_or_default())
                                    })
                                    .collect();
                                drop(s);
                                let done = overlap(&self.codec, recs);
                                s = self.coord.s.lock().unwrap();
                                match done {
                                    Ok(outs) => {
                                        for (i, out) in (id..).zip(outs) {
                                            s.results.insert(i, out);
                                            s.finished.insert(i);
                                        }
                                    }
                                    Err(e) => {
                                        if s.failed.is_none() {
                                            s.failed = Some(format!("{e:#}"));
                                        }
                                    }
                                }
                                self.coord.cv.notify_all();
                                continue;
                            }
                        } else if let Some(out) = s.results.remove(&id) {
                            s.items.pop_front();
                            s.inputs.remove(&id);
                            s.finished.remove(&id);
                            self.cur = out;
                            self.release = size;
                            break;
                        }
                    }
                    None if s.read_all && s.jobs.is_empty() => return Ok(0),
                    None => {}
                }
                s = self.coord.cv.wait(s).unwrap();
            }
            self.off = 0;
        }
        let n = buf.len().min(self.cur.len() - self.off);
        buf[..n].copy_from_slice(&self.cur[self.off..self.off + n]);
        self.off += n;
        Ok(n)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // Stops the reader and the workers if the stream wasn't read to the end.
        let mut s = self.coord.s.lock().unwrap();
        if s.failed.is_none() && !(s.read_all && s.items.is_empty()) {
            s.failed = Some("stopped".into());
        }
        self.coord.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Short records and ones starting with 0xFF grow (as Kraken's do), the rest shrink; every
    /// byte of the record and its level change the result.
    fn fake(data: &[u8], level: i32) -> Vec<u8> {
        let n = if data.len() < 8 || data.first() == Some(&0xFF) { data.len() + 3 } else { data.len() * 2 / 3 };
        let sum = data.iter().fold(level as u32, |a, &b| a.wrapping_mul(31).wrapping_add(b as u32));
        (0..n).map(|i| sum.wrapping_add(i as u32 * 7) as u8 ^ data.get(i % data.len().max(1)).copied().unwrap_or(0)).collect()
    }

    fn bytes(seed: &mut u32, n: usize) -> Vec<u8> {
        (0..n)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                *seed as u8
            })
            .collect()
    }

    #[test]
    fn records_overlap_as_in_oo2reck() {
        let mut seed = 7u32;
        let mut grow = bytes(&mut seed, 10_000);
        grow[0] = 0xFF;
        let groups: Vec<Vec<(i32, Vec<u8>)>> = vec![
            vec![(5, bytes(&mut seed, 50_000)), (3, bytes(&mut seed, 4)), (7, bytes(&mut seed, 30_000)), (2, grow), (1, bytes(&mut seed, 20_000)), (4, bytes(&mut seed, 6))],
            vec![(1, bytes(&mut seed, 10_000)), (2, bytes(&mut seed, 9_000))],
            vec![(9, bytes(&mut seed, 2)), (8, bytes(&mut seed, 1)), (6, bytes(&mut seed, 5_000))],
        ];
        let (mut stream, mut want, mut alone) = (Vec::new(), Vec::new(), Vec::new());
        for recs in &groups {
            stream.extend((recs.len() as i32).to_le_bytes());
            for (level, data) in recs {
                stream.push(*level as u8);
                stream.extend((data.len() as i32).to_le_bytes());
            }
            stream.extend((recs.iter().map(|r| r.1.len()).sum::<usize>() as i64).to_le_bytes());
            for (_, data) in recs {
                stream.extend(data);
            }
            // oo2reck: one buffer, each result written back over its record in turn, the
            // results read out of it at the end.
            let mut buf: Vec<u8> = recs.iter().flat_map(|r| r.1.clone()).collect();
            let mut spans = Vec::new();
            let mut at = 0;
            for (level, data) in recs {
                let out = fake(&buf[at..at + data.len()], *level);
                buf.resize(buf.len().max(at + out.len()), 0);
                buf[at..at + out.len()].copy_from_slice(&out);
                spans.push((at, out.len()));
                at += data.len();
            }
            for (i, &(a, n)) in spans.iter().enumerate() {
                let gap = bytes(&mut seed, 100 + i);
                stream.extend((gap.len() as i32).to_le_bytes());
                stream.extend(&gap);
                want.extend(&gap);
                alone.extend(&gap);
                want.extend(&buf[a..a + n]);
                alone.extend(fake(&recs[i].1, recs[i].0));
            }
            let gap = bytes(&mut seed, 33);
            stream.extend((gap.len() as i32).to_le_bytes());
            stream.extend(&gap);
            want.extend(&gap);
            alone.extend(&gap);
        }
        let raw = bytes(&mut seed, 1234);
        stream.extend(0i32.to_le_bytes());
        stream.extend((raw.len() as i32).to_le_bytes());
        stream.extend(&raw);
        want.extend(&raw);
        alone.extend(&raw);
        stream.extend((-1i32).to_le_bytes());
        // (The records that grow do change what comes after them.)
        assert_ne!(want, alone);

        let threads = |label: String, f: Box<dyn FnOnce() -> Result<()> + Send>| {
            std::thread::Builder::new().name(label).spawn(move || f().unwrap()).unwrap();
        };
        for workers in [1, 4] {
            let input: Stream = Box::new(io::Cursor::new(stream.clone()));
            let mut out = run(&Library(Codec::Fake(fake)), input, workers, threads, |_, _| {});
            let mut got = Vec::new();
            out.read_to_end(&mut got).unwrap();
            assert!(got == want, "{workers} workers");
        }
    }

    #[test]
    fn oo2reck_takes_the_first_oodle_it_finds() {
        let dir = std::env::temp_dir().join(format!("arc-unpack-oodle-dll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(oodle_dll(&dir), dir.join("oo2core_7_win64.dll"));
        std::fs::write(dir.join("oo2core_6_win64.dll"), b"x").unwrap();
        assert_eq!(oodle_dll(&dir), dir.join("oo2core_6_win64.dll"));
        std::fs::write(dir.join("oo2core_5_win64.dll"), b"x").unwrap();
        std::fs::write(dir.join("oo2core_7_win64.dll"), b"x").unwrap();
        assert_eq!(oodle_dll(&dir), dir.join("oo2core_5_win64.dll"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_known_programs() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        // (Not there: never known.)
        assert!(known(&v(r"C:\nowhere\oo2reck.exe d")).is_none());
        assert!(known(&v(r"C:\nowhere\oo2recm.exe d")).is_none());
        assert!(known(&v(r"C:\nowhere\zstdrec.exe e")).is_none());
    }

    /// The real zstdrec: ZSTDREC_TEST=<stream>|<original data>|<libzstd.dll>.
    #[test]
    #[ignore]
    fn real_libzstd() {
        real(Tool::Zstdrec, "ZSTDREC_TEST");
    }

    /// The real oo2reck: OO2RECK_TEST=<stream>|<original data>|<oo2core_N_win64.dll>.
    #[test]
    #[ignore]
    fn real_oodle() {
        real(Tool::Oo2reck, "OO2RECK_TEST");
    }

    fn real(tool: Tool, var: &str) {
        let v = std::env::var(var).unwrap();
        let [stream, orig, dll]: [&str; 3] = v.split('|').collect::<Vec<_>>().try_into().unwrap();
        let threads = |label: String, f: Box<dyn FnOnce() -> Result<()> + Send>| {
            std::thread::Builder::new().name(label).spawn(move || f().unwrap()).unwrap();
        };
        let t = std::time::Instant::now();
        let input: Stream = Box::new(io::BufReader::new(std::fs::File::open(stream).unwrap()));
        let lib = open(tool, Path::new(dll)).unwrap();
        let mut out = run(&lib, input, 8, threads, |_, _| {});
        let mut got = Vec::new();
        out.read_to_end(&mut got).unwrap();
        let want = std::fs::read(orig).unwrap();
        println!("restored {} bytes in {:.1} s, original {}", got.len(), t.elapsed().as_secs_f64(), want.len());
        assert!(got == want);
    }
}
