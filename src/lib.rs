//! arc-unpack: parallel FreeArc archive unpacker.
pub mod arcini;
pub mod bikzsplit;
pub mod config;
pub mod events;
pub mod extract;
pub mod fgcrc;
pub mod format;
pub mod guard;
pub mod helpers;
pub mod inno;
pub mod install;
pub mod lzma;
pub mod memlimit;
pub mod method;
/// The caching allocator for Oodle, shared with the xtool plugin (oo2reck's Oodle runs here).
#[cfg(windows)]
#[path = "../xtool-timer/src/oodle_cache.rs"]
pub mod oodle_cache;
pub mod pascal;
pub mod pcfsplit;
pub mod perf;
pub mod pipe;
pub mod setup_script;
pub mod sevenz;
pub mod progress;
pub mod publish;
pub mod rtpatch;
pub mod runtimes;
pub mod stage;
pub mod sysdirs;
pub mod tools;
pub mod uelrsplit;
pub mod uninstall;
pub mod xtsplit;
pub mod xz;
pub mod zstdrec;
