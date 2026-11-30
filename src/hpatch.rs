//! FitGirl's x5 steps (`x5 -s-2g <old> <diff> <new>`: HDiffPatch's hpatchz 2.5.3) done here, with
//! the MD5 of the new file computed while it is written (`patch_file`), and what tells that file
//! apart later (`FileIdentity`).
//!
//! The patcher is HDiffPatch 2.5.3's own (third_party/hdiffpatch-2.5.3, MIT): the same C code as
//! the x5.exe the repacks ship, built 64-bit. A patch's output is fixed by the old file and the
//! diff, byte for byte, and hpatchz writes it front to back (its output stream refuses any other
//! order: file_for_patch.h, `_write_file`), so the bytes are the same as x5.exe's and can be hashed
//! on their way to the disk. Only diffs with no compressor are done here (Beast of Reincarnation's
//! and the other x5 repacks': `HDIFF13&` and an empty name); any other goes to x5.exe.
//!
//! Why: arc-unpack's final file check reads back every file the MD5 list names that it didn't
//! hash as it wrote it. A file a tool wrote was read back in full at the end: Beast of
//! Reincarnation's 33.6 GB of patched .ucas files took about 50 s at 10% CPU there, after its last
//! step. Hashed while written, they needn't be read again (install.rs, `ScriptRunner::
//! trust_hashed_outputs`, decides when that holds).

use anyhow::{Context, Result, bail, ensure};
use std::ffi::{c_char, c_int, c_long, c_void};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use crate::tools::LeftToOriginal;

#[repr(C)]
struct StreamInput {
    handle: *mut c_void,
    size: u64,
    read: unsafe extern "C" fn(*mut c_void, u64, *mut u8, *mut u8) -> c_long,
}

#[repr(C)]
struct StreamOutput {
    handle: *mut c_void,
    size: u64,
    write: unsafe extern "C" fn(*mut c_void, u64, *const u8, *const u8) -> c_long,
}

/// hpatch_compressedDiffInfo (patch_types.h, hpatch_kMaxCompressTypeLength 256).
#[repr(C)]
struct DiffInfo {
    new_size: u64,
    old_size: u64,
    compressed_count: c_int,
    compress_type: [c_char; 257],
}

unsafe extern "C" {
    fn getCompressedDiffInfo(out: *mut DiffInfo, diff: *const StreamInput) -> c_int;
    fn patch_decompress_with_cache(out: *const StreamOutput, old: *const StreamInput, diff: *const StreamInput, plugin: *mut c_void, cache: *mut u8, cache_end: *mut u8) -> c_int;
}

/// A file read at any position (hpatchz's `TFileStreamInput`).
struct Reader {
    file: File,
    failed: bool,
}

unsafe extern "C" fn read_at(handle: *mut c_void, pos: u64, out: *mut u8, out_end: *mut u8) -> c_long {
    // SAFETY: `handle` is the `Reader` this stream was made with; patch.c asks for [out, out_end)
    // of its own buffer, under 2 GiB (its cache's parts).
    let r = unsafe { &mut *(handle as *mut Reader) };
    let len = (out_end as usize).saturating_sub(out as usize);
    let buf = unsafe { std::slice::from_raw_parts_mut(out, len) };
    let mut done = 0;
    while done < len {
        match read_some(&r.file, &mut buf[done..], pos + done as u64) {
            Ok(0) | Err(_) => {
                r.failed = true;
                return 0;
            }
            Ok(n) => done += n,
        }
    }
    len as c_long
}

#[cfg(windows)]
fn read_some(f: &File, buf: &mut [u8], pos: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, pos)
}

#[cfg(not(windows))]
fn read_some(f: &File, buf: &mut [u8], pos: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, pos)
}

/// Bytes per piece handed to the writing and hashing threads.
const PIECE: usize = 4 << 20;
/// Pieces in use at once (being filled, written or hashed).
const PIECES: usize = 6;

/// A piece of the output; back to the pool when both threads are done with it.
struct Piece {
    buf: Vec<u8>,
    back: SyncSender<Vec<u8>>,
}

impl Drop for Piece {
    fn drop(&mut self) {
        let _ = self.back.try_send(std::mem::take(&mut self.buf));
    }
}

/// The output: written front to back, each piece to the file on one thread and through MD5 on
/// another.
struct Writer {
    pos: u64,
    fill: Vec<u8>,
    pool: Receiver<Vec<u8>>,
    back: SyncSender<Vec<u8>>,
    to_disk: Option<SyncSender<Arc<Piece>>>,
    to_md5: Option<SyncSender<Arc<Piece>>>,
    failed: bool,
}

impl Writer {
    fn take(&mut self, data: &[u8]) -> bool {
        let mut data = data;
        while !data.is_empty() {
            if self.fill.capacity() == 0 {
                match self.pool.recv() {
                    Ok(mut b) => {
                        b.clear();
                        self.fill = b;
                    }
                    Err(_) => return false,
                }
            }
            let n = data.len().min(PIECE - self.fill.len());
            self.fill.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.fill.len() == PIECE && !self.send() {
                return false;
            }
        }
        true
    }

    /// Hands the filled piece to both threads.
    fn send(&mut self) -> bool {
        let buf = std::mem::take(&mut self.fill);
        if buf.is_empty() {
            self.fill = buf;
            return true;
        }
        let piece = Arc::new(Piece { buf, back: self.back.clone() });
        let (Some(disk), Some(md5)) = (&self.to_disk, &self.to_md5) else { return false };
        disk.send(piece.clone()).is_ok() && md5.send(piece).is_ok()
    }
}

unsafe extern "C" fn write_at(handle: *mut c_void, pos: u64, data: *const u8, data_end: *const u8) -> c_long {
    // SAFETY: `handle` is the `Writer` this stream was made with; [data, data_end) is patch.c's.
    let w = unsafe { &mut *(handle as *mut Writer) };
    let len = (data_end as usize).saturating_sub(data as usize);
    // Front to back only (hpatchz's own output refuses anything else).
    if w.failed || pos != w.pos {
        w.failed = true;
        return 0;
    }
    let data = unsafe { std::slice::from_raw_parts(data, len) };
    if !w.take(data) {
        w.failed = true;
        return 0;
    }
    w.pos += len as u64;
    len as c_long
}

/// What `patch_file` wrote: the new file's size and MD5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patched {
    pub size: u64,
    pub md5: [u8; 16],
}

/// hpatchz 2.5.3's smallest cache (kPatchCacheSize_min) and what it keeps beyond the old file's
/// size at most (kPatchCacheSize_bestmin).
const CACHE_MIN: usize = 1024 * 8;
const CACHE_BESTMIN: u64 = 1 << 21;

/// hpatchz 2.5.3's cache for its options (`-s-<size>`, `-s`, or none): digits with k, m or g
/// (KiB, MiB, GiB), at least `CACHE_MIN`; 128 MiB without a size (kPatchCacheSize_default). None
/// for any other option, or two.
pub fn x5_cache(options: &[&str]) -> Option<usize> {
    match options {
        [] | ["-s"] => Some(1 << 27),
        [o] => {
            let n = o.strip_prefix("-s-")?;
            let (digits, shift) = match n.char_indices().last()? {
                (i, 'k' | 'K') => (&n[..i], 10),
                (i, 'm' | 'M') => (&n[..i], 20),
                (i, 'g' | 'G') => (&n[..i], 30),
                _ => (n, 0),
            };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let v: usize = digits.parse().ok()?;
            Some(v.checked_mul(1 << shift)?.max(CACHE_MIN))
        }
        _ => None,
    }
}

/// `x5 -s-<cache> <old> <diff> <new>`: writes `new` from `old` and the uncompressed HDIFF13 `diff`,
/// as hpatchz 2.5.3 does, and hashes it on the way. `new` must not exist (it is created). An error
/// that is `LeftToOriginal` comes before `new` is created (a diff this doesn't do, or that doesn't
/// fit `old`: x5.exe gives its own answer); after it, `new` may be partly written.
pub fn patch_file(old: &Path, diff: &Path, new: &Path, cache: usize) -> Result<Patched> {
    let open = |p: &Path| File::open(p).with_context(|| format!("open {}", p.display()));
    let (old_file, diff_file) = (open(old)?, open(diff)?);
    let (old_size, diff_size) = (old_file.metadata()?.len(), diff_file.metadata()?.len());
    let mut old_r = Reader { file: old_file, failed: false };
    let mut diff_r = Reader { file: diff_file, failed: false };
    let old_s = StreamInput { handle: &mut old_r as *mut Reader as *mut c_void, size: old_size, read: read_at };
    let diff_s = StreamInput { handle: &mut diff_r as *mut Reader as *mut c_void, size: diff_size, read: read_at };
    let mut info = DiffInfo { new_size: 0, old_size: 0, compressed_count: 0, compress_type: [0; 257] };
    // SAFETY: both point to live values of patch.c's layouts.
    if unsafe { getCompressedDiffInfo(&mut info, &diff_s) } == 0 {
        bail!(LeftToOriginal(format!("{} is not an HDIFF13 diff", diff.display())));
    }
    if info.compressed_count != 0 {
        let name: Vec<u8> = info.compress_type.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
        bail!(LeftToOriginal(format!("{} is compressed ({})", diff.display(), String::from_utf8_lossy(&name))));
    }
    if info.old_size != old_size {
        bail!(LeftToOriginal(format!("{} is {old_size} bytes, the diff is for {}", old.display(), info.old_size)));
    }
    // hpatchz: its -s cache, at most the old file and 2 MiB, halved until it can be had.
    let mut size = (cache.max(CACHE_MIN) as u64).min(old_size + CACHE_BESTMIN) as usize;
    let mut temp: Vec<u8> = Vec::new();
    while temp.try_reserve_exact(size).is_err() {
        ensure!(size >= CACHE_MIN * 2, "no memory for hpatchz's cache");
        size >>= 1;
    }
    temp.resize(size, 0);

    // (Not made: nothing of ours to remove, and x5.exe gives its own answer, as for the above.)
    let file = match std::fs::OpenOptions::new().write(true).create_new(true).open(new) {
        Ok(f) => f,
        Err(e) => bail!(LeftToOriginal(format!("can't create {} ({e})", new.display()))),
    };
    let (back, pool) = sync_channel::<Vec<u8>>(PIECES);
    for _ in 0..PIECES {
        let _ = back.try_send(Vec::with_capacity(PIECE));
    }
    let (to_disk, from_patch) = sync_channel::<Arc<Piece>>(PIECES);
    let (to_md5, md5_in) = sync_channel::<Arc<Piece>>(PIECES);
    let disk = std::thread::spawn(move || -> std::io::Result<File> {
        use std::io::Write;
        let mut f = file;
        for piece in from_patch {
            f.write_all(&piece.buf)?;
        }
        Ok(f)
    });
    let md5 = std::thread::spawn(move || {
        let mut ctx = md5::Context::new();
        for piece in md5_in {
            ctx.consume(&piece.buf);
        }
        ctx.finalize().0
    });
    let mut w = Writer { pos: 0, fill: Vec::new(), pool, back, to_disk: Some(to_disk), to_md5: Some(to_md5), failed: false };
    let out_s = StreamOutput { handle: &mut w as *mut Writer as *mut c_void, size: info.new_size, write: write_at };
    let range = temp.as_mut_ptr_range();
    // SAFETY: the streams' handles outlive the call; the cache is `temp`'s.
    let ok = unsafe { patch_decompress_with_cache(&out_s, &old_s, &diff_s, std::ptr::null_mut(), range.start, range.end) } != 0;
    let sent = ok && !w.failed && w.send();
    let (pos, failed) = (w.pos, w.failed);
    drop(w);
    let written = disk.join().map_err(|_| anyhow::anyhow!("the thread writing {} failed", new.display()))?;
    let md5 = md5.join().map_err(|_| anyhow::anyhow!("the thread hashing {} failed", new.display()))?;
    let file = written.with_context(|| format!("write {}", new.display()))?;
    ensure!(!old_r.failed, "read {}", old.display());
    ensure!(!diff_r.failed, "read {}", diff.display());
    ensure!(ok && sent && !failed, "hpatchz's patch of {} failed", new.display());
    ensure!(pos == info.new_size, "{} is {pos} bytes, the diff says {}", new.display(), info.new_size);
    drop(file);
    Ok(Patched { size: pos, md5 })
}

/// What tells a file apart from any other, and whether it changed: its volume, its file ID (which
/// a rename or move on the volume keeps), its size and its last-write time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    pub volume: u32,
    pub index: u64,
    pub size: u64,
    pub last_write: u64,
}

impl FileIdentity {
    /// The identity of the file at `path`, read through a handle that asks only for its
    /// attributes (open handles of others don't stop it).
    #[cfg(windows)]
    pub fn of(path: &Path) -> Option<FileIdentity> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        let f = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        Self::of_handle(&f)
    }

    #[cfg(not(windows))]
    pub fn of(_: &Path) -> Option<FileIdentity> {
        None
    }

    #[cfg(windows)]
    fn of_handle(f: &File) -> Option<FileIdentity> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, GetFileInformationByHandle};
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a live handle and a struct of the right size.
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return None;
        }
        Some(FileIdentity {
            volume: info.dwVolumeSerialNumber,
            index: (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64,
            size: (info.nFileSizeHigh as u64) << 32 | info.nFileSizeLow as u64,
            last_write: (info.ftLastWriteTime.dwHighDateTime as u64) << 32 | info.ftLastWriteTime.dwLowDateTime as u64,
        })
    }

    /// Where the file with this identity's ID is now, on the volume of `on` (a folder there), if
    /// it is still the same file: same volume, size and last-write time. (A file renamed or moved
    /// on its volume keeps its ID; a file written again gets a new last-write time.)
    #[cfg(windows)]
    pub fn find(&self, on: &Path) -> Option<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdType, GetFinalPathNameByHandleW,
            OpenFileById,
        };
        let hint = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(on)
            .ok()?;
        let id = FILE_ID_DESCRIPTOR { dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32, Type: FileIdType, Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: self.index as i64 } };
        // SAFETY: a live folder handle on the volume and a filled descriptor.
        let h = unsafe { OpenFileById(hint.as_raw_handle(), &id, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), 0) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: a handle just opened, owned from here on.
        let f = File::from(unsafe { OwnedHandle::from_raw_handle(h) });
        if Self::of_handle(&f)? != *self {
            return None;
        }
        let mut buf = vec![0u16; 32 * 1024];
        // SAFETY: a live handle and a buffer of the length given.
        let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        let path = std::ffi::OsString::from_wide(&buf[..n]).to_string_lossy().into_owned();
        // "\\?\C:\..." (and "\\?\UNC\server\..." for a share).
        let path = match path.strip_prefix(r"\\?\UNC\") {
            Some(rest) => format!(r"\\{rest}"),
            None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_string(),
        };
        Some(std::path::PathBuf::from(path))
    }

    #[cfg(not(windows))]
    pub fn find(&self, _: &Path) -> Option<std::path::PathBuf> {
        None
    }
}

/// A file a stand-in wrote and hashed as it did (see install.rs, `trust_hashed_outputs`): one line
/// of `<stand-in list>.md5`, `<volume> <file ID> <size> <last write> <md5> <path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashed {
    pub id: FileIdentity,
    pub md5: [u8; 16],
    pub path: std::path::PathBuf,
}

impl Hashed {
    pub fn line(&self) -> String {
        format!(
            "{:08x} {:016x} {} {} {} {}",
            self.id.volume,
            self.id.index,
            self.id.size,
            self.id.last_write,
            crate::extract::hex(&self.md5),
            self.path.display()
        )
    }

    pub fn parse(line: &str) -> Option<Hashed> {
        let mut w = line.splitn(6, ' ');
        let volume = u32::from_str_radix(w.next()?, 16).ok()?;
        let index = u64::from_str_radix(w.next()?, 16).ok()?;
        let size = w.next()?.parse().ok()?;
        let last_write = w.next()?.parse().ok()?;
        let md5_hex = w.next()?;
        let path = w.next()?.trim_end_matches(['\r', '\n']);
        if md5_hex.len() != 32 || path.is_empty() {
            return None;
        }
        let mut md5 = [0u8; 16];
        for (i, b) in md5.iter_mut().enumerate() {
            *b = u8::from_str_radix(md5_hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Hashed { id: FileIdentity { volume, index, size, last_write }, md5, path: std::path::PathBuf::from(path) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn testdata(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/hdiff13").join(name)
    }

    fn sha256(data: &[u8]) -> String {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(data);
        let d: [u8; 32] = h.finalize().into();
        crate::extract::hex(&d)
    }

    /// The diffs FitGirl's own x5.exe (hpatchz 2.5.3) patched (tools/hdiff13_vectors.py): the same
    /// bytes here, and their MD5 as written.
    #[test]
    fn patches_as_x5_does() {
        let expected = std::fs::read_to_string(testdata("expected.tsv")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut n = 0;
        for l in expected.lines().filter(|l| !l.trim().is_empty()) {
            let mut f = l.split('\t');
            let (name, size, sha) = (f.next().unwrap(), f.next().unwrap().parse::<u64>().unwrap(), f.next().unwrap());
            for cache in [CACHE_MIN, 1 << 16, 2 << 30] {
                let out = dir.path().join(format!("{name}-{cache}.new"));
                let p = patch_file(&testdata(&format!("{name}.old")), &testdata(&format!("{name}.diff")), &out, cache).unwrap();
                let got = std::fs::read(&out).unwrap();
                assert_eq!((got.len() as u64, sha256(&got).as_str()), (size, sha), "{name}, cache {cache}");
                assert_eq!(p, Patched { size, md5: md5::compute(&got).0 }, "{name}");
            }
            n += 1;
        }
        assert_eq!(n, 4);
    }

    /// Diffs made here the way tools/hdiff13_vectors.py makes them, big enough for many pieces.
    #[test]
    fn big_patches_hash_what_they_write() {
        let dir = tempfile::tempdir().unwrap();
        let old: Vec<u8> = (0..9_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let mut new = vec![0u8; 13_000_000];
        for (i, b) in new.iter_mut().enumerate() {
            *b = (i * 7 + i / 333) as u8;
        }
        let covers = [(5_000_000usize, 100usize, 3_000_000usize), (10, 4_000_000, 4_500_000), (8_000_000, 9_000_000, 1_000_000)];
        let mut add = vec![0u8; new.len()];
        for &(op, np, ln) in &covers {
            new[np..np + ln].copy_from_slice(&old[op..op + ln]);
            for k in (np..np + ln).step_by(4099) {
                new[k] = new[k].wrapping_add(3);
            }
            for i in 0..ln {
                add[np + i] = new[np + i].wrapping_sub(old[op + i]);
            }
        }
        let diff = hdiff13(&old, &new, &covers, &add);
        let (o, d, n) = (dir.path().join("o"), dir.path().join("d"), dir.path().join("n"));
        std::fs::write(&o, &old).unwrap();
        std::fs::write(&d, &diff).unwrap();
        let p = patch_file(&o, &d, &n, 2 << 30).unwrap();
        let got = std::fs::read(&n).unwrap();
        assert!(got == new);
        assert_eq!(p, Patched { size: new.len() as u64, md5: md5::compute(&new).0 });
        // An existing output, a diff for another old file, a compressed or broken diff: not done.
        assert!(patch_file(&o, &d, &n, 1 << 20).is_err(), "the output exists");
        let (short, other) = (dir.path().join("short"), dir.path().join("n2"));
        std::fs::write(&short, &old[..100]).unwrap();
        let e = patch_file(&short, &d, &other, 1 << 20).unwrap_err();
        assert!(e.downcast_ref::<LeftToOriginal>().is_some() && !other.exists(), "{e:#}");
        // A compressor's name with nothing compressed: hpatchz patches it without one too ("diffFile
        // added useless compress tag"). Something compressed: x5.exe's.
        let mut tagged = diff.clone();
        tagged.splice(8..8, *b"zlib");
        std::fs::write(&d, &tagged).unwrap();
        let p = patch_file(&o, &d, &other, 1 << 20).unwrap();
        assert!(std::fs::read(&other).unwrap() == new && p.md5 == md5::compute(&new).0);
        std::fs::remove_file(&other).unwrap();
        let mut zipped = b"HDIFF13&zlib\0".to_vec();
        for v in [0u64, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0] {
            zipped.extend(pack_tag(v, 0, 0));
        }
        let empty = dir.path().join("empty");
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(&d, &zipped).unwrap();
        let e = patch_file(&empty, &d, &other, 1 << 20).unwrap_err();
        assert!(e.to_string().contains("compressed (zlib)") && !other.exists(), "{e:#}");
        std::fs::write(&d, &diff[..diff.len() - 5]).unwrap();
        assert!(patch_file(&o, &d, &other, 1 << 20).is_err(), "cut short");
    }

    fn pack_tag(mut v: u64, tag: u8, bits: u32) -> Vec<u8> {
        let mut groups = Vec::new();
        let max = (1u64 << (7 - bits)) - 1;
        while v > max {
            groups.push((v & 0x7f) as u8);
            v >>= 7;
        }
        let mut out = vec![v as u8 | ((tag as u16) << (8 - bits)) as u8 | ((!groups.is_empty() as u8) << (7 - bits))];
        while let Some(g) = groups.pop() {
            out.push(g | ((!groups.is_empty() as u8) << 7));
        }
        out
    }

    /// An uncompressed HDIFF13 diff: `covers` (old position, new position, length) and what each
    /// new byte adds to the old one (`add`, only inside covers), as unrle runs.
    fn hdiff13(old: &[u8], new: &[u8], covers: &[(usize, usize, usize)], add: &[u8]) -> Vec<u8> {
        let mut cover_buf = Vec::new();
        let (mut old_back, mut new_back) = (0usize, 0usize);
        let mut gaps = Vec::new();
        for &(op, np, ln) in covers {
            cover_buf.extend(if op >= old_back { pack_tag((op - old_back) as u64, 0, 1) } else { pack_tag((old_back - op) as u64, 1, 1) });
            cover_buf.extend(pack_tag((np - new_back) as u64, 0, 0));
            cover_buf.extend(pack_tag(ln as u64, 0, 0));
            gaps.extend_from_slice(&new[new_back..np]);
            (old_back, new_back) = (op + ln, np + ln);
        }
        gaps.extend_from_slice(&new[new_back..]);
        let (mut ctrl, mut code) = (Vec::new(), Vec::new());
        for chunk in add.chunks(1 << 20) {
            ctrl.extend(pack_tag(chunk.len() as u64 - 1, 3, 2));
            code.extend_from_slice(chunk);
        }
        let mut d = b"HDIFF13&\0".to_vec();
        for v in [new.len(), old.len(), covers.len(), cover_buf.len(), 0, ctrl.len(), 0, code.len(), 0, gaps.len(), 0] {
            d.extend(pack_tag(v as u64, 0, 0));
        }
        [d, cover_buf, ctrl, code, gaps].concat()
    }

    #[test]
    fn x5_options_as_hpatchz_reads_them() {
        assert_eq!(x5_cache(&["-s-2g"]), Some(2 << 30));
        assert_eq!(x5_cache(&["-s-1G"]), Some(1 << 30));
        assert_eq!(x5_cache(&["-s-64m"]), Some(64 << 20));
        assert_eq!(x5_cache(&["-s-100"]), Some(CACHE_MIN), "at least kPatchCacheSize_min");
        assert_eq!(x5_cache(&["-s"]), Some(1 << 27));
        assert_eq!(x5_cache(&[]), Some(1 << 27));
        for o in [&["-m"][..], &["-s-2x"], &["-s-"], &["-s-g"], &["-o"], &["-s-2g", "-s"], &["-f"]] {
            assert_eq!(x5_cache(o), None, "{o:?}");
        }
    }

    #[test]
    fn hashed_lines_read_back() {
        let h = Hashed {
            id: FileIdentity { volume: 0xdeadbeef, index: 0x0001_0000_0000_2a5f, size: 33_600_000_000, last_write: 134_090_000_000_000_000 },
            md5: [0xab; 16],
            path: std::path::PathBuf::from(r"C:\Games\Beast Of Reincarnation\Content\Paks\pakchunk1-Windows.ucas_"),
        };
        assert_eq!(Hashed::parse(&h.line()), Some(h.clone()));
        assert_eq!(Hashed::parse(&format!("{}\r\n", h.line())), Some(h));
        assert_eq!(Hashed::parse("deadbeef 1 2 3 abc C:\\x"), None, "a short MD5");
        assert_eq!(Hashed::parse("deadbeef 1 2 3"), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_moved_file_is_found_by_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.ucas_"), dir.path().join("a.ucas"));
        std::fs::write(&a, b"patched").unwrap();
        let id = FileIdentity::of(&a).unwrap();
        std::fs::rename(&a, &b).unwrap();
        let found = id.find(dir.path()).unwrap();
        assert_eq!(std::fs::canonicalize(&found).unwrap(), std::fs::canonicalize(&b).unwrap());
        // Written again: not the same file any more.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&b, b"patched again").unwrap();
        assert_eq!(id.find(dir.path()), None);
    }
}
