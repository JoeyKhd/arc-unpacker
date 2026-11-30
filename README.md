<p align="center"><img src="docs/banner.svg" alt="arc-unpacker: fast, parallel installer for FreeArc-based repacks" width="100%"></p>

<p align="center">
  <a href="https://github.com/JoeyKhd/arc-unpacker/releases"><img alt="Release v1.0.14" src="https://img.shields.io/badge/release-v1.0.14-blue"></a>
  <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078d4">
  <img alt="Rust" src="https://img.shields.io/badge/built%20with-Rust-dea584">
</p>

# arc-unpacker

**Installs FitGirl-style repacks 1.8× faster than their own installer across 143 tested repacks (up to 5.6×), with byte-identical results.** It runs the installer's own install steps on a parallel engine, and checks every file while writing it.

**[→ Benchmarks: every game we tested, its own installer vs arc-unpack](https://joeykhd.github.io/arc-unpacker/)**

<p align="center"><img src="docs/screenshot.png" alt="arc-unpack after an install: what was installed, how long it took, and the verified file count" width="720"></p>

## Use it

1. Download **`arc-unpack-gui.exe`** from the [latest release](https://github.com/JoeyKhd/arc-unpacker/releases). It's a single file.
2. Run it. It asks for administrator rights, as repack installers do.
3. Drop the repack folder onto the window, pick the optional parts you want, and press **Install**.

<p align="center"><img src="docs/drop.svg" alt="Drag the repack folder onto the arc-unpack window" width="640"></p>

**Add a bonus or language pack later:** untick the base game, choose the folder the game is installed in, and press **Add to installed game**. The main `.bin` files don't need to be there anymore. Works on games installed by arc-unpack or by the repack's own installer.

**Short on RAM?** Tick **Limit RAM to** and set how many GB the install may use. It's slower.

From a terminal: `arc-unpack install "<repack folder>" "<game folder>"`.

> Use it only on archives you have the right to extract.

## Why it's faster

- **Archives are unpacked before the script asks for them.** While the installer's steps run one by one, the archives needed later are already being extracted, then moved into place at their step.
- **Every codec stage runs at once.** A chain like xtool → srep → lolz runs as concurrent processes instead of one after another. Memory-hungry stages share RAM safely.
- **Checking is free.** Files are hashed against the repack's MD5 list as they're written, so there's no second pass over the game.

More in [How it works](docs/HOW-IT-WORKS.md).

## Works with

- **Inno Setup + FreeArc repacks:** the format FitGirl uses "in 99.9% of cases". arc-unpack runs the installer's ISDone extraction steps and post-processing tools, with its CLS codecs (xtool, srep, lolz, …).
- **Check any repack in seconds, without installing:** `arc-unpack script "<repack folder>"` lists every step, or names what isn't supported.
- **Tested end to end** on 143 repacks ([benchmarks](https://joeykhd.github.io/arc-unpacker/)). Every install was compared file by file with the original installer's output.

**Runtimes (DirectX, Visual C++, .NET):** if this PC is missing one the game needs, the window offers **Install missing runtimes**, ticked by default as in FitGirl's installer. They're downloaded from the same Microsoft links the installer uses, checked for Microsoft's signature, and installed silently. Otherwise arc-unpack never connects to the internet.

**Shortcuts and uninstalling:** the game's desktop shortcut and Start menu entry are made after the install (both ticked by default). Every install gets an uninstaller, listed in Settings → Apps like any other program (`uninstall.exe` in the game folder). It removes exactly what the install added; saves and settings the game made itself stay.

## Build

```powershell
.\build.ps1              # -> dist\ : arc-unpack.exe, arc-unpack-gui.exe (self-contained)
cargo test --release     # unit and end-to-end tests
# The same archives through FitGirl's own unarc.dll, compared byte for byte (needs the 32-bit
# unarc-host: cargo build --release --target i686-pc-windows-msvc --bin unarc-host)
$env:ARC_UNPACK_TEST_UNARC_DLL = '<a repack's unarc.dll>'; cargo test --release --test synthetic unarc -- --ignored
```

Requires Rust 1.95+ with the `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc` targets, and the MSVC build tools.

## Acknowledgements

- [FreeArc](https://en.wikipedia.org/wiki/FreeArc) by Bulat Ziganshin, for the archive format, the CLS interface and `arc.ini` semantics (from the FreeArc 0.67 sources).
- [innoextract](https://constexpr.org/innoextract/) by Daniel Scharrer, for its documentation of the Inno Setup data layout.
- [RemObjects Pascal Script](https://github.com/remobjects/pascalscript), whose runtime defines the bytecode Inno Setup compiles install scripts into.

## Licence

arc-unpack is licensed under either of these, at your option:

- the MIT licence ([LICENSE-MIT](LICENSE-MIT))
- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in arc-unpack by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

Parts that aren't arc-unpack's own keep their licences:

- **[`third_party/lzma-sdk-25.01`](third_party/lzma-sdk-25.01/README.md):** the LZMA SDK's decoder by Igor Pavlov, in the public domain. It is compiled into the programs.
- **Rust crates:** the crates arc-unpack is built from (see `Cargo.lock`) keep their own licences. One of them, `lz4-sys`, builds in the LZ4 1.9.4 library (BSD 2-Clause).
- **Fonts:** egui's default fonts are built into `arc-unpack-gui.exe`: Ubuntu Light (Ubuntu Font Licence 1.0), Hack (MIT, and the Bitstream Vera licence for the parts that come from Bitstream Vera) and egui's icon font (MIT). Segoe UI, which the window uses when Windows has it, is read from Windows' Fonts folder, not shipped.
- **No codec or tool programs from repacks, FreeArc or FitGirl are included.** The release programs carry only arc-unpack's own helpers, built from this repository (`cls-host`, `unarc-host`, `arc-unpack-tool`, the uninstaller and the xtool plugin). FreeArc's `unarc.dll`, the `cls-*.dll` codecs and the other codec and tool programs an install runs, apart from arc-unpack's own helpers, come from the repack you install: they are unpacked from it (its setup.exe, and for some repacks its archives) into `%LOCALAPPDATA%\arc-unpack`. Runtimes are taken from setup.exe or downloaded from the links its script names.
