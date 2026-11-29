//! Moving an archive's files into the game folder in the archive's own order.
//!
//! FreeArc (and unarc.dll) write one file at a time, in the archive's order: once a file exists,
//! every file before it is complete. Programs a script starts without waiting rely on that. GTA
//! V's build03.bat loops on `if not exist z02.rpf goto z01` and then patches z01.rpf, while the
//! next archive is still unpacking; 007 First Light's w01.bat waits for chunk0_t.fgpack, then
//! works on chunk0_b.fgpack. Here blocks decode in parallel and several threads write each
//! block's files, so a later file can exist before an earlier one is complete.
//!
//! So while such a program runs, an archive is unpacked into a staging folder instead, and each
//! file is moved into the game folder once it and every file before it are complete
//! (`Publisher`): a file there means the same as with FreeArc.
//!
//! Archives unarc.dll unpacks are told apart by the file unarc names as it starts each one
//! (`started`): those before it are complete.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use crate::extract::safe_join;
use crate::format::Archive;

/// One archive's files, moved from `stage` into `out` in the archive's order.
pub struct Publisher {
    stage: PathBuf,
    items: Vec<Item>,
    /// Each entry by `key`; None for a key several entries share.
    by_key: HashMap<String, Option<usize>>,
    state: Mutex<State>,
}

struct Item {
    /// The path in the archive (its file in the staging folder).
    rel: String,
    /// Where it goes; None if it doesn't (outside the extracted part, or an unsafe path).
    dest: Option<PathBuf>,
    dir: bool,
    /// A folder or an empty file: FreeArc creates those before it decodes their block.
    empty: bool,
    /// The first entry of its block.
    block_first: usize,
    /// Its bytes (0 for a folder), for `written`.
    size: u64,
}

struct State {
    done: Vec<bool>,
    /// The first entry not moved yet.
    next: usize,
    /// Moving files as they complete (otherwise only at `finish`).
    armed: bool,
    /// A file was moved into place.
    moved: bool,
    error: Option<String>,
    /// unarc.dll: the entries before this one are complete (`started`).
    known: usize,
    /// What the files `file_done` was told of hold together, each counted once (`written`).
    written: u64,
}

/// An archive path as unarc.dll names it and as the archive lists it, compared alike.
fn key(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_lowercase()
}

impl Publisher {
    /// The archive's files, unpacked into `stage`, go to `out`; with `base`, only those in that
    /// folder of the archive, its prefix stripped (FreeArc `-ap`).
    pub fn new(archive: &Archive, stage: &Path, out: &Path, base: Option<&str>) -> Publisher {
        let slashes = |s: &str| s.replace('\\', "/").trim_matches('/').to_string();
        let base = base.map(slashes);
        let mut done = vec![false; archive.entries.len()];
        let mut block_first = vec![0; archive.entries.len()];
        let n = done.len();
        for b in &archive.blocks {
            // (A block without data isn't decoded, but its empty files are written and reported
            // like the others: src/extract.rs, make_empty_files.)
            for i in b.entries().filter(|&i| i < n) {
                block_first[i] = b.first_entry;
            }
        }
        let mut by_key: HashMap<String, Option<usize>> = HashMap::new();
        let mut items = Vec::with_capacity(archive.entries.len());
        for (i, e) in archive.entries.iter().enumerate() {
            let dest = match &base {
                None => safe_join(out, &e.path).ok(),
                // Within the part only (the part's own folder is `out`).
                Some(b) => {
                    let path = slashes(&e.path);
                    let n = b.chars().count();
                    let head: String = path.chars().take(n).collect();
                    let rest: String = path.chars().skip(n).collect();
                    match rest.strip_prefix('/') {
                        Some(r) if !r.is_empty() && head.to_lowercase() == b.to_lowercase() => safe_join(out, r).ok(),
                        _ => None,
                    }
                }
            };
            if e.is_dir {
                done[i] = true;
            }
            by_key.entry(key(&e.path)).and_modify(|v| *v = None).or_insert(Some(i));
            let size = if e.is_dir { 0 } else { e.size };
            items.push(Item { rel: e.path.clone(), dest, dir: e.is_dir, empty: e.is_dir || e.size == 0, block_first: block_first[i], size });
        }
        let state = State { done, next: 0, armed: false, moved: false, error: None, known: 0, written: 0 };
        Publisher { stage: stage.to_path_buf(), items, by_key, state: Mutex::new(state) }
    }

    /// unarc.dll started on the entry it calls `name` (its path in the archive): returns the
    /// entries that shows complete, for the caller to pass to `file_done` (after hashing them).
    /// FreeArc closes each file before it opens the next (Unarc/ArcProcess.h), so a file with
    /// data means all entries before it are complete. It creates a block's folders and empty
    /// files before decoding the block's data, so one of those vouches only for earlier blocks.
    /// A name that matches no entry (spelled in another code page) shows nothing, nor does one
    /// that several entries share (which of them is it? An empty copy is reported before the
    /// block's data, and a later copy reopens the same file): those move with the next name
    /// that shows them complete, or at `finish`.
    pub fn started(&self, name: &str) -> Range<usize> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&Some(i)) = self.by_key.get(&key(name)) else {
            return st.known..st.known;
        };
        let item = &self.items[i];
        let upto = if item.empty { item.block_first } else { i };
        let start = st.known;
        st.known = start.max(upto);
        start..st.known
    }

    /// A writer finished the file that is entry `index` of the archive (complete, CRC checked).
    pub fn file_done(&self, index: usize) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.done.get(index) == Some(&false) {
            st.done[index] = true;
            st.written = st.written.saturating_add(self.items.get(index).map_or(0, |i| i.size));
        }
        if st.armed {
            self.pump(&mut st);
        }
    }

    /// What the files written in full so far hold (those `file_done` was told of): an
    /// extraction still running has written at least this much, so what it has yet to write is
    /// no more than what it unpacks to less this (install.rs, `ScriptRunner::early_bytes`).
    pub fn written(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).written
    }

    /// From now on, files move in as they complete (those complete already move now).
    pub fn arm(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.armed = true;
        self.pump(&mut st);
    }

    /// Has a file been moved into place? Then the archive can't simply be unpacked again: the
    /// program watching may be changing it already.
    pub fn moved(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).moved
    }

    /// The extraction succeeded: moves every file not moved yet (those unarc.dll wrote too), in
    /// order. Fails with the first move that failed.
    pub fn finish(&self) -> Result<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.armed = true;
        st.done.iter_mut().for_each(|d| *d = true);
        self.pump(&mut st);
        match &st.error {
            Some(e) => bail!("{e}"),
            None => Ok(()),
        }
    }

    /// Moves files in while the next one is complete. After a failed move nothing more moves,
    /// so a file in the game folder still means the ones before it are complete.
    fn pump(&self, st: &mut State) {
        while st.error.is_none() && st.next < self.items.len() && st.done[st.next] {
            match self.publish(&self.items[st.next]) {
                Ok(moved) => st.moved |= moved,
                Err(e) => {
                    st.error = Some(format!("{e:#}"));
                    return;
                }
            }
            st.next += 1;
        }
    }

    /// Moves one entry into place; true if that moved a file.
    fn publish(&self, item: &Item) -> Result<bool> {
        let Some(dest) = &item.dest else { return Ok(false) };
        if item.dir {
            std::fs::create_dir_all(dest).with_context(|| format!("create {}", dest.display()))?;
            return Ok(false);
        }
        let src = safe_join(&self.stage, &item.rel)?;
        // Never written (an entry of a skipped block), or moved already under the same path.
        if !src.is_file() {
            return Ok(false);
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        }
        std::fs::rename(&src, dest).with_context(|| format!("move {} to {}", src.display(), dest.display()))?;
        Ok(true)
    }
}

/// Moves the files left in `from` (what the archive's entries don't name: usually none, or
/// what a codec left there) to the same places under `to`. Unlike `move_tree`, it creates no
/// folder that has no file to take: a program the script started may have removed folders
/// whose files moved in already (GTA V's build03.bat: `rd /q /s 01` after building 01.rpf).
pub fn move_leftovers(from: &Path, to: &Path) -> Result<()> {
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dst = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            move_leftovers(&e.path(), &dst)?;
        } else {
            std::fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
            std::fs::rename(e.path(), &dst).with_context(|| format!("move {} to {}", e.path().display(), dst.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Checksum, DataBlock, Entry};

    fn entry(path: &str, dir: bool) -> Entry {
        Entry { path: path.into(), size: if dir { 0 } else { 3 }, mtime: 0, is_dir: dir, crc: 0 }
    }

    fn archive(paths: &[(&str, bool)], blocks: &[(usize, usize, u64)]) -> Archive {
        Archive {
            path: PathBuf::from("t.bin"),
            len: 0,
            blocks: blocks
                .iter()
                .map(|&(first_entry, entry_count, origsize)| DataBlock {
                    method: "storing".into(),
                    pos: 0,
                    compsize: origsize,
                    first_entry,
                    entry_count,
                    origsize,
                })
                .collect(),
            entries: paths.iter().map(|&(p, d)| entry(p, d)).collect(),
            checksum: Checksum::Standard,
            unlisted: None,
        }
    }

    fn write(root: &Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, rel).unwrap();
    }

    #[test]
    fn files_appear_in_archive_order_once_complete() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        let a = archive(&[("z01.rpf", false), ("z02.rpf", false), ("sub", true), ("sub/z03.rpf", false)], &[(0, 2, 6), (2, 2, 3)]);
        let p = Publisher::new(&a, &stage, &out, None);
        p.arm();
        // The second block finishes first: nothing may appear before z01 and z02 are complete.
        write(&stage, "sub/z03.rpf");
        p.file_done(3);
        write(&stage, "z02.rpf");
        p.file_done(1);
        assert!(!out.join("z02.rpf").exists() && !out.join("sub").join("z03.rpf").exists());
        write(&stage, "z01.rpf");
        p.file_done(0);
        for f in ["z01.rpf", "z02.rpf", "sub/z03.rpf"] {
            assert_eq!(std::fs::read_to_string(out.join(f)).unwrap(), f);
            assert!(!stage.join(f).exists());
        }
        p.finish().unwrap();
    }

    #[test]
    fn unarmed_moves_nothing_until_armed() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        let a = archive(&[("a.dat", false), ("b.dat", false)], &[(0, 2, 6)]);
        let p = Publisher::new(&a, &stage, &out, None);
        write(&stage, "a.dat");
        p.file_done(0);
        assert!(!p.moved());
        assert!(!out.join("a.dat").exists());
        p.arm();
        assert!(out.join("a.dat").is_file() && !out.join("b.dat").exists() && p.moved());
        // finish: what no writer reported (unarc.dll wrote it) moves too.
        write(&stage, "b.dat");
        p.finish().unwrap();
        assert!(out.join("b.dat").is_file());
    }

    #[test]
    fn base_part_only_its_files_without_the_prefix() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("tmp"));
        let a = archive(&[("Work", true), ("work/run.exe", false), ("mover/mover.bat", false)], &[(0, 3, 6)]);
        let p = Publisher::new(&a, &stage, &out, Some("work"));
        write(&stage, "work/run.exe");
        write(&stage, "mover/mover.bat");
        p.finish().unwrap();
        assert!(out.join("run.exe").is_file());
        assert!(!out.join("mover").exists() && !out.join("work").exists());
        assert!(stage.join("mover/mover.bat").is_file()); // left in the staging folder
    }

    #[test]
    fn skipped_blocks_and_duplicates_dont_hold_up_the_rest() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        // Block 0 holds only a folder (no file to write); x.dat occurs twice.
        let a = archive(&[("empty", true), ("x.dat", false), ("y.dat", false), ("x.dat", false)], &[(0, 1, 0), (1, 3, 9)]);
        let p = Publisher::new(&a, &stage, &out, None);
        p.arm();
        // The second x.dat reported first: nothing moves before the first x.dat and y.dat.
        write(&stage, "x.dat");
        p.file_done(3);
        assert!(out.join("empty").is_dir() && !out.join("x.dat").exists());
        p.file_done(1);
        assert!(out.join("x.dat").is_file() && !out.join("y.dat").exists());
        std::fs::write(stage.join("x.dat"), "second").unwrap();
        write(&stage, "y.dat");
        p.file_done(2);
        assert!(out.join("y.dat").is_file());
        assert_eq!(std::fs::read_to_string(out.join("x.dat")).unwrap(), "second");
        p.finish().unwrap();
    }

    #[test]
    fn empty_files_of_a_block_without_data_move_in_their_place() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        // Block 1 has only an empty file: not decoded, but the file is written and reported.
        let mut a = archive(&[("a.dat", false), ("e.txt", false), ("b.dat", false)], &[(0, 1, 3), (1, 1, 0), (2, 1, 3)]);
        a.entries[1].size = 0;
        let p = Publisher::new(&a, &stage, &out, None);
        p.arm();
        write(&stage, "a.dat");
        p.file_done(0);
        assert!(out.join("a.dat").is_file());
        // b.dat waits for the empty file before it.
        write(&stage, "b.dat");
        p.file_done(2);
        assert!(!out.join("b.dat").exists());
        std::fs::write(stage.join("e.txt"), "").unwrap();
        p.file_done(1);
        assert!(out.join("e.txt").is_file() && out.join("b.dat").is_file());
        assert!(!stage.join("e.txt").exists());
        p.finish().unwrap();
    }

    #[test]
    fn written_counts_each_file_reported_once() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        // Files of 3 bytes each and a folder; reports arrive out of order, one twice.
        let a = archive(&[("a.dat", false), ("sub", true), ("sub/b.dat", false), ("c.dat", false)], &[(0, 4, 9)]);
        let p = Publisher::new(&a, &stage, &out, None);
        assert_eq!(p.written(), 0);
        p.file_done(2);
        assert_eq!(p.written(), 3);
        p.file_done(2);
        p.file_done(1);
        assert_eq!(p.written(), 3, "a file reported again, and a folder, add nothing");
        p.file_done(0);
        p.file_done(3);
        p.file_done(9);
        assert_eq!(p.written(), 9);
    }

    #[test]
    fn a_failed_move_stops_the_ones_after_it() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        let a = archive(&[("a.dat", false), ("b.dat", false)], &[(0, 2, 6)]);
        let p = Publisher::new(&a, &stage, &out, None);
        write(&stage, "a.dat");
        write(&stage, "b.dat");
        // A folder where a.dat must go: the move fails.
        std::fs::create_dir_all(out.join("a.dat").join("x")).unwrap();
        p.arm();
        p.file_done(0);
        p.file_done(1);
        assert!(!out.join("b.dat").exists());
        assert!(p.finish().is_err());
        assert!(!out.join("b.dat").exists());
    }

    /// The entries unarc.dll's reports show complete, each passed on as a writer would.
    fn report(p: &Publisher, name: &str) -> Range<usize> {
        let r = p.started(name);
        r.clone().for_each(|i| p.file_done(i));
        r
    }

    #[test]
    fn unarc_names_show_the_files_before_complete() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        let mut a = archive(&[("a.dat", false), ("b.dat", false), ("c.dat", false), ("D", true), ("D/e.dat", false)], &[(0, 3, 6), (3, 2, 3)]);
        a.entries[1].size = 0;
        let p = Publisher::new(&a, &stage, &out, None);
        p.arm();
        for f in ["a.dat", "b.dat", "c.dat", "D/e.dat"] {
            write(&stage, f);
        }
        // Block 0: its empty file first, then the files with data, in order.
        assert_eq!(report(&p, "B.DAT"), 0..0);
        assert_eq!(report(&p, "a.dat"), 0..0);
        assert!(!out.join("a.dat").exists());
        assert_eq!(report(&p, "c.dat"), 0..2);
        assert!(out.join("a.dat").is_file() && out.join("b.dat").is_file() && !out.join("c.dat").exists());
        // Block 1's folder: block 0 is complete. A name matching nothing shows nothing.
        assert_eq!(report(&p, "d"), 2..3);
        assert!(out.join("c.dat").is_file());
        assert_eq!(report(&p, "d\\\u{fffd}.dat"), 3..3);
        assert_eq!(report(&p, "D\\e.dat"), 3..4);
        assert!(!out.join("D").join("e.dat").exists());
        p.finish().unwrap();
        assert!(out.join("D").join("e.dat").is_file());
    }

    #[test]
    fn unarc_names_several_entries_share_show_nothing() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        // x.dat twice: once with data, once empty (created before the block's data).
        let mut a = archive(&[("a.dat", false), ("x.dat", false), ("b.dat", false), ("x.dat", false), ("c.dat", false)], &[(0, 5, 12)]);
        a.entries[3].size = 0;
        let p = Publisher::new(&a, &stage, &out, None);
        assert_eq!(report(&p, "x.dat"), 0..0); // the empty copy, before a.dat is written
        assert_eq!(report(&p, "a.dat"), 0..0);
        assert_eq!(report(&p, "x.dat"), 0..0);
        assert_eq!(report(&p, "b.dat"), 0..2);
        assert_eq!(report(&p, "c.dat"), 2..4);
        // Unarmed: nothing moved, all of it reported complete.
        assert!(!p.moved());
    }

    #[test]
    fn leftovers_move_without_recreating_removed_folders() {
        let t = tempfile::tempdir().unwrap();
        let (stage, out) = (t.path().join("stage"), t.path().join("game"));
        // Folder 01 moved in and was removed by the script's program (rd /q /s 01): its empty
        // copy in the staging folder must not come back. A stray file still moves.
        std::fs::create_dir_all(stage.join("01").join("sub")).unwrap();
        write(&stage, "x/stray.tmp");
        std::fs::create_dir_all(&out).unwrap();
        move_leftovers(&stage, &out).unwrap();
        assert!(!out.join("01").exists());
        assert!(out.join("x").join("stray.tmp").is_file());
    }
}
