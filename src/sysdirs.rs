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

/// ComSpec for the programs arc-unpack starts: Windows' cmd.exe. The inherited value stays as
/// it is when it names that already (as Windows sets it, `%SystemRoot%\system32\cmd.exe`), so
/// nearly always nothing changes.
///
/// arc-unpack starts cmd.exe by its full path (`cmd`), but cmd.exe itself starts the program
/// ComSpec names for a FOR /F command's command and for each side of a pipe, and so do the C
/// runtime's system() and _popen() in a repack's tools (RTPatch's patchw32.dll, kept in many
/// {tmp} folders, has its own ComSpec launcher). ComSpec is the user's environment, which any
/// program of the user's can set (HKCU\Environment): set once to a program that passes each
/// call on to the real cmd.exe, so that nothing looks wrong, it would run as administrator in
/// every later install whose steps or tools use one of those.
pub fn comspec() -> std::ffi::OsString {
    match std::env::var_os("ComSpec") {
        Some(v) if is_cmd(Path::new(&v)) => v,
        _ => cmd().into_os_string(),
    }
}

/// Gives this process `comspec`, so that every program it starts, and theirs, inherit it: the
/// codecs and helpers, the runtime installers, the install script's steps. Called first in
/// `main`, before any other thread runs.
pub fn use_windows_comspec() {
    let value = comspec();
    if std::env::var_os("ComSpec").as_deref() != Some(value.as_os_str()) {
        // SAFETY: called first in `main`, while no other thread of this process can read the
        // environment (and on Windows Rust sets it under its lock with SetEnvironmentVariableW).
        unsafe { std::env::set_var("ComSpec", value) };
    }
}

/// Windows PowerShell.
pub fn powershell() -> PathBuf {
    system32().join("WindowsPowerShell").join("v1.0").join("powershell.exe")
}

/// Windows PowerShell, to start with nothing from the user's environment but the folders of
/// their profile (the arguments are the caller's).
///
/// It runs as administrator with the user's environment, and Windows PowerShell 5.1 takes code
/// from places that environment names: a command such as New-Object or
/// Get-AuthenticodeSignature is a program of that name on PATH (the user's
/// %LOCALAPPDATA%\Microsoft\WindowsApps is on it), or a module's in a folder on PSModulePath
/// (the user's Documents\WindowsPowerShell\Modules comes first), before it is Windows' own; and
/// COR_ENABLE_PROFILING with COR_PROFILER_PATH loads a DLL into its .NET runtime. Any program of
/// the user's can set those for the user (HKCU\Environment) or write in those folders, once:
/// what a shortcut runs, or which runtime installer counts as signed by Microsoft, would be
/// theirs, run as administrator. So PATH holds System32's folders only, PSModulePath only
/// PowerShell's own modules (then it adds Program Files' and leaves out the user's Documents),
/// and of the rest only the temporary folder and the profile's folders and names remain, from
/// which Windows names a shortcut's folders as before.
pub fn powershell_command() -> std::process::Command {
    const PROFILE: [&str; 14] = [
        "USERPROFILE", "APPDATA", "LOCALAPPDATA", "HOMEDRIVE", "HOMEPATH", "PUBLIC", "ALLUSERSPROFILE",
        "ProgramData", "USERNAME", "USERDOMAIN", "COMPUTERNAME", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS",
    ];
    let (sys, win) = (system32(), windows());
    let mut c = std::process::Command::new(powershell());
    c.env_clear();
    c.env("SystemRoot", &win).env("windir", &win).env("ComSpec", cmd());
    if let Some(drive) = win.components().next().filter(|p| matches!(p, std::path::Component::Prefix(_))) {
        c.env("SystemDrive", drive.as_os_str());
    }
    let ps_home = sys.join("WindowsPowerShell").join("v1.0");
    c.env("PATH", std::env::join_paths([sys.clone(), sys.join("Wbem"), ps_home.clone()]).unwrap_or_default());
    c.env("PATHEXT", ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC");
    c.env("PSModulePath", ps_home.join("Modules"));
    let temp = std::env::temp_dir();
    c.env("TEMP", &temp).env("TMP", &temp);
    for k in PROFILE {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c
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
        assert!(super::is_cmd(std::path::Path::new(&super::comspec())));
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
