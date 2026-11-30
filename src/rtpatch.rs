//! RTPatch (Pocket Soft's binary patcher) steps, and the files they leave unpatched on most PCs.
//!
//! FitGirl's RimWorld repack ends with `cmd /C <tmp>\x3.exe rimworld.x3&&del rimworld.x3` in the
//! game folder. x3.exe is RTPatch 11.00's applier; patchw32.dll next to it does the work. A patch
//! names each file it changes by its long name only (the applier looks for it in the folder and
//! its subfolders), stored as bytes in the OEM code page of the PC that built the patch, and
//! patchw32 reads them back the same way: it calls SetFileApisToOEM and widens the names with
//! MultiByteToWideChar(CP_OEMCP). FitGirl builds on a Russian Windows (OEM code page 866), so on a
//! PC with another OEM code page (437 in the US, 850 in western Europe) a Cyrillic name reads as
//! something else ("Russian (Русский).tar" as "Russian (Éπßß¬¿⌐).tar" in 437). The applier then
//! counts the file under "Old Files Missing", leaves it as it is and still exits 0.
//!
//! The repack's own installer leaves the same files the same way (byte-identical results), and
//! arc-unpack keeps them as that installer does. Before such a step runs, [`unfound_files`] lists
//! the files this will happen to; the final MD5 check then reports them in one explained note
//! (see [`note`]) instead of as damaged files, and only while each is still exactly as it was
//! before the step.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// RTPatch 11.00's applier as FitGirl ships it (x3.exe): size and SHA-256.
const APPLIER: (u64, &str) = (50016, "6484a5f0d82087f4c31218fc7e96c09abef6ff38cf0879ccd070fab947dc3573");
/// The DLL next to it that reads the patch (the one that calls SetFileApisToOEM): name, size and
/// SHA-256. Windows loads a DLL from the program's own folder first.
const PATCH_DLL: (&str, u64, &str) = ("patchw32.dll", 231776, "dbe7658ba0124513cd0aca39fd9954dc29e3502f288a32e49d5fa6a97420f7f0");

/// The OEM code page FitGirl's patches name their files in: the Russian Windows they are built on.
pub const PATCH_CODE_PAGE: u32 = 866;

/// Game files RTPatch steps couldn't find on this PC, as they were just before the step: the MD5
/// each had then, by MD5-list key (`extract::md5_key` of the path relative to the game folder).
/// With this PC's OEM code page and the applier's file name, for the note.
#[derive(Debug, Default)]
pub struct Unpatched {
    pub files: HashMap<String, [u8; 16]>,
    pub oem: u32,
    pub applier: String,
}

/// Whether `program` is that applier, with that DLL next to it. Only this exact pair: how another
/// version reads its patch's names is unknown.
pub fn is_applier(program: &Path) -> bool {
    let is = |p: &Path, len: u64, sha: &str| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == len)
            && crate::tools::sha256_file(p).is_ok_and(|d| crate::extract::hex(&d) == sha)
    };
    is(program, APPLIER.0, APPLIER.1) && is(&program.with_file_name(PATCH_DLL.0), PATCH_DLL.1, PATCH_DLL.2)
}

/// This PC's OEM code page, the one the applier reads a patch's names in.
pub fn oem_code_page() -> u32 {
    // SAFETY: no arguments; it only returns a number.
    unsafe { windows_sys::Win32::Globalization::GetOEMCP() }
}

/// The files under `dir` that the applier, run there on a PC with OEM code page `oem`, can't find
/// although `patch` names them. Without reading the patch when no file there has a name it
/// misreads (most patches: names in plain ASCII, or a PC with code page 866).
pub fn unfound_files(patch: &Path, dir: &Path, oem: u32) -> std::io::Result<Vec<PathBuf>> {
    let candidates = misread_names(dir, oem);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<Vec<u8>> = candidates.iter().map(|(_, n)| n.clone()).collect();
    let found = names_in_patch(&mut std::fs::File::open(patch)?, &names, 1 << 20)?;
    Ok(candidates.into_iter().zip(found).filter(|(_, f)| *f).map(|((p, _), _)| p).collect())
}

/// The files under `dir` and its subfolders (where the applier looks) whose names it misreads with
/// OEM code page `oem` (see [`misread`]), each with its name as such a patch stores it.
pub fn misread_names(dir: &Path, oem: u32) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    if oem == PATCH_CODE_PAGE {
        return out;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file()
                && let Some(bytes) = e.file_name().to_str().and_then(|n| misread(n, oem))
            {
                out.push((e.path(), bytes));
            }
        }
    }
    out.sort();
    out
}

/// A file name's bytes in a patch built on code page 866, if the applier reads them as a different
/// name with OEM code page `oem` (compared without case, as Windows finds files). Names in plain
/// ASCII are left out, and so are names 866 can't spell (a patch can't name them either): leaving a
/// file out only keeps its MD5 mismatch a problem.
fn misread(name: &str, oem: u32) -> Option<Vec<u8>> {
    if name.is_ascii() {
        return None;
    }
    let bytes = encode(name, PATCH_CODE_PAGE)?;
    let read = decode(&bytes, oem);
    (read.map(|r| r.to_lowercase()) != Some(name.to_lowercase())).then_some(bytes)
}

/// `name` in code page `cp`, or None if it has a character that code page lacks (no best-fit
/// stand-ins: those would spell another name).
fn encode(name: &str, cp: u32) -> Option<Vec<u8>> {
    use windows_sys::Win32::Globalization::{WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
    let wide: Vec<u16> = name.encode_utf16().collect();
    let len = i32::try_from(wide.len()).ok().filter(|&l| l > 0)?;
    let mut defaulted = 0;
    // SAFETY: `wide` is `len` units long; the first call only measures, the second writes at most
    // `n` bytes into `out`, which is `n` long.
    let n = unsafe {
        WideCharToMultiByte(cp, WC_NO_BEST_FIT_CHARS, wide.as_ptr(), len, std::ptr::null_mut(), 0, std::ptr::null(), &mut defaulted)
    };
    if n <= 0 || defaulted != 0 {
        return None;
    }
    let mut out = vec![0u8; n as usize];
    let n = unsafe {
        WideCharToMultiByte(cp, WC_NO_BEST_FIT_CHARS, wide.as_ptr(), len, out.as_mut_ptr(), n, std::ptr::null(), &mut defaulted)
    };
    if n <= 0 || defaulted != 0 {
        return None;
    }
    out.truncate(n as usize);
    Some(out)
}

/// `bytes` read in code page `cp`, as the applier reads a patch's names (None if it can't be).
fn decode(bytes: &[u8], cp: u32) -> Option<String> {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    let len = i32::try_from(bytes.len()).ok().filter(|&l| l > 0)?;
    // SAFETY: `bytes` is `len` bytes long; the second call writes at most `n` units into `wide`.
    let n = unsafe { MultiByteToWideChar(cp, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut wide = vec![0u16; n as usize];
    let n = unsafe { MultiByteToWideChar(cp, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), n) };
    (n > 0).then(|| String::from_utf16_lossy(&wide[..n as usize]))
}

/// Which of `names` the patch stores as a file record's long name. rimworld.x3 has each one as a
/// length byte (the name's length plus one), the name, then a NUL; the length byte keeps a name
/// from matching the end of a longer one ("й).tar" in "Russian (Русский).tar"). Read `chunk`
/// bytes at a time (patches can be gigabytes), keeping the end of each chunk for the next, so a
/// record across a chunk boundary is found too.
pub fn names_in_patch(patch: &mut impl Read, names: &[Vec<u8>], chunk: usize) -> std::io::Result<Vec<bool>> {
    // (A name of 255 bytes or more can't have a length byte: never found.)
    let records: Vec<Option<Vec<u8>>> = names
        .iter()
        .map(|n| {
            let len = u8::try_from(n.len() + 1).ok().filter(|_| !n.is_empty())?;
            Some([&[len][..], n.as_slice(), &[0][..]].concat())
        })
        .collect();
    let mut found = vec![false; names.len()];
    let Some(longest) = records.iter().flatten().map(Vec::len).max() else { return Ok(found) };
    // The records to compare at a byte, by that byte (their length byte).
    let mut by_first: Vec<Vec<usize>> = vec![Vec::new(); 256];
    for (i, r) in records.iter().enumerate() {
        if let Some(r) = r {
            by_first[r[0] as usize].push(i);
        }
    }
    let mut buf = Vec::new();
    let mut block = vec![0u8; chunk.max(1)];
    loop {
        let n = patch.read(&mut block)?;
        if n == 0 {
            return Ok(found);
        }
        buf.extend_from_slice(&block[..n]);
        for i in 0..buf.len() {
            for &k in &by_first[buf[i] as usize] {
                if !found[k] && records[k].as_ref().is_some_and(|r| buf[i..].starts_with(r)) {
                    found[k] = true;
                }
            }
        }
        if records.iter().zip(&found).all(|(r, f)| *f || r.is_none()) {
            return Ok(found);
        }
        // A record that starts in the last `longest - 1` bytes may end in the next chunk.
        let keep = buf.len().saturating_sub(longest - 1);
        buf.drain(..keep);
    }
}

/// The final check's note for files an applier left as they were (`paths` relative to the game
/// folder, as the MD5 list spells them).
pub fn note(paths: &[String], unpatched: &Unpatched) -> String {
    let name = |p: &str| p.rsplit(['\\', '/']).next().unwrap_or(p).to_string();
    let cyrillic = paths.iter().all(|p| name(p).chars().any(|c| ('\u{400}'..='\u{52f}').contains(&c)));
    // RimWorld's are its translations, in each part's Languages folder.
    let languages = paths.iter().all(|p| p.rsplit(['\\', '/']).skip(1).any(|d| d.to_lowercase().contains("language")));
    let what = match (paths.len(), cyrillic) {
        (1, true) => "1 file with a Cyrillic name was".to_string(),
        (1, false) => "1 file whose name isn't plain ASCII was".to_string(),
        (n, true) => format!("{n} files with Cyrillic names were"),
        (n, false) => format!("{n} files whose names aren't plain ASCII were"),
    };
    let applier = if unpatched.applier.is_empty() { "RTPatch".to_string() } else { format!("{}, RTPatch", unpatched.applier) };
    let kind = if languages { "They are language files, used only when the game runs in their language; each" } else { "Each" };
    let sample = paths.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    format!(
        "{what} left unpatched by the repack's own patch step ({applier}), as the repack's own installer leaves them on this PC: \
         its patch names them in code page {PATCH_CODE_PAGE} (it was made on a Russian Windows) and this PC's OEM code page is {}, \
         so the patcher can't find them. {kind} is exactly as it was before that step: {sample}{}",
        unpatched.oem,
        if paths.len() > 5 { ", ..." } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUSSIAN: &str = "Russian (Русский).tar";
    const UKRAINIAN: &str = "Ukrainian (Українська).tar";

    /// A patch's file record as rimworld.x3 has them: the 8.3 name, 29 bytes of attributes, size
    /// and times, then the long name with its length byte and a NUL.
    fn record(short: &str, long: &[u8]) -> Vec<u8> {
        let mut r = short.as_bytes().to_vec();
        r.push(0);
        r.extend_from_slice(&[0x00, 0x20, 0x00, 0x00, 0xe2, 0x11, 0x00, 0x8c, 0x58, 0x1c, 0xad, 0x0d, 0x12, 0x81, 0x75]);
        r.extend_from_slice(&[0xa3, 0x13, 0x5a, 0x72, 0x39, 0x33, 0x8d, 0x58, 0x54, 0x55, 0x8d, 0x58, 0x54, 0x55]);
        r.push(long.len() as u8 + 1);
        r.extend_from_slice(long);
        r.push(0);
        r
    }

    fn patch_with(names: &[&[u8]]) -> Vec<u8> {
        let mut p = b"\x4b\x2a\x01\x00 patch header and compressed data \xff\x00\x16".to_vec();
        for (i, n) in names.iter().enumerate() {
            p.extend(record(&format!("FILE~{i}.TAR"), n));
            p.extend_from_slice(b"\x00\x16\x90\xe3 delta bytes \x00");
        }
        p
    }

    #[test]
    fn names_in_code_page_866_read_in_another_oem_code_page() {
        // The bytes rimworld.x3 holds for the Russian translation, and how a US PC reads them.
        let bytes = encode(RUSSIAN, 866).unwrap();
        assert_eq!(crate::extract::hex(&bytes), "5275737369616e202890e3e1e1aaa8a9292e746172");
        assert_eq!(decode(&bytes, 437).unwrap(), "Russian (Éπßß¬¿⌐).tar");
        assert_eq!(decode(&bytes, 866).unwrap(), RUSSIAN);
        assert_eq!(misread(RUSSIAN, 437), Some(bytes.clone()));
        assert_eq!(misread(RUSSIAN, 850), Some(bytes));
        assert_eq!(misread(UKRAINIAN, 437).map(|b| crate::extract::hex(&b)).as_deref(), Some("556b7261696e69616e202893aae0a0f5ade1ecaaa0292e746172"));
        // A Russian PC reads them as written; ASCII names read the same everywhere; names code
        // page 866 can't spell (no best fit: "c" for "ç" would be another name) are left out.
        assert_eq!(misread(RUSSIAN, 866), None);
        assert_eq!(misread("German (Deutsch).tar", 437), None);
        assert_eq!(misread("French (Français).tar", 437), None);
        assert_eq!(encode("Français", 866), None);
    }

    #[test]
    fn records_are_found_by_their_whole_name() {
        let ru = encode(RUSSIAN, 866).unwrap();
        let tail = encode("ий).tar", 866).unwrap();
        let ua = encode(UKRAINIAN, 866).unwrap();
        let patch = patch_with(&[&ru, b"About.xml"]);
        let names = [ru.clone(), tail, ua, b"About.xml".to_vec(), Vec::new(), vec![b'x'; 300]];
        let found = names_in_patch(&mut patch.as_slice(), &names, 1 << 20).unwrap();
        // The end of a longer name, a name the patch doesn't have, an empty or overlong name: not
        // found.
        assert_eq!(found, [true, false, false, true, false, false]);
        // A record across a chunk boundary, wherever the boundary falls.
        for chunk in 1..=patch.len() {
            let found = names_in_patch(&mut patch.as_slice(), &names[..1], chunk).unwrap();
            assert_eq!(found, [true], "chunk {chunk}");
        }
        let at = patch.windows(ru.len()).position(|w| w == ru).unwrap();
        let found = names_in_patch(&mut patch.as_slice(), &names[..1], at + 4).unwrap();
        assert_eq!(found, [true], "split inside the name");
    }

    #[test]
    fn files_the_applier_cant_find() {
        let dir = tempfile::tempdir().unwrap();
        let lang = dir.path().join("Data").join("Core").join("Languages");
        std::fs::create_dir_all(&lang).unwrap();
        for n in [RUSSIAN, UKRAINIAN, "French (Français).tar", "German (Deutsch).tar"] {
            std::fs::write(lang.join(n), n).unwrap();
        }
        std::fs::write(dir.path().join("Version.txt"), "1.5").unwrap();
        // The patch names the Russian, German and Version files, not the Ukrainian one.
        let patch = dir.path().join("game.x3");
        let ru = encode(RUSSIAN, 866).unwrap();
        std::fs::write(&patch, patch_with(&[&ru, b"German (Deutsch).tar", b"Version.txt"])).unwrap();
        assert_eq!(misread_names(dir.path(), 437).len(), 2, "Russian and Ukrainian");
        assert_eq!(unfound_files(&patch, dir.path(), 437).unwrap(), [lang.join(RUSSIAN)]);
        assert!(unfound_files(&patch, dir.path(), 866).unwrap().is_empty());
        assert!(misread_names(dir.path(), 866).is_empty());
        // Nothing to look for: the patch isn't read (here: there is none).
        std::fs::remove_file(lang.join(RUSSIAN)).unwrap();
        std::fs::remove_file(lang.join(UKRAINIAN)).unwrap();
        assert!(unfound_files(&dir.path().join("missing.x3"), dir.path(), 437).unwrap().is_empty());
    }

    #[test]
    fn only_the_known_applier() {
        let dir = tempfile::tempdir().unwrap();
        let x3 = dir.path().join("x3.exe");
        std::fs::write(&x3, vec![0u8; APPLIER.0 as usize]).unwrap();
        std::fs::write(dir.path().join(PATCH_DLL.0), vec![0u8; PATCH_DLL.1 as usize]).unwrap();
        assert!(!is_applier(&x3), "same sizes, other contents");
        assert!(!is_applier(&dir.path().join("missing.exe")));
    }

    #[test]
    fn the_note_says_why() {
        let u = Unpatched { files: HashMap::new(), oem: 437, applier: "x3.exe".into() };
        let paths: Vec<String> = ["Core", "Biotech", "Ideology", "Royalty", "Anomaly", "Odyssey"]
            .iter()
            .map(|p| format!(r"Data\{p}\Languages\{RUSSIAN}"))
            .collect();
        let n = note(&paths, &u);
        assert!(n.starts_with("6 files with Cyrillic names were left unpatched by the repack's own patch step (x3.exe, RTPatch)"), "{n}");
        assert!(n.contains("code page 866") && n.contains("OEM code page is 437"), "{n}");
        assert!(n.contains("language files"), "{n}");
        assert!(n.contains(r"Data\Core\Languages\Russian (Русский).tar") && n.ends_with(", ..."), "{n}");
        let one = note(&["Музыка.ogg".to_string()], &u);
        assert!(one.starts_with("1 file with a Cyrillic name was") && !one.contains("language files"), "{one}");
    }
}
