<p align="center"><img src="docs/banner.svg" alt="arc-unpacker: installs repacks faster, using the installer's own steps" width="100%"></p>

<p align="center">
  <a href="https://github.com/JoeyKhd/arc-unpacker/releases/latest"><img alt="Release v1.0.16" src="https://img.shields.io/badge/release-v1.0.16-22c55e?style=for-the-badge&labelColor=111112"></a>
  <a href="https://www.virustotal.com/gui/file/73e19f2639296074447dd6b8a6c0d0fe49a397be4cba9f8cea16490f7bf20f8b"><img alt="VirusTotal: 0 of 69 engines detect v1.0.15" src="https://img.shields.io/badge/virustotal-0%2F69-22c55e?style=for-the-badge&labelColor=111112&logo=virustotal"></a>
  <img alt="Windows 10 and 11, x64" src="https://img.shields.io/badge/windows-10%20%2F%2011%20x64-2c2c2e?style=for-the-badge&labelColor=111112">
  <img alt="Licence: MIT or Apache 2.0" src="https://img.shields.io/badge/licence-MIT%20%2F%20Apache%202.0-2c2c2e?style=for-the-badge&labelColor=111112">
</p>

**Installs FitGirl-style repacks 1.8× faster than their own installer across 176 tested repacks (up to 5.6×), with byte-identical results.** It runs the installer's own steps on a parallel engine and checks every file as it writes it.

<p align="center">
  <a href="https://github.com/JoeyKhd/arc-unpacker/releases/latest"><img src="docs/button-download.svg" alt="Download for Windows" height="48"></a>&nbsp;
  <a href="https://joeykhd.github.io/arc-unpacker/"><img src="docs/button-benchmarks.svg" alt="Benchmarks" height="48"></a>&nbsp;
  <a href="docs/HOW-IT-WORKS.md"><img src="docs/button-how.svg" alt="How it works" height="48"></a>
</p>

<p align="center"><img src="docs/screenshot.png" alt="The arc-unpack window with Far Cry 4 ready to install: the repack's parts, where it goes, the options and Install" width="100%"></p>

## Install a repack

1. Download **`arc-unpack-gui.exe`** from the [latest release](https://github.com/JoeyKhd/arc-unpacker/releases/latest). It's a single file.
2. Run it. It asks for administrator rights, as repack installers do.
3. Drop the repack folder onto the window, tick the parts you want and press **Install**.

- **Add a bonus or language pack later:** untick the base game, set **To** to the game's folder and press **Add to installed game**. The main `.bin` files needn't be there any more, and it works whichever installer put the game there.
- **Finish a stopped or partial install:** set **Only archives** to the `.bin` names that still need unpacking (for example `fg-03.bin, fg-04.bin`), leave the others blank, and install again into the same folder. Already-good archives are skipped; codec tools the script keeps in its temp folder still unpack so the selected ones can decode. The free-space check credits files already on disk at full size. From a terminal: `--archives fg-03.bin,fg-04.bin`.
- **Short on disk for temp files:** set **Cache folder** to a drive with room (default is `%LOCALAPPDATA%\arc-unpack`). From a terminal: `--cache-dir S:\arc-unpack-cache`.
- **Short on RAM:** tick **Limit RAM to** and set how many GB the install may use. It's slower.
- **From a terminal:** `arc-unpack install "<repack>" "<folder>"`. `arc-unpack script "<repack>"` lists every step a repack takes, without installing it.

> Use it only on archives you have the right to extract.

## Why it's faster

- **Archives are unpacked before the script asks for them.** While the installer's steps run in order, the archives needed later are already being extracted.
- **Every codec stage runs at once.** A chain like xtool → srep → lolz runs as concurrent processes, and memory-hungry stages share RAM safely.
- **Checking is free.** Files are hashed against the repack's MD5 list as they're written, so there's no second pass over the game.

## What it handles

- **Inno Setup + FreeArc repacks,** the format FitGirl uses "in 99.9% of cases": the installer's ISDone steps, its tools and its CLS codecs (xtool, srep, lolz, …). **Tested end to end** on 176 repacks, each compared file by file with what its own installer writes.
- **Runtimes** (DirectX, Visual C++, .NET): offered when this PC is missing one, from the same Microsoft links the installer uses, and checked for Microsoft's signature. Otherwise arc-unpack never goes online.
- **Shortcuts and uninstalling:** a desktop shortcut, a Start menu entry, and an uninstaller in Settings → Apps that removes exactly what the install added. Your saves stay.

## Build

```powershell
.\build.ps1              # -> dist\ : arc-unpack.exe, arc-unpack-gui.exe (self-contained)
cargo test --release     # unit and end-to-end tests
# The same archives through FitGirl's own unarc.dll, compared byte for byte (needs the 32-bit
# unarc-host: cargo build --release --target i686-pc-windows-msvc --bin unarc-host)
$env:ARC_UNPACK_TEST_UNARC_DLL = '<a repack's unarc.dll>'; cargo test --release --test synthetic unarc -- --ignored
```

Requires Rust 1.95+ with the `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc` targets, and the MSVC build tools.

## Credits

- [FreeArc](https://en.wikipedia.org/wiki/FreeArc) by Bulat Ziganshin: the archive format, the CLS interface and `arc.ini` semantics (from the FreeArc 0.67 sources).
- [innoextract](https://constexpr.org/innoextract/) by Daniel Scharrer: its documentation of the Inno Setup data layout.
- [RemObjects Pascal Script](https://github.com/remobjects/pascalscript): its runtime defines the bytecode Inno Setup compiles install scripts into.

## Licence

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache 2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in arc-unpack by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

<details>
<summary>Parts that aren't arc-unpack's own keep their licences</summary>

- **[`third_party/lzma-sdk-25.01`](third_party/lzma-sdk-25.01/README.md):** the LZMA SDK's decoder by Igor Pavlov, in the public domain. It is compiled into the programs.
- **Rust crates:** the crates arc-unpack is built from (see `Cargo.lock`) keep their own licences. One of them, `lz4-sys`, builds in the LZ4 1.10.0 library (BSD 2-Clause).
- **Fonts:** egui's default fonts are built into `arc-unpack-gui.exe`: Ubuntu Light (Ubuntu Font Licence 1.0), Hack (MIT, and the Bitstream Vera licence for the parts that come from Bitstream Vera) and egui's icon font (MIT). Segoe UI and Bahnschrift, which the window uses when Windows has them, are read from Windows' Fonts folder, not shipped. The README header's lettering is outlined from Barlow Condensed (SIL Open Font License 1.1).
- **No codec or tool programs from repacks, FreeArc or FitGirl are included.** The release programs carry only arc-unpack's own helpers, built from this repository (`cls-host`, `unarc-host`, `arc-unpack-tool`, the uninstaller and the xtool plugin). FreeArc's `unarc.dll`, the `cls-*.dll` codecs and the other codec and tool programs an install runs, apart from arc-unpack's own helpers, come from the repack you install: they are unpacked from it (its setup.exe, and for some repacks its archives) into `%LOCALAPPDATA%\arc-unpack`. Runtimes are taken from setup.exe or downloaded from the links its script names.

</details>
