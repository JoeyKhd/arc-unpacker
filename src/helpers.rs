//! Helper programs: cls-host-x86/x64.exe (CLS codec DLLs) and unarc-host-x86.exe (unarc.dll).
//!
//! Release builds (`--features embed-helpers`, see build.ps1) carry them inside the main .exe,
//! so a single downloaded arc-unpack-gui.exe works on its own; they are written to the cache
//! on first use, and checked against the copy inside the .exe on every run (`unpack_into`).
//! Development builds find them next to the executable.

use anyhow::{Context, Result};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(feature = "embed-helpers")]
const EMBEDDED: &[(&str, &[u8])] = &[
    ("cls-host-x86.exe", include_bytes!(concat!(env!("ARC_UNPACK_EMBED_DIR"), "/cls-host-x86.exe"))),
    ("cls-host-x64.exe", include_bytes!(concat!(env!("ARC_UNPACK_EMBED_DIR"), "/cls-host-x64.exe"))),
    ("unarc-host-x86.exe", include_bytes!(concat!(env!("ARC_UNPACK_EMBED_DIR"), "/unarc-host-x86.exe"))),
    (XTOOL_TIMER, include_bytes!(concat!(env!("ARC_UNPACK_EMBED_DIR"), "/zz-arc-unpack-timer.dll"))),
    (crate::uninstall::PROGRAM, include_bytes!(concat!(env!("ARC_UNPACK_EMBED_DIR"), "/arc-unpack-uninstall.exe"))),
    (crate::tools::PROGRAM, include_bytes!(concat!(env!("ARC_UNPACK_EMBED_DIR"), "/arc-unpack-tool.exe"))),
];
#[cfg(not(feature = "embed-helpers"))]
const EMBEDDED: &[(&str, &[u8])] = &[];

/// Finds the first of `names`: in a release build, unpacked from the executable itself (it
/// stays as it was checked until this process exits, see `unpack_into`); in a development
/// build, in ARC_UNPACK_HOST_DIR or next to the executable.
pub fn find(names: &[&str], host_dir: &Path) -> Result<PathBuf> {
    find_in(EMBEDDED, names, host_dir, unpack)
}

/// `find`, for a build that carries the helpers `carried` and unpacks them with `unpack`.
fn find_in(
    carried: &[(&'static str, &'static [u8])],
    names: &[&str],
    host_dir: &Path,
    unpack: impl Fn(&'static str, &'static [u8]) -> Result<PathBuf>,
) -> Result<PathBuf> {
    // A release build runs only the helpers it carries. The release is arc-unpack.exe and
    // arc-unpack-gui.exe alone, mostly run from Downloads, so a helper beside them came from
    // somewhere else, and so does an ARC_UNPACK_HOST_DIR an elevated process gets from the
    // user's environment (HKCU\Environment, which any program of the user's can set): either,
    // planted once, would run as administrator on every later run, also of a freshly
    // downloaded and verified arc-unpack.
    if !carried.is_empty() {
        let found = names.iter().find_map(|name| carried.iter().find(|(n, _)| n == name));
        let &(name, bytes) = found.with_context(|| format!("{} is not one of the helpers this build carries", names[0]))?;
        return unpack(name, bytes);
    }
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("ARC_UNPACK_HOST_DIR") {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(host_dir.to_path_buf());
    for d in &dirs {
        if let Some(p) = names.iter().map(|n| d.join(n)).find(|p| p.is_file()) {
            return Ok(p);
        }
    }
    anyhow::bail!("{} not found next to arc-unpack (build it with build.ps1)", names[0])
}

/// The helpers this process has unpacked, each with the handle that keeps its file as it was
/// checked, open until the process exits.
static HELD: Mutex<Vec<(&str, PathBuf, File)>> = Mutex::new(Vec::new());

fn unpack(name: &'static str, bytes: &'static [u8]) -> Result<PathBuf> {
    // Checked once per process: an install starts cls-host thousands of times, and the file
    // can't change while it is held.
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, path, _)) = held.iter().find(|(n, ..)| *n == name) {
        return Ok(path.clone());
    }
    // Keyed by content, so a changed helper never reuses a stale copy from another build.
    let digest = sha1_smol::Sha1::from(bytes).digest().to_string();
    let (path, file) = unpack_into(&crate::install::default_cache_dir().join("helpers"), &digest[..12], name, bytes, 50)?;
    let path = held_path(&path, &file);
    held.push((name, path.clone(), file));
    Ok(path)
}

/// The path to start the held helper `file` (opened as `path`) by: the one Windows gives the
/// open file, through no link. Every later start opens the helper by its path again, and a
/// folder on `path` may be a junction (mklink /J needs no administrator rights) that a program
/// of the user's points elsewhere once the helper is checked. The folders on this path are real
/// ones that hold the open file, which NTFS doesn't let anyone rename or delete while it is
/// open. (`path` if Windows can't say, as for a volume without a drive letter.)
fn held_path(path: &Path, file: &File) -> PathBuf {
    final_path(file).unwrap_or_else(|_| path.to_path_buf())
}

/// GetFinalPathNameByHandleW's path of the open `file`, without its `\\?\` prefix.
#[cfg(windows)]
fn final_path(file: &File) -> std::io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
    let mut buf = vec![0u16; 512];
    loop {
        // (With the drive letter, normalized: FILE_NAME_NORMALIZED is 0.)
        // SAFETY: the handle is open for the call, and the buffer holds `buf.len()` characters.
        let n = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_DOS) } as usize;
        match n {
            0 => return Err(std::io::Error::last_os_error()),
            // Too small: `n` is the size it needs, with the terminating zero.
            n if n >= buf.len() => buf.resize(n, 0),
            n => {
                buf.truncate(n);
                break;
            }
        }
    }
    let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let path = match buf.strip_prefix(wide(r"\\?\").as_slice()) {
        Some(unc) if unc.starts_with(&wide(r"UNC\")) => [wide(r"\\").as_slice(), &unc[4..]].concat(),
        Some(local) if local.get(1) == Some(&(b':' as u16)) => local.to_vec(),
        _ => buf.clone(),
    };
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&path)))
}

#[cfg(not(windows))]
fn final_path(_: &File) -> std::io::Result<PathBuf> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Puts the helper `name` (`bytes`) in `base\<key>` and returns its path, with a handle that
/// keeps the file as it is while it is open.
///
/// The cache is in the user's own folder: any program the user runs can change it without
/// administrator rights, and arc-unpack runs what it holds as administrator. A helper swapped
/// there once would stay for every later run, and a fresh, verified download of arc-unpack
/// doesn't replace it. So the copy there is used only when, read through a handle that shares
/// the file for reading only (until it is closed, nothing can open it to write, rename or
/// delete it: CreateFile's share mode), it holds exactly `bytes`, and its folder holds nothing
/// else (`only_helper_in`). The handle is held while the helper runs or is copied (a program is
/// mapped from the file it starts from, and its file can't be written while it runs). A copy
/// that isn't so is written again; when that doesn't make it so (a copy held open by another
/// program, files planted beside it, which arc-unpack doesn't delete), the helper goes in a
/// folder of its own, `<key>-1` or `<key>-2`.
fn unpack_into(base: &Path, key: &str, name: &str, bytes: &[u8], tries: u32) -> Result<(PathBuf, File)> {
    let mut first_error = None;
    for dir in [key.to_string(), format!("{key}-1"), format!("{key}-2")] {
        match unpack_in(&base.join(dir), name, bytes, tries) {
            Ok(held) => return Ok(held),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    Err(first_error.expect("three folders were tried"))
}

fn unpack_in(dir: &Path, name: &str, bytes: &[u8], tries: u32) -> Result<(PathBuf, File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = dir.join(name);
    let file = match open_checked(&path, bytes) {
        Some(file) => file,
        None => {
            std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
            // Write next to the target and rename, so a half-written helper is never executed.
            // The temporary name is unique per call: several extractions in one process can
            // unpack the same helper at once.
            let tmp = dir.join(format!("{name}.{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
            // A virus scanner checking the new program can hold it open for a moment, which
            // makes the rename fail: try again for a few seconds.
            let mut error = None;
            for _ in 0..tries {
                match std::fs::rename(&tmp, &path) {
                    Ok(()) => {
                        error = None;
                        break;
                    }
                    // Another extraction got there first (or a copy that can't be replaced is
                    // there): checked below.
                    Err(_) if path.is_file() => {
                        error = None;
                        break;
                    }
                    Err(e) => error = Some(e),
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = std::fs::remove_file(&tmp);
            if let Some(e) = error {
                return Err(blocked(&path, &format!("it could not be put in place ({e})")));
            }
            // Another arc-unpack putting the helper in place at this moment can keep it from
            // being opened so for a moment (in CI, one of 8 threads unpacking it at once found it
            // so and took a folder of its own; a rename over a file opens it for deleting, which
            // this share mode doesn't allow beside it): try again for a few seconds too.
            let checked = (0..tries).find_map(|i| {
                if i > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                open_checked(&path, bytes)
            });
            match checked {
                Some(file) => file,
                None if path.is_file() => anyhow::bail!("{} is not arc-unpack's own copy, and it can't be replaced", path.display()),
                None => return Err(blocked(&path, "it was removed right after it was written")),
            }
        }
    };
    only_helper_in(dir, name)?;
    Ok((path, file))
}

/// Opens `path` to read it, sharing it for reading only: until the handle is closed, nothing
/// can open the file to write, rename or delete it (CreateFile's share mode), while programs can
/// still start from it and copies be made of it. A link is opened as itself, not followed.
#[cfg(windows)]
fn open_locked(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)
}

#[cfg(not(windows))]
fn open_locked(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

/// The file at `path`, held by `open_locked`, if it is a plain file (no link) holding exactly
/// `bytes`, as read through that handle.
fn open_checked(path: &Path, bytes: &[u8]) -> Option<File> {
    use std::io::Read;
    let mut file = open_locked(path).ok()?;
    let meta = file.metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    if !meta.is_file() || meta.len() != bytes.len() as u64 {
        return None;
    }
    let mut content = Vec::with_capacity(bytes.len());
    file.read_to_end(&mut content).ok()?;
    (content == bytes).then_some(file)
}

/// Errs when `dir` holds anything but the helper `name` and copies of it being written: Windows
/// looks for the DLLs a program needs, and those of the codec DLLs it loads, in the program's
/// own folder before System32 (learn.microsoft.com, "Dynamic-link library search order"), so a
/// DLL planted beside a helper would run as administrator with it.
fn only_helper_in(dir: &Path, name: &str) -> Result<()> {
    let name = name.to_ascii_lowercase();
    for e in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let n = e?.file_name().to_string_lossy().to_ascii_lowercase();
        let ours = n == name || n.strip_prefix(&name).is_some_and(|rest| rest.starts_with('.') && rest.ends_with(".tmp"));
        anyhow::ensure!(ours, "{} also holds {n}, which arc-unpack didn't put there", dir.display());
    }
    Ok(())
}

/// The error for a helper program that could not be written or was removed.
fn blocked(path: &Path, what: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "arc-unpack's helper {} is missing: {what}. A virus scanner has probably blocked or removed it. Allow \
         the folder {} in your virus scanner (or restore the file from its quarantine) and try again.",
        path.display(),
        path.parent().unwrap_or(path).display()
    )
}

/// For a program that failed to start because it isn't there: if it is one of arc-unpack's
/// own helpers, the reason (a virus scanner removing it after it was written).
pub fn missing_hint(program: &Path) -> Option<String> {
    let helpers = crate::install::default_cache_dir().join("helpers");
    (program.starts_with(&helpers) && !program.is_file()).then(|| format!("{:#}", blocked(program, "it was removed after it was written")))
}

/// The xtool plugin from `xtool-timer/`. Named to sort last among the plugins xtool finds.
pub const XTOOL_TIMER: &str = "zz-arc-unpack-timer.dll";

/// xtool (the precompressor most repacks use) coordinates its threads with `Sleep(1)`, which
/// lasts ~15.6 ms at Windows' default timer resolution; a tiny plugin next to xtool.exe makes
/// xtool ask for 1 ms, and keeps xtool's view of free memory steady, which avoids an xtool bug
/// that restores large deduplicated files wrong when free memory rises during a decode (see
/// `xtool-timer/src/lib.rs`). This puts the plugin next to every 64-bit `xtool*.exe` and
/// `rtool*.exe` in `codec_dir` and its subfolders, or removes it when
/// `ARC_UNPACK_NO_XTOOL_TIMER` is set. Failures are ignored (as without the plugin).
pub fn place_xtool_timer(codec_dir: &Path, host_dir: &Path) {
    let enabled = std::env::var_os("ARC_UNPACK_NO_XTOOL_TIMER").is_none();
    let mut dirs = vec![codec_dir.to_path_buf()];
    dirs.extend(std::fs::read_dir(codec_dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    let mut plugin: Option<Option<PathBuf>> = None;
    for dir in dirs {
        let has_xtool = std::fs::read_dir(&dir).into_iter().flatten().flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            // rtool.exe (xtool 0.8.9 under another name; Palworld, Persona 3 Reload, ...) has the
            // same deduplication code and loads every plugin in its own folder (reverse-engineered).
            (name.starts_with("xtool") || name.starts_with("rtool")) && name.ends_with(".exe") && crate::stage::pe_machine(&e.path()).is_ok_and(|m| m == 0x8664)
        });
        let dest = dir.join(XTOOL_TIMER);
        if !enabled || !has_xtool {
            if dest.is_file() {
                let _ = std::fs::remove_file(&dest);
            }
            continue;
        }
        let Some(src) = plugin.get_or_insert_with(|| find(&[XTOOL_TIMER], host_dir).ok()).clone() else { return };
        let same = |a: &Path, b: &Path| matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y);
        if !dest.is_file() || !same(&src, &dest) {
            let _ = std::fs::copy(&src, &dest);
        }
    }
}

/// True when this build carries its helpers inside the executable.
pub fn embedded() -> bool {
    !EMBEDDED.is_empty()
}

/// Whether `path` holds the copy of the helper `name` this build carries (never, in a build
/// that carries none).
pub fn is_embedded_copy(name: &str, path: &Path) -> bool {
    EMBEDDED.iter().any(|(n, bytes)| n.eq_ignore_ascii_case(name) && std::fs::read(path).is_ok_and(|b| b == *bytes))
}

/// Loads a repack's DLL in cls-host or unarc-host (a cls-*.dll, unarc.dll, Unrar.dll), with
/// the DLLs it imports taken from System32 or, where System32 hasn't them all, from its own
/// folder: never from the host's own folder.
///
/// Loaded with no flags, a DLL's imports are looked for in the program's folder first (then
/// System32, the Windows folder, the current folder, PATH): `helpers\<key>` in arc-unpack's
/// cache, which any program of the user's can write to. Its helper is checked alone there when
/// it is unpacked; a vcruntime140.dll or msvcp140.dll put beside it afterwards, while an install
/// runs, would be loaded as administrator by every later start of a codec that imports it. As
/// before, System32 comes first, so a codec whose imports are all there loads exactly as before;
/// one that imports a DLL of its own (beside it in the codec folder, the folder the hosts run in,
/// where it was found before) is loaded again with its own folder searched first, then System32.
/// What a codec loads itself as it runs (LoadLibrary) is looked for as before.
#[cfg(windows)]
pub fn load_codec(path: &Path) -> std::io::Result<libloading::Library> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_MOD_NOT_FOUND;
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    // (LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR needs the full path.)
    let wide: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().chain([0]).collect();
    let load = |flags| {
        let mut mode = 0;
        // SAFETY: `wide` is NUL-terminated and outlives the call. The thread's error mode (no
        // message box for a DLL that can't be loaded, as libloading sets it) is put back after.
        unsafe {
            SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut mode);
            let module = LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags);
            let error = std::io::Error::last_os_error();
            SetThreadErrorMode(mode, std::ptr::null_mut());
            if module.is_null() { Err(error) } else { Ok(module) }
        }
    };
    let module = match load(LOAD_LIBRARY_SEARCH_SYSTEM32) {
        Err(e) if e.raw_os_error() == Some(ERROR_MOD_NOT_FOUND as i32) => load(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)?,
        loaded => loaded?,
    };
    // SAFETY: a module LoadLibraryExW loaded; the Library frees it when dropped.
    Ok(unsafe { libloading::os::windows::Library::from_raw(module as isize) }.into())
}

#[cfg(not(windows))]
pub fn load_codec(path: &Path) -> std::io::Result<libloading::Library> {
    // SAFETY: as for any library: its initialisers run.
    unsafe { libloading::Library::new(path) }.map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn read(p: impl AsRef<Path>) -> Vec<u8> {
        std::fs::read(p).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn unpacks_once_even_from_many_threads() {
        let base = tempfile::tempdir().unwrap();
        let bytes = vec![7u8; 1 << 20];
        let paths: Vec<_> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8).map(|_| s.spawn(|| super::unpack_into(base.path(), "k", "h.exe", &bytes, 50).unwrap().0)).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let dir = base.path().join("k");
        assert!(paths.iter().all(|p| p == &dir.join("h.exe")), "{paths:?}");
        assert_eq!(read(dir.join("h.exe")), bytes);
        // Nothing else is left behind, and no other folder was needed.
        assert_eq!(names(&dir), ["h.exe"]);
        assert_eq!(names(base.path()), ["k"]);
    }

    /// A missing helper is written; one changed since (by any program of the user's) is
    /// written again before it is used.
    #[test]
    fn a_changed_helper_is_written_again() {
        let base = tempfile::tempdir().unwrap();
        let (path, file) = super::unpack_into(base.path(), "k", "h.exe", b"MZ helper", 2).unwrap();
        drop(file);
        assert_eq!(read(&path), b"MZ helper");
        std::fs::write(&path, b"MZ other program").unwrap();
        let (again, file) = super::unpack_into(base.path(), "k", "h.exe", b"MZ helper", 2).unwrap();
        drop(file);
        assert_eq!(again, path);
        assert_eq!(read(&path), b"MZ helper");
        assert_eq!(names(base.path()), ["k"]);
    }

    /// A copy another arc-unpack holds (checked, so as it should be) is used as it is.
    #[cfg(windows)]
    #[test]
    fn a_helper_held_by_another_arc_unpack_is_used() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("k");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("h.exe"), b"MZ helper").unwrap();
        let other = super::open_locked(&dir.join("h.exe")).unwrap();
        let (path, file) = super::unpack_into(base.path(), "k", "h.exe", b"MZ helper", 2).unwrap();
        assert_eq!(path, dir.join("h.exe"));
        drop((other, file));
        assert_eq!(names(base.path()), ["k"]);
    }

    /// A changed copy that can't be replaced (held open by the program that changed it) is left
    /// alone, and not used: the helper goes in a folder of its own.
    #[cfg(windows)]
    #[test]
    fn a_changed_helper_that_cant_be_replaced_is_not_used() {
        use std::os::windows::fs::OpenOptionsExt;
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("k");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("h.exe"), b"MZ other program").unwrap();
        let planted = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("h.exe")).unwrap();
        let (path, file) = super::unpack_into(base.path(), "k", "h.exe", b"MZ helper", 2).unwrap();
        assert_eq!(path, base.path().join("k-1").join("h.exe"));
        assert_eq!(read(&path), b"MZ helper");
        drop((planted, file));
        assert_eq!(read(dir.join("h.exe")), b"MZ other program");
        assert_eq!(names(&dir), ["h.exe"], "temporary file left behind");
    }

    /// A DLL planted beside the helper would be loaded into it (the program's own folder is
    /// searched first): the helper goes in a folder of its own, and nothing is deleted.
    #[test]
    fn a_dll_planted_beside_the_helper_is_never_beside_it_when_it_runs() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("k");
        let (path, file) = super::unpack_into(base.path(), "k", "h.exe", b"MZ helper", 2).unwrap();
        drop(file);
        assert_eq!(path, dir.join("h.exe"));
        std::fs::write(dir.join("version.dll"), b"MZ planted").unwrap();
        let (path, file) = super::unpack_into(base.path(), "k", "h.exe", b"MZ helper", 2).unwrap();
        drop(file);
        assert_eq!(path, base.path().join("k-1").join("h.exe"));
        assert_eq!(names(&base.path().join("k-1")), ["h.exe"]);
        assert_eq!(names(&dir), ["h.exe", "version.dll"]);
    }

    /// While it is held, the helper can be started and copied, but not written, renamed or
    /// deleted: what runs is what was checked.
    #[cfg(windows)]
    #[test]
    fn a_held_helper_runs_but_cant_change() {
        // This test program is the helper here: a real program to start.
        let bytes = read(std::env::current_exe().unwrap());
        let base = tempfile::tempdir().unwrap();
        let (path, file) = super::unpack_into(base.path(), "k", "h.exe", &bytes, 2).unwrap();
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err(), "opened to write");
        assert!(std::fs::rename(&path, path.with_extension("old")).is_err(), "renamed");
        assert!(std::fs::remove_file(&path).is_err(), "deleted");
        std::fs::copy(&path, base.path().join("copy.exe")).unwrap();
        let out = std::process::Command::new(&path).args(["--list", "--exact", "no such test"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }

    /// A helper held through a folder that is a junction is started by its real path: the
    /// junction can be pointed elsewhere once the helper is checked, its real folder can't.
    #[cfg(windows)]
    #[test]
    fn a_held_helper_starts_from_its_real_folder() {
        let base = tempfile::tempdir().unwrap();
        let (real, link, other) = (base.path().join("real"), base.path().join("link"), base.path().join("other"));
        let junction = |to: &Path| {
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(to).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        };
        std::fs::create_dir_all(other.join("k")).unwrap();
        std::fs::write(other.join("k").join("h.exe"), b"MZ other program").unwrap();
        std::fs::create_dir(&real).unwrap();
        junction(&real);
        let (path, file) = super::unpack_into(&link, "k", "h.exe", b"MZ helper", 2).unwrap();
        assert_eq!(path, link.join("k").join("h.exe"));
        let held = super::held_path(&path, &file);
        assert!(held.ends_with(Path::new("real").join("k").join("h.exe")) && held.is_absolute(), "{}", held.display());
        assert!(!held.to_string_lossy().starts_with(r"\\?\"), "{}", held.display());
        // The junction goes elsewhere; the real folder can't be renamed while the helper is held.
        std::fs::remove_dir(&link).unwrap();
        junction(&other);
        assert_eq!(read(link.join("k").join("h.exe")), b"MZ other program");
        assert_eq!(read(&held), b"MZ helper");
        assert!(std::fs::rename(&real, base.path().join("moved")).is_err(), "renamed");
        drop(file);
        std::fs::remove_dir(&link).unwrap();
    }

    /// A helper that can't be put in place is an error that says why, never a path to a file
    /// that isn't there.
    #[test]
    fn a_blocked_helper_is_an_error() {
        let base = tempfile::tempdir().unwrap();
        // The rename can't replace these, in any of the three folders.
        for dir in ["k", "k-1", "k-2"] {
            std::fs::create_dir_all(base.path().join(dir).join("h.exe")).unwrap();
        }
        let e = super::unpack_into(base.path(), "k", "h.exe", b"MZ", 2).unwrap_err().to_string();
        assert!(e.contains("could not be put in place") && e.contains("virus scanner"), "{e}");
        assert_eq!(names(&base.path().join("k")), ["h.exe"], "temporary file left behind");
    }

    /// A build that carries its helpers runs only those, never a copy beside the program (or
    /// in ARC_UNPACK_HOST_DIR): any program of the user's can put one there. A build that
    /// carries none (development) finds them there.
    #[test]
    fn a_build_that_carries_helpers_runs_only_those() {
        const CARRIED: &[(&str, &[u8])] = &[("h.exe", b"MZ helper")];
        let dir = tempfile::tempdir().unwrap();
        for planted in ["h.exe", "other.exe"] {
            std::fs::write(dir.path().join(planted), b"MZ planted").unwrap();
        }
        let unpacked = |name: &'static str, bytes: &'static [u8]| {
            assert_eq!(bytes, b"MZ helper");
            Ok(Path::new("unpacked").join(name))
        };
        assert_eq!(super::find_in(CARRIED, &["h.exe"], dir.path(), unpacked).unwrap(), Path::new("unpacked").join("h.exe"));
        let e = super::find_in(CARRIED, &["other.exe"], dir.path(), unpacked).unwrap_err().to_string();
        assert!(e.contains("not one of the helpers this build carries"), "{e}");
        assert_eq!(super::find_in(&[], &["h.exe"], dir.path(), unpacked).unwrap(), dir.path().join("h.exe"));
    }

    /// With `--features embed-helpers`, a helper that is not next to the executable is
    /// unpacked from the binary itself and is a valid PE file of the right architecture.
    #[cfg(feature = "embed-helpers")]
    #[test]
    fn embedded_helpers_unpack() {
        let p = super::find(&["cls-host-x86.exe"], std::path::Path::new("Z:/nonexistent")).unwrap();
        assert!(p.starts_with(crate::install::default_cache_dir()));
        assert_eq!(crate::stage::pe_machine(&p).unwrap(), 0x14c);
        let p = super::find(&["unarc-host-x86.exe"], std::path::Path::new("Z:/nonexistent")).unwrap();
        assert_eq!(crate::stage::pe_machine(&p).unwrap(), 0x14c);
    }
}
