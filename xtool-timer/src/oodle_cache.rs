//! A caching allocator for Oodle (the compressor of many games), as the repacks' tools run it to
//! restore their data: xtool's and rtool's Oodle codecs (this plugin) and oo2reck's streams
//! (arc-unpack, which takes this file as its `oodle_cache` module).
//!
//! Oodle gets the working memory of every compress call from its allocator plugin, `HeapAlloc`
//! unless set. Its Optimal levels take tens of MB a call, and before Oodle 2.9.9 they put little
//! of it in the scratch memory a caller passes (rtool passes 64 MB; 2.9.9's notes: Optimal
//! levels "now use provided scratch memory much more extensively"). The heap gives blocks of
//! about 1 MB and up their own `VirtualAlloc`, so every call maps its memory, takes a page fault
//! for each 4 KB it touches and unmaps it again: measured, rtool (xt3d9, Oodle 2.9.5) spent 8.8%
//! of its CPU time in the kernel with 97,000 page faults per CPU second (cls-magic2: 0.8%, 6,700).
//!
//! This keeps the blocks of 512 KB and up that Oodle frees and gives them out again (a size is
//! rounded up to 1, 1.25, 1.5 or 1.75 times a power of two, so similar requests share blocks), as
//! long as what lies unused stays under a limit; smaller requests go to Oodle's own allocator. It
//! goes only into Oodle 2.8.1 and later: earlier versions have "a rare read out of array bounds in
//! Kraken & Leviathan encoder ... could cause non-deterministic encoding" (Oodle's notes for
//! 2.8.1), so what they write could depend on what reused memory holds. From 2.8.1 on it doesn't,
//! so the bytes are the same.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
    fn SwitchToThread() -> i32;
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 0x04;

/// Requests this size and up are cached.
const CACHED_FROM: usize = 512 << 10;
/// `VirtualAlloc`'s granularity: a block starts on it, so a pointer finds its block.
const GRANULE: usize = 64 << 10;
/// The largest alignment cached (Oodle asks for 8 to 64).
const MAX_ALIGN: usize = 4096;

type MallocFn = unsafe extern "C" fn(isize, i32) -> *mut c_void;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type SetAllocators = unsafe extern "C" fn(MallocFn, FreeFn);
type CheckVersion = unsafe extern "C" fn(u32, *mut u32) -> i32;

/// Oodle's own allocator, for what isn't cached.
static DEFAULT_MALLOC: AtomicUsize = AtomicUsize::new(0);
static DEFAULT_FREE: AtomicUsize = AtomicUsize::new(0);
/// The Oodle library the cache is in (one per process).
static MODULE: AtomicUsize = AtomicUsize::new(0);

/// A block the cache made (`base` 0: a free slot).
#[derive(Clone, Copy)]
struct Block {
    base: usize,
    size: usize,
    busy: bool,
}

/// Blocks the cache keeps track of at once; past that, requests go to Oodle's own allocator.
const SLOTS: usize = 1024;

struct Cache {
    blocks: [Block; SLOTS],
    /// Bytes in blocks not in use, at most `limit`.
    idle: usize,
    limit: usize,
}

/// (No std here: the plugin lives in xtool's process, and stays a small DLL without it.)
static LOCK: AtomicBool = AtomicBool::new(false);
static mut CACHE: Cache = Cache { blocks: [Block { base: 0, size: 0, busy: false }; SLOTS], idle: 0, limit: 0 };

/// Runs `f` on the cache, alone (a short scan, so a spin that gives way to other threads).
fn with_cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    let mut spins = 0u32;
    while LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        spins += 1;
        if spins.is_multiple_of(64) {
            // SAFETY: no arguments.
            unsafe { SwitchToThread() };
        } else {
            core::hint::spin_loop();
        }
    }
    // SAFETY: LOCK makes this the only reference to CACHE until it is released.
    let r = f(unsafe { &mut *core::ptr::addr_of_mut!(CACHE) });
    LOCK.store(false, Ordering::Release);
    r
}

/// The block size for `bytes`: 1, 1.25, 1.5 or 1.75 times a power of two, in whole granules.
fn class(bytes: usize) -> usize {
    let hi = bytes.max(GRANULE).next_power_of_two();
    let step = hi / 8;
    (1..=4).map(|k| hi / 2 + k * step).find(|&c| c >= bytes).unwrap_or(hi).next_multiple_of(GRANULE)
}

/// Oodle 2.8.1 or later, from what `Oodle_CheckVersion` reports: 46 << 24 | major << 16 | minor
/// << 8 | the size of a seek table (Oodle 2.9.5's header, OODLE_HEADER_VERSION).
fn version_ok(v: u32) -> bool {
    let (major, minor) = ((v >> 16) & 0xFF, (v >> 8) & 0xFF);
    v >> 24 == 46 && (major > 8 || (major == 8 && minor >= 1))
}

unsafe fn default_malloc(bytes: isize, alignment: i32) -> *mut c_void {
    match DEFAULT_MALLOC.load(Ordering::Acquire) {
        0 => core::ptr::null_mut(),
        // SAFETY: set by `install` to the library's own MallocAligned.
        f => unsafe { core::mem::transmute::<usize, MallocFn>(f)(bytes, alignment) },
    }
}

unsafe fn default_free(ptr: *mut c_void) {
    let f = DEFAULT_FREE.load(Ordering::Acquire);
    if f != 0 {
        // SAFETY: set by `install` to the library's own Free.
        unsafe { core::mem::transmute::<usize, FreeFn>(f)(ptr) }
    }
}

/// Oodle's MallocAligned: a cached block, or Oodle's own for small requests.
unsafe extern "C" fn cached_malloc(bytes: isize, alignment: i32) -> *mut c_void {
    let align = alignment.max(1) as usize;
    if bytes < CACHED_FROM as isize || align > MAX_ALIGN || !align.is_power_of_two() {
        return unsafe { default_malloc(bytes, alignment) };
    }
    // The pointer is `header` into its block: under a granule, so the block is the granule's.
    let header = align.max(64);
    let size = class(bytes as usize + header);
    // An unused block of this size, or a free slot for a new one (taken now, filled below).
    let (reused, slot) = with_cache(|c| {
        if let Some(b) = c.blocks.iter_mut().find(|b| b.base != 0 && !b.busy && b.size == size) {
            b.busy = true;
            c.idle -= size;
            return (Some(b.base), None);
        }
        let slot = c.blocks.iter().position(|b| b.base == 0 && !b.busy);
        if let Some(i) = slot {
            c.blocks[i].busy = true;
        }
        (None, slot)
    });
    let base = match (reused, slot) {
        (Some(base), _) => base,
        (None, Some(i)) => {
            // SAFETY: a new region of `size` bytes, committed and writable (zeroed by Windows).
            let base = unsafe { VirtualAlloc(core::ptr::null_mut(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
            with_cache(|c| c.blocks[i] = Block { base, size, busy: base != 0 });
            if base == 0 {
                return unsafe { default_malloc(bytes, alignment) };
            }
            base
        }
        (None, None) => return unsafe { default_malloc(bytes, alignment) },
    };
    (base + header) as *mut c_void
}

/// Oodle's Free: a cached block goes back to the cache (or to Windows past the limit), anything
/// else to Oodle's own Free.
unsafe extern "C" fn cached_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let base = ptr as usize & !(GRANULE - 1);
    enum Then {
        Foreign,
        Kept,
        Release,
    }
    let then = with_cache(|c| match c.blocks.iter().position(|b| b.base != 0 && b.busy && b.base == base) {
        None => Then::Foreign,
        Some(i) if c.idle + c.blocks[i].size <= c.limit => {
            c.blocks[i].busy = false;
            c.idle += c.blocks[i].size;
            Then::Kept
        }
        Some(i) => {
            c.blocks[i] = Block { base: 0, size: 0, busy: false };
            Then::Release
        }
    });
    match then {
        Then::Foreign => unsafe { default_free(ptr) },
        Then::Kept => {}
        // SAFETY: a region this allocated and nothing uses any more.
        Then::Release => unsafe {
            VirtualFree(base as *mut c_void, 0, MEM_RELEASE);
        },
    }
}

/// Puts the cache into the Oodle library `module` (loaded in this process) if it is Oodle 2.8.1
/// or later with the allocator plugin functions, keeping at most `idle_limit` bytes unused. True
/// when the cache is in place (also when it already was, in this library). Only ever into one
/// library: Oodle's allocators are set once ("These must not be changed once they are set!").
///
/// # Safety
/// `module` is a loaded Oodle library (oo2core_N_win64.dll).
pub unsafe fn install(module: *mut c_void, idle_limit: usize) -> bool {
    if module.is_null() {
        return false;
    }
    let m = module as usize;
    if let Err(prev) = MODULE.compare_exchange(0, m, Ordering::AcqRel, Ordering::Acquire) {
        return prev == m;
    }
    // SAFETY: as documented; the names are NUL-terminated.
    let installed = unsafe {
        let get = |name: &[u8]| GetProcAddress(module, name.as_ptr()) as usize;
        let check = get(b"Oodle_CheckVersion\0");
        let mut version = 0u32;
        if check != 0 {
            // (Header version 0 is "incompatible", but the library still says its own.)
            core::mem::transmute::<usize, CheckVersion>(check)(0, &mut version);
        }
        let names: [[&[u8]; 3]; 2] = [
            [b"OodleCore_Plugins_SetAllocators\0", b"OodleCore_Plugin_MallocAligned_Default\0", b"OodleCore_Plugin_Free_Default\0"],
            [b"OodlePlugins_SetAllocators\0", b"OodlePlugin_MallocAligned_Default\0", b"OodlePlugin_Free_Default\0"],
        ];
        let found = names.iter().map(|n| n.map(get)).find(|f| f.iter().all(|&p| p != 0));
        match found {
            Some([set, malloc, free]) if version_ok(version) => {
                DEFAULT_MALLOC.store(malloc, Ordering::Release);
                DEFAULT_FREE.store(free, Ordering::Release);
                with_cache(|c| c.limit = idle_limit);
                core::mem::transmute::<usize, SetAllocators>(set)(cached_malloc, cached_free);
                true
            }
            _ => false,
        }
    };
    if !installed {
        MODULE.store(0, Ordering::Release);
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_round_up_by_quarters() {
        assert_eq!(class((512 << 10) + 64), 640 << 10);
        assert_eq!(class(1 << 20), 1 << 20);
        assert_eq!(class((1 << 20) + 1), 1280 << 10);
        assert_eq!(class(100 << 20), 112 << 20);
        for bytes in [CACHED_FROM + 64, 3_000_000, 77_777_777, 1 << 30] {
            let c = class(bytes);
            assert!(c >= bytes && c.is_multiple_of(GRANULE) && c <= bytes + bytes / 4 + GRANULE, "{bytes} -> {c}");
        }
    }

    #[test]
    fn only_oodle_2_8_1_and_later() {
        assert!(version_ok(0x2E09_0530)); // 2.9.5
        assert!(version_ok(0x2E08_0130)); // 2.8.1
        assert!(!version_ok(0x2E08_0030)); // 2.8.0
        assert!(!version_ok(0x2E05_0530)); // 2.5.5
        assert!(!version_ok(0));
    }

    static SMALL: AtomicUsize = AtomicUsize::new(0);
    static FOREIGN_FREES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn test_malloc(bytes: isize, align: i32) -> *mut c_void {
        SMALL.fetch_add(1, Ordering::SeqCst);
        let b = Box::leak(vec![0u8; bytes as usize + align as usize].into_boxed_slice());
        let p = b.as_mut_ptr() as usize;
        p.next_multiple_of(align as usize) as *mut c_void
    }

    unsafe extern "C" fn test_free(_: *mut c_void) {
        FOREIGN_FREES.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn blocks_come_back() {
        DEFAULT_MALLOC.store(test_malloc as *const () as usize, Ordering::Release);
        DEFAULT_FREE.store(test_free as *const () as usize, Ordering::Release);
        with_cache(|c| c.limit = 64 << 20);
        unsafe {
            let a = cached_malloc(3 << 20, 64);
            assert_eq!(a as usize % 64, 0);
            core::ptr::write_bytes(a.cast::<u8>(), 0xAB, 3 << 20);
            cached_free(a);
            // The same size again: the same block, as it was left.
            let b = cached_malloc(3 << 20, 64);
            assert_eq!(a, b);
            assert_eq!(*b.cast::<u8>(), 0xAB);
            // A similar size has the same class, but that block is in use: a block of its own.
            let c = cached_malloc((3 << 20) + 100, 64);
            assert_ne!(c, b);
            cached_free(b);
            cached_free(c);
            // Small requests and pointers the cache didn't make go to Oodle's own functions.
            let small = cached_malloc(1000, 16);
            assert_eq!(SMALL.load(Ordering::SeqCst), 1);
            cached_free(small);
            assert_eq!(FOREIGN_FREES.load(Ordering::SeqCst), 1);
            // Past the limit, a freed block goes back to Windows instead.
            let big = cached_malloc(100 << 20, 64);
            cached_free(big);
            assert!(with_cache(|c| c.blocks.iter().all(|b| b.base != big as usize & !(GRANULE - 1))));
            assert!(with_cache(|c| c.idle <= 64 << 20));
        }
    }
}
