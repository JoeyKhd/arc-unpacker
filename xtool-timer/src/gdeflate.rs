//! More threads for xtool's GDeflate codec (DirectStorage, Euro Truck Simulator 2's `xt3gd`).
//!
//! xtool restores a GDeflate stream by compressing it again with the repack's own DirectStorage
//! (dstorage.dll and dstoragecore.dll next to it), through a codec it makes once per worker
//! thread with `DStorageCreateCompressionCodec(GDEFLATE, 1, ...)`: one thread per codec
//! (xtool's source, PrecompDStorage.pas; the ETS2 build below, reverse-engineered: its restore,
//! 0x6e77f0, calls through the global the codec function is kept in). So while few streams are
//! left to restore, most of the CPU waits. dstoragecore gives a codec a thread pool of its own
//! with min(31, CPUs, numThreads) threads, 0 meaning min(31, CPUs) (0x180040ec0), and its
//! GDeflate is made of 64 KiB tiles put together in order, so the bytes don't depend on the
//! threads (Microsoft's own test expects a 0-thread codec to give the reference bytes; checked
//! here too, `tests`).
//!
//! xtool keeps the function in a global it fills from `GetProcAddress` as it starts (its
//! DStorage unit's initialisation, 0x6b1020), before it loads its plugins (that unit's entry,
//! 0x731520, comes before the plugin loader's, 0x731740, in its unit table). This plugin puts its
//! own function there, which asks for more threads, only in the xtool builds listed in `KNOWN`
//! and only while the global still holds dstorage.dll's own export.
//! `ARC_UNPACK_NO_GDEFLATE_THREADS` (set to anything) leaves it alone.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut u8;
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

/// `DStorageCreateCompressionCodec(format, numThreads, riid, ppv)`.
pub type CreateCodec = unsafe extern "system" fn(u8, u32, *const c_void, *mut *mut c_void) -> i32;

/// An xtool build whose GDeflate codec function is kept in one global: told apart by its
/// executable's link time and size in memory; where the global is (its RVA), and the cell its
/// code calls through, which holds the global's address.
struct Build {
    timestamp: u32,
    size_of_image: u32,
    global: usize,
    cell: usize,
}

/// Euro Truck Simulator 2's xtool2.exe (3,761,664 bytes, SHA-256 4e8d72aa...7b4aa7).
const KNOWN: [Build; 1] = [Build { timestamp: 0x6504_a055, size_of_image: 0x3b_8000, global: 0x36_d9a0, cell: 0x37_5070 }];

/// dstorage.dll's own `DStorageCreateCompressionCodec`, and the threads to ask it for.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static THREADS: AtomicU32 = AtomicU32::new(0);

/// What xtool calls instead: the same, with `THREADS` threads where it asks for one.
unsafe extern "system" fn create_codec(format: u8, threads: u32, riid: *const c_void, out: *mut *mut c_void) -> i32 {
    let f = ORIGINAL.load(Ordering::Acquire);
    // SAFETY: set before this function is put in xtool's global, to dstorage.dll's export.
    let original = unsafe { core::mem::transmute::<usize, CreateCodec>(f) };
    let threads = if threads == 1 { THREADS.load(Ordering::Relaxed) } else { threads };
    unsafe { original(format, threads, riid, out) }
}

/// Puts `create_codec` into the running xtool's global, asking for `threads` threads (0:
/// DirectStorage's default, min(31, CPUs)). True if it did.
///
/// # Safety
/// Call in xtool's process while its other threads don't run yet (from `DllMain`).
pub unsafe fn more_threads(threads: u32) -> bool {
    unsafe {
        let base = GetModuleHandleW(core::ptr::null());
        if base.is_null() {
            return false;
        }
        let Some(b) = known_build(base) else { return false };
        let global = base.add(b.global) as *mut usize;
        if core::ptr::read_unaligned(base.add(b.cell) as *const usize) != global as usize {
            return false;
        }
        let dll = GetModuleHandleA(c"dstorage.dll".as_ptr().cast());
        if dll.is_null() {
            return false;
        }
        let export = GetProcAddress(dll, c"DStorageCreateCompressionCodec".as_ptr().cast());
        if export.is_null() || core::ptr::read_volatile(global) != export as usize {
            return false;
        }
        ORIGINAL.store(export as usize, Ordering::Release);
        THREADS.store(threads, Ordering::Relaxed);
        let hook: CreateCodec = create_codec;
        // (In .bss: writable.)
        core::ptr::write_volatile(global, hook as usize);
        true
    }
}

/// The `KNOWN` build the PE32+ image at `base` is, if any.
unsafe fn known_build(base: *mut u8) -> Option<&'static Build> {
    unsafe {
        let u16_at = |off: usize| core::ptr::read_unaligned(base.add(off) as *const u16);
        let u32_at = |off: usize| core::ptr::read_unaligned(base.add(off) as *const u32);
        if u16_at(0) != 0x5A4D {
            return None;
        }
        let nt = u32_at(0x3C) as usize;
        if u32_at(nt) != 0x0000_4550 || u16_at(nt + 24) != 0x20B {
            return None;
        }
        let (timestamp, size) = (u32_at(nt + 8), u32_at(nt + 24 + 56));
        KNOWN.iter().find(|b| b.timestamp == timestamp && b.size_of_image == size)
    }
}

#[cfg(test)]
mod tests {
    //! With `ARC_UNPACK_TEST_DSTORAGE_DIR` set to a folder holding a repack's dstorage.dll and
    //! dstoragecore.dll (they can't be shipped with the source), GDeflate made by codecs of 1, 4
    //! and the default number of threads is compared byte for byte, at each compression setting
    //! xtool uses. Without it the test does nothing.
    use super::*;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    }
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;
    /// IID_IDStorageCompressionCodec {84ef5121-9b43-4d03-b5c1-cc34606b262d}.
    const IID: [u8; 16] = [0x21, 0x51, 0xef, 0x84, 0x43, 0x9b, 0x03, 0x4d, 0xb5, 0xc1, 0xcc, 0x34, 0x60, 0x6b, 0x26, 0x2d];

    type Compress = unsafe extern "system" fn(*mut c_void, *const u8, usize, i32, *mut u8, usize, *mut usize) -> i32;
    type Bound = unsafe extern "system" fn(*mut c_void, usize) -> usize;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;

    struct Codec(*mut c_void);

    impl Codec {
        fn new(create: CreateCodec, threads: u32) -> Codec {
            let mut out = core::ptr::null_mut();
            let hr = unsafe { create(1, threads, IID.as_ptr().cast(), &mut out) };
            assert!(hr >= 0 && !out.is_null(), "DStorageCreateCompressionCodec: {hr:#x}");
            Codec(out)
        }
        fn slot<T>(&self, i: usize) -> T {
            unsafe { core::mem::transmute_copy(&*(*(self.0 as *const *const usize)).add(i)) }
        }
        fn compress(&self, data: &[u8], setting: i32) -> Vec<u8> {
            let bound: Bound = self.slot(5);
            let compress: Compress = self.slot(3);
            let mut out = vec![0u8; unsafe { bound(self.0, data.len()) }];
            let mut n = 0usize;
            let hr = unsafe { compress(self.0, data.as_ptr(), data.len(), setting, out.as_mut_ptr(), out.len(), &mut n) };
            assert!(hr >= 0, "CompressBuffer: {hr:#x}");
            out.truncate(n);
            out
        }
    }

    impl Drop for Codec {
        fn drop(&mut self) {
            let release: Release = self.slot(2);
            unsafe { release(self.0) };
        }
    }

    fn dstorage() -> Option<CreateCodec> {
        let dir = std::env::var_os("ARC_UNPACK_TEST_DSTORAGE_DIR")?;
        // As xtool does: dstoragecore.dll first, by its path (dstorage.dll uses the one loaded).
        let mut module = core::ptr::null_mut();
        for name in ["dstoragecore.dll", "dstorage.dll"] {
            let path: Vec<u16> = std::path::Path::new(&dir).join(name).as_os_str().encode_wide_z();
            module = unsafe { LoadLibraryExW(path.as_ptr(), core::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
            assert!(!module.is_null(), "load {name} from {dir:?}");
        }
        let f = unsafe { GetProcAddress(module, c"DStorageCreateCompressionCodec".as_ptr().cast()) };
        assert!(!f.is_null());
        Some(unsafe { core::mem::transmute::<*mut c_void, CreateCodec>(f) })
    }

    trait WideZ {
        fn encode_wide_z(&self) -> Vec<u16>;
    }
    impl WideZ for std::ffi::OsStr {
        fn encode_wide_z(&self) -> Vec<u16> {
            use std::os::windows::ffi::OsStrExt;
            self.encode_wide().chain(Some(0)).collect()
        }
    }

    /// Text-like, repetitive and random data, `n` bytes.
    fn sample(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed;
        let mut out = Vec::with_capacity(n);
        let words: [&[u8]; 6] = [b"truck ", b"trailer ", b"Europe ", b"0x1F3A ", b"\x00\x00\x00\x01", b"<model id=\"scania\"/>\n"];
        while out.len() < n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            match x % 4 {
                0 => out.extend_from_slice(&x.to_le_bytes()),
                _ => out.extend_from_slice(words[(x >> 8) as usize % words.len()]),
            }
        }
        out.truncate(n);
        out
    }

    #[test]
    fn more_threads_give_the_same_bytes() {
        let Some(create) = dstorage() else { return };
        let (one, four, many) = (Codec::new(create, 1), Codec::new(create, 4), Codec::new(create, 0));
        let mut inputs = vec![sample(1, 1), sample(1000, 2), sample(65_536, 3), sample(65_537, 4), sample(3 << 20, 5), sample(21 << 20, 6)];
        if let Ok(own) = std::fs::read(std::path::Path::new(&std::env::var_os("ARC_UNPACK_TEST_DSTORAGE_DIR").unwrap()).join("dstoragecore.dll")) {
            inputs.push(own);
        }
        for data in &inputs {
            for setting in [-1, 0, 1] {
                let a = one.compress(data, setting);
                assert_eq!(a, four.compress(data, setting), "{} bytes, setting {setting}: 4 threads", data.len());
                assert_eq!(a, many.compress(data, setting), "{} bytes, setting {setting}: default threads", data.len());
            }
        }
        // How long a big stream takes either way (with --nocapture).
        let big = &inputs[5];
        for (name, codec) in [("1 thread", &one), ("default threads", &many)] {
            let t = std::time::Instant::now();
            let n = codec.compress(big, 0).len();
            eprintln!("{name}: {} MB -> {} MB in {:.3} s", big.len() >> 20, n >> 20, t.elapsed().as_secs_f64());
        }
    }

    #[test]
    fn only_known_builds_are_changed() {
        // This test program isn't xtool: nothing is put anywhere.
        assert!(!unsafe { more_threads(0) });
        assert_eq!(ORIGINAL.load(Ordering::Relaxed), 0);
    }
}
