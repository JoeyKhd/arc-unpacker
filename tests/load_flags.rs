//! The helpers take their own imports from System32 only (build.rs, /DEPENDENTLOADFLAG:0x800):
//! they run as administrator from folders any program of the user's can write to. These check
//! that the flag is set, that it keeps a helper's own folder out of the search for its DLLs,
//! and that the codec DLLs the hosts load (`helpers::load_codec`) still find the DLLs they need
//! in the codec folder, never in the host's.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The file offset of a PE image's DependentLoadFlags: a WORD at 0x36 (32-bit images) or 0x4E
/// (64-bit) in its IMAGE_LOAD_CONFIG_DIRECTORY.
fn load_flags_at(pe: &[u8]) -> usize {
    let u16_at = |o: usize| u16::from_le_bytes([pe[o], pe[o + 1]]) as usize;
    let u32_at = |o: usize| u32::from_le_bytes(pe[o..o + 4].try_into().unwrap()) as usize;
    let nt = u32_at(0x3c);
    assert_eq!(&pe[nt..nt + 4], b"PE\0\0");
    let opt = nt + 24;
    let pe32 = u16_at(opt) == 0x10b;
    let directories = opt + if pe32 { 96 } else { 112 };
    let load_config = u32_at(directories + 10 * 8);
    assert_ne!(load_config, 0, "no load config");
    let sections = opt + u16_at(nt + 20);
    let at = (0..u16_at(nt + 6))
        .map(|i| sections + i * 40)
        .find_map(|s| {
            let (size, va, raw) = (u32_at(s + 8).max(u32_at(s + 16)), u32_at(s + 12), u32_at(s + 20));
            (va..va + size).contains(&load_config).then(|| load_config - va + raw)
        })
        .expect("load config outside the sections");
    let field = if pe32 { 0x36 } else { 0x4e };
    assert!(u32_at(at) >= field + 2, "load config too short for DependentLoadFlags");
    at + field
}

fn load_flags(exe: &Path) -> u16 {
    let pe = std::fs::read(exe).unwrap();
    let at = load_flags_at(&pe);
    u16::from_le_bytes([pe[at], pe[at + 1]])
}

/// The 32-bit build of a helper, when it is built (CI builds cls-host and unarc-host for
/// i686-pc-windows-msvc before the tests).
fn i686(name: &str) -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_BIN_EXE_arc-unpack")).parent()?.parent()?.join("i686-pc-windows-msvc");
    ["debug", "release"].iter().map(|p| root.join(p).join(name)).find(|p| p.is_file())
}

fn windows_dir(sub: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot")).join(sub)
}

/// No message box when a program can't start for want of a DLL (children inherit this).
fn no_load_error_boxes() {
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
    // SAFETY: only sets this process's error mode.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
}

/// Runs `cmd` to its end (a minute at most, so a loader's message box can't hang the tests) and
/// returns its exit code and what it wrote to stderr.
fn run(cmd: &mut Command) -> (i32, String) {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut s);
        s
    });
    let until = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("{cmd:?} did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    (status.code().unwrap_or(-1), reader.join().unwrap())
}

#[test]
fn helpers_take_their_imports_from_system32_only() {
    let mut exes: Vec<PathBuf> = [
        env!("CARGO_BIN_EXE_cls-host"),
        env!("CARGO_BIN_EXE_unarc-host"),
        env!("CARGO_BIN_EXE_arc-unpack-tool"),
        env!("CARGO_BIN_EXE_arc-unpack-uninstall"),
        env!("CARGO_BIN_EXE_arc-unpack-gui"),
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    exes.extend(["cls-host.exe", "unarc-host.exe"].into_iter().filter_map(i686));
    for exe in &exes {
        assert_eq!(load_flags(exe), 0x800, "{}", exe.display());
    }
}

/// A helper's own folder isn't searched for the DLLs it imports. (Its imports today are all
/// KnownDLLs, API sets, side by side or loaded before it, as bcryptprimitives.dll is: none
/// could be planted there. The flag keeps it so for imports to come.) Here arc-unpack-tool's
/// bcryptprimitives.dll import is renamed to a DLL found only in its folder (a copy of it).
#[test]
fn a_helpers_own_folder_is_not_searched_for_its_dlls() {
    no_load_error_boxes();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(windows_dir("System32").join("bcryptprimitives.dll"), dir.path().join("bcryptprimitiveq.dll")).unwrap();
    let mut pe = std::fs::read(env!("CARGO_BIN_EXE_arc-unpack-tool")).unwrap();
    let (from, to) = (b"bcryptprimitives.dll\0", b"bcryptprimitiveq.dll\0");
    let mut renamed = 0;
    while let Some(i) = pe.windows(from.len()).position(|w| w == from) {
        pe[i..i + to.len()].copy_from_slice(to);
        renamed += 1;
    }
    assert!(renamed > 0, "arc-unpack-tool doesn't import bcryptprimitives.dll");
    let tool = dir.path().join("arc-unpack-tool.exe");
    std::fs::write(&tool, &pe).unwrap();
    // It can't start: the DLL isn't in System32 (STATUS_DLL_NOT_FOUND).
    let (code, err) = run(Command::new(&tool).env_remove("ARC_UNPACK_TOOL_MAP"));
    assert_eq!(code as u32, 0xC000_0135, "{err}");
    // Without the flag, the copy in its folder is taken: it starts, and says it has no list of
    // stand-ins to work from.
    let at = load_flags_at(&pe);
    pe[at..at + 2].fill(0);
    let unflagged = dir.path().join("unflagged.exe");
    std::fs::write(&unflagged, &pe).unwrap();
    let (code, err) = run(Command::new(&unflagged).env_remove("ARC_UNPACK_TOOL_MAP"));
    assert!(code == 1 && err.contains("no list of stand-ins"), "{code:#x}: {err}");
}

/// The uninstaller runs from the game folder, among the game's DLLs. With another DLL planted
/// beside it under the names of two it imports, it still starts, with Windows' own: comctl32 v6
/// (TaskDialogIndirect is only in v6) comes from its manifest, side by side, with the flag set.
#[test]
fn the_uninstaller_starts_beside_planted_dlls() {
    no_load_error_boxes();
    let dir = tempfile::tempdir().unwrap();
    for name in ["bcryptprimitives.dll", "comctl32.dll"] {
        std::fs::copy(windows_dir("System32").join("version.dll"), dir.path().join(name)).unwrap();
    }
    let exe = dir.path().join("uninstall.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_arc-unpack-uninstall"), &exe).unwrap();
    // Quietly, on a folder without a list of what to remove: nothing is uninstalled (exit 2).
    let empty = tempfile::tempdir().unwrap();
    let (code, err) = run(Command::new(&exe).arg("--from").arg(empty.path()).arg("/S"));
    assert_eq!(code, 2, "{code:#x}: {err}");
}

/// A codec DLL for the tests: `version.dll` (from `system`) with its msvcrt.dll import renamed
/// arcutq.dll, a name found nowhere but where a test puts a copy of msvcrt.dll.
fn codec_importing_arcutq(system: &Path) -> Vec<u8> {
    let mut dll = std::fs::read(system.join("version.dll")).unwrap();
    let (from, to) = (b"msvcrt.dll\0", b"arcutq.dll\0");
    let mut renamed = 0;
    while let Some(i) = dll.windows(from.len()).position(|w| w == from) {
        dll[i..i + to.len()].copy_from_slice(to);
        renamed += 1;
    }
    assert!(renamed > 0, "version.dll doesn't import msvcrt.dll");
    dll
}

/// A codec DLL that cls-host loads by full path still finds the DLLs it needs in the codec
/// folder cls-host runs in: the flag is the program's own (its static imports), not that of the
/// DLLs it loads, and a DLL the codec imports is looked for in its own folder after System32.
fn codec_dll_finds_its_dlls(host: &Path, system: &Path) {
    let codecs = tempfile::tempdir().unwrap();
    std::fs::write(codecs.path().join("cls-a.dll"), codec_importing_arcutq(system)).unwrap();
    let load = || run(Command::new(host).arg(codecs.path().join("cls-a.dll")).arg("a").current_dir(codecs.path()));
    // Without the DLL it needs, it can't be loaded...
    let (_, err) = load();
    assert!(err.contains("cannot load"), "{}: {err}", host.display());
    // ...and with it in the codec folder, it is (and has no ClsMain, as version.dll has none).
    std::fs::copy(system.join("msvcrt.dll"), codecs.path().join("arcutq.dll")).unwrap();
    let (_, err) = load();
    assert!(err.contains("has no ClsMain export"), "{}: {err}", host.display());
}

/// A DLL a codec imports is never taken from the host's own folder (`helpers\<key>` in
/// arc-unpack's cache, which any program of the user's can write to, also while an install
/// runs): with a copy of it there only, the codec can't be loaded; with one in the codec folder,
/// it is (and then says what it lacks, `loaded`). Loaded with no flags, as the hosts loaded
/// codecs before, the copy beside the host was taken.
fn codec_imports_skip_the_hosts_folder(host: &Path, system: &Path, args: &[&str], loaded: &str) {
    let (helpers, codecs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let copy = helpers.path().join(host.file_name().unwrap());
    std::fs::copy(host, &copy).unwrap();
    std::fs::copy(system.join("msvcrt.dll"), helpers.path().join("arcutq.dll")).unwrap();
    std::fs::write(codecs.path().join("cls-a.dll"), codec_importing_arcutq(system)).unwrap();
    let load = || run(Command::new(&copy).arg(codecs.path().join("cls-a.dll")).args(args).current_dir(codecs.path()));
    let (_, err) = load();
    assert!(err.contains("cannot load"), "{}: {err}", host.display());
    std::fs::copy(system.join("msvcrt.dll"), codecs.path().join("arcutq.dll")).unwrap();
    let (_, err) = load();
    assert!(err.contains(loaded), "{}: {err}", host.display());
}

#[test]
fn codec_imports_never_come_from_the_hosts_folder() {
    no_load_error_boxes();
    let (cls, unarc) = ((&["a"][..], "has no ClsMain export"), (&["x", "none.arc"][..], "no FreeArcExtract export"));
    let system = windows_dir("System32");
    codec_imports_skip_the_hosts_folder(Path::new(env!("CARGO_BIN_EXE_cls-host")), &system, cls.0, cls.1);
    codec_imports_skip_the_hosts_folder(Path::new(env!("CARGO_BIN_EXE_unarc-host")), &system, unarc.0, unarc.1);
    for (name, (args, loaded)) in [("cls-host.exe", cls), ("unarc-host.exe", unarc)] {
        match i686(name) {
            Some(host) => codec_imports_skip_the_hosts_folder(&host, &windows_dir("SysWOW64"), args, loaded),
            None => eprintln!("SKIP: no 32-bit {name} built (cargo build --target i686-pc-windows-msvc --bin cls-host --bin unarc-host)"),
        }
    }
}

#[test]
fn codec_dlls_still_find_their_dlls_in_the_codec_folder() {
    no_load_error_boxes();
    codec_dll_finds_its_dlls(Path::new(env!("CARGO_BIN_EXE_cls-host")), &windows_dir("System32"));
    match i686("cls-host.exe") {
        Some(host) => codec_dll_finds_its_dlls(&host, &windows_dir("SysWOW64")),
        None => eprintln!("SKIP: no 32-bit cls-host built (cargo build --target i686-pc-windows-msvc --bin cls-host)"),
    }
}
