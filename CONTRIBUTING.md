# Contributing

Thanks for helping. This page is short on purpose: the rule first, then how to build, test and send a change.

## The rule: byte-identical

An install by arc-unpack must write exactly the files the repack's own installer writes, byte for byte. A change that is faster but changes one byte is a bug. Speed comes second.

Two scripts check this on repacks you have on disk:

- **`bench\golden.ps1 '<repack folder>',...`** decodes every FreeArc archive of those repacks and checks every file's CRC, without installing. It needs no administrator rights: an archive whose codecs need them is skipped and named (exit code 2), so run it elevated to check those too. Use it after changing how archives decode (stages, LZMA, 4x4, the splitters, the codec and unarc hosts).
- **`bench\compare.ps1 -Repacks '<repack folder>'`** runs the repack's own installer and `arc-unpack install` with the same parts, and compares the MD5 of every installed file. It needs an administrator PowerShell. With `-SkipOriginal` it compares with the manifest an earlier run of the original installer left in `bench\results\manifests`. Use it after changing the install path, and before a release.

`bench\results` is not committed: it holds game names and paths.

## Build

```powershell
.\build.ps1
```

It needs Rust 1.95+ with the `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc` targets (it adds the i686 one with rustup if it's missing), and the MSVC build tools. It builds the 32-bit and 64-bit helpers first (`cls-host`, `unarc-host`, the uninstaller, `arc-unpack-tool`, the xtool plugin), then `arc-unpack.exe` and `arc-unpack-gui.exe` with the helpers inside them, and copies everything into `dist\`. It stops if anything it built needs `vcruntime140.dll`: run cargo inside this folder and leave `RUSTFLAGS` unset, so `.cargo/config.toml` links the C runtime statically (`RUSTFLAGS` would replace it).

## Test

```powershell
cargo test --release
cargo clippy --all-targets      # no new warnings
```

- **The unit tests** live next to the code in `src\`.
- **The synthetic suite** (`tests\synthetic.rs`) builds FreeArc archives byte by byte and runs the real `arc-unpack` binary on them. Some of its tests first build a small test codec, `testdata\cls-xortest`.
- **Against FitGirl's own unarc.dll:** one ignored test extracts the same synthetic archives with arc-unpack and with a repack's `unarc.dll`, and compares the outputs byte for byte. It needs the 32-bit `unarc-host` and the path of a repack's `unarc.dll` (it is copied, not changed):

  ```powershell
  cargo build --release --target i686-pc-windows-msvc --bin unarc-host
  $env:ARC_UNPACK_TEST_UNARC_DLL = '<a repack''s unarc.dll>'
  cargo test --release --test synthetic unarc -- --ignored
  ```

  `ARC_UNPACK_HOST_DIR` can point it at a folder with `unarc-host-x86.exe` instead.
- **A few other ignored tests** need captured codec streams, a repack's own DLLs or programs, or must run alone. The comment above each says how to run it.

CI (`.github/workflows/ci.yml`) builds the 32-bit helpers, runs `cargo test` and `cargo clippy --all-targets` and builds the xtool plugin on every pull request. The checks with real repacks (`golden.ps1`, `compare.ps1`) stay on your PC.

## Speed claims

A change that says it is faster needs numbers from `bench\compare.ps1`. It flushes the file cache before each run, then times the repack's own installer (up to the end of its own file check, QuickSFV, because arc-unpack checks files while it writes them) and `arc-unpack install` with default settings and the same parts. `python bench\ledger.py add bench\results\*.json` adds the runs to `bench\ledger.jsonl`, `python bench\ledger.py table` prints the medians, and `python bench\ledger.py docs` writes them into the [benchmark page](https://joeykhd.github.io/arc-unpacker/) (`site/`) and the README's headline (from the PC with the most repacks in the ledger). Give the game, the times before and after, and the PC.

For one codec on its own, see `ARC_UNPACK_TEE_DIR` and `arc-unpack replay` in [How it works](docs/HOW-IT-WORKS.md#command-line).

## Commits and comments

- **Commits:** one emoji and a short plain sentence that says what changed, for example `🐛 Empty files of a block without data are made, and such a block is never decoded, as FreeArc 0.67 does`. Common ones: 🐛 fix, ⚡ faster, 🛡️ safer, 🧪 tests, 📝 docs and comments, ♻️ restructuring, 🧹 clippy and cleanup, 📊 benchmark results.
- **Comments say why, with the evidence:** the game, the log line, the measurement. For example: `(Blocks smaller than the method's b, which FreeArc never writes, crash unarc.dll: 0xc0000374 with b256mb and 1 MiB blocks, 2026-11-29.)`

## A repack that fails

Use the [bug report form](https://github.com/JoeyKhd/arc-unpacker/issues/new/choose). Name the game and the repack as the repack shows them. **Never post download links** to repacks, torrents or game files, in issues, pull requests, comments or code.

## Licence

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in arc-unpack by you, as defined in the Apache-2.0 license, shall be dual licensed as in the [README](README.md#licence) (MIT OR Apache-2.0), without any additional terms or conditions.

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).
