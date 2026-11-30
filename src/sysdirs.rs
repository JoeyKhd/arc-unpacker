//! Windows' own folders, as Windows itself gives them, and the Windows programs arc-unpack
//! starts, by their full paths there.
//!
//! arc-unpack runs as administrator, mostly from Downloads, with the user's environment. A
//! program started by its bare name is looked for in the starting program's own folder before
//! System32 (Rust's Command on Windows searches the child's PATH when it is set, then the
//! application's folder, then GetSystemDirectoryW's and GetWindowsDirectoryW's, then PATH; the
//! test below shows it), and ComSpec, SystemRoot and windir can be set for the user in
//! HKCU\Environment by any program of the user's. Either way a cmd.exe or powershell.exe
//! planted once would run as administrator on every later run, also of a freshly downloaded and
//! verified arc-unpack. Inno Setup expands {cmd} the same way, "the COMSPEC environment
//! variable is not used" (its help, Constants).

use std::path::{Path, PathBuf};

/// System32 (GetSystemDirectoryW).
pub fn system32() -> PathBuf {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
        // SAFETY: `from_windows` passes a buffer of the size it says.
        from_windows(|buf, len| unsafe { GetSystemDirectoryW(buf, len) }).unwrap_or_else(|| windows().join("System32"))
    }
    #[cfg(not(windows))]
    {
        windows().join("System32")
    }
}

/// The Windows folder (GetSystemWindowsDirectoryW: the shared one, also on a terminal server).
pub fn windows() -> PathBuf {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
        // SAFETY: as in `system32`.
        from_windows(|buf, len| unsafe { GetSystemWindowsDirectoryW(buf, len) }).unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(r"C:\Windows")
    }
}

/// cmd.exe.
pub fn cmd() -> PathBuf {
    system32().join("cmd.exe")
}

/// Whether `path` is Windows' cmd.exe, as `cmd` gives it or as Inno's {cmd} spells it
/// (`{win}\System32\cmd.exe`), in any case.
pub fn is_cmd(path: &Path) -> bool {
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    let p = lower(path);
    p == lower(&cmd()) || p == lower(&windows().join("System32").join("cmd.exe"))
}

/// Windows PowerShell.
pub fn powershell() -> PathBuf {
    system32().join("WindowsPowerShell").join("v1.0").join("powershell.exe")
}

/// explorer.exe.
pub fn explorer() -> PathBuf {
    windows().join("explorer.exe")
}

/// A folder a GetSystemDirectoryW-like `get` writes into a buffer (returning its length, or the
/// size it needs when the buffer is too small, or 0 on failure).
#[cfg(windows)]
fn from_windows(get: impl Fn(*mut u16, u32) -> u32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = vec![0u16; 260];
    loop {
        match get(buf.as_mut_ptr(), buf.len() as u32) as usize {
            0 => return None,
            n if n >= buf.len() => buf.resize(n, 0),
            n => return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]))),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::process::Command;

    /// Set in a copy of this test program, run by `programs_beside_arc_unpack_are_not_started`.
    const INNER: &str = "ARC_UNPACK_TEST_SYSDIRS_INNER";
    const WORD: &str = "zq9-system-cmd";

    #[test]
    fn windows_programs_are_where_windows_says() {
        for p in [super::cmd(), super::powershell(), super::explorer()] {
            assert!(p.is_absolute() && p.is_file(), "{}", p.display());
        }
        let lower = |p: &std::path::Path| p.to_string_lossy().to_lowercase();
        assert_eq!(super::system32().parent().map(lower), Some(lower(&super::windows())));
    }

    /// A cmd.exe next to the program (as in Downloads, next to arc-unpack-gui.exe) is what a bare
    /// "cmd.exe" starts; the full path starts Windows' own.
    #[test]
    fn programs_beside_arc_unpack_are_not_started() {
        let echo = |cmd: &mut Command| String::from_utf8_lossy(&cmd.args(["/c", "echo", WORD]).output().unwrap().stdout).into_owned();
        if std::env::var_os(INNER).is_some() {
            assert!(echo(&mut Command::new(super::cmd())).contains(WORD), "Windows' cmd.exe didn't run");
            // (The copy of this test program named cmd.exe runs no test for these words.)
            assert!(!echo(&mut Command::new("cmd.exe")).contains(WORD), "a bare cmd.exe started Windows' own: the test shows nothing");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let me = std::env::current_exe().unwrap();
        let (copy, planted) = (dir.path().join("t.exe"), dir.path().join("cmd.exe"));
        std::fs::copy(&me, &copy).unwrap();
        std::fs::copy(&me, &planted).unwrap();
        let out = Command::new(&copy).args(["--exact", "sysdirs::tests::programs_beside_arc_unpack_are_not_started"]).env(INNER, "1").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }
}
