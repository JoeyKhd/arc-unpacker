# How it works

## It runs the installer's own steps

A repack's `setup.exe` is an Inno Setup program. Its real work happens in a compiled Pascal Script inside it: which archives to unpack, in what order, and which tools to run on the results (rebuilding audio banks, applying patches, running `.bat` scripts, merging file lists).

arc-unpack includes a small Pascal Script interpreter ([`src/pascal.rs`](../src/pascal.rs)) and runs that script itself, supplying the functions it calls ([`src/setup_script.rs`](../src/setup_script.rs)):

- **Archive extraction** (ISDone's `ISArcExtract`) goes through arc-unpack's parallel engine.
- **The repack's own tools** (`ISExec`, `Exec`) run exactly as the script says, in the same order, without windows. A tool the script starts without waiting (`Exec` with `ewNoWait`) starts at its step and runs alongside the steps after it. Such tools wait for a file the next archive contains and then work on the files unpacked before it (FreeArc writes one file at a time, in the archive's order). So while one runs, an archive is unpacked into a staging folder, and each file moves into the game folder once it and every file before it are complete. That holds for archives FreeArc's own unarc.dll unpacks too: a file is complete once unarc names the next one.
- **Faster stand-ins for tools we know exactly** ([`src/tools.rs`](../src/tools.rs)). Some repack tools were reverse-engineered well enough to do their work exactly; they are recognised by their SHA-256, whatever the repack calls them. Before each program the script runs, arc-unpack puts `arc-unpack-tool.exe` in such a tool's place in its own temporary folder and moves the original aside. The stand-in does the work for the command lines it understands and runs the original for anything else. So far:
  - FitGirl's XOR tool (Luigi Auriemma's Xor 0.2), in large buffers.
  - FitGirl's LZ4 1.9.4 tool at `-12`. Its independent 4 MB blocks are compressed on all cores with the same library calls (LZ4 1.10.0, whose level 12 writes the same bytes).
  - The x2n patcher, on memory-mapped files.
  - Cricket 19's fgpack and Far Cry 3's delzo. Copies of the original work on independent pieces of the input at once, and the pieces are joined.
  - FreeArc 0.67's console unarc, and FreeArc's UnarcDllExample (Batman: Arkham Asylum's fgpack.exe). arc-unpack's own engine does the extraction.
  - FitGirl's `run.exe`. When its lines touch separate files, it runs one line per CPU, largest inputs first.
  - hpatchz folder patches, which then skip re-reading unchanged files.

  `ARC_UNPACK_TOOL_VERIFY=1` runs the original as well and compares the outputs; `ARC_UNPACK_NO_TOOL_STANDINS=1` turns the stand-ins off.
- **RAR archives** some older repacks rebuild and then unpack (ISDone's `ISRarExtract`) go through the installer's own `Unrar.dll`, in a 32-bit helper like `unarc.dll`.
- **Codec settings** the script hands to ISDone (`PrecompInit`'s temp folder and memory) are written into the installer's `CLS.ini`, as ISDone does.
- **The installer's window**, progress bars and music are accepted and ignored.

The script runs under rules:

- It can only write and delete inside the game folder and its own temporary folder.
- The repack folder is read-only to it.
- It can only start programs from those folders, plus `cmd.exe`.
- It never starts the uninstaller. FitGirl's scripts run it to clean up after a failed step, and in a game folder made by the original installer that would remove the whole game.

## Optional parts

FitGirl's scripts extract every archive that is in the repack folder; the components only decide a few small files. arc-unpack decides per archive instead:

- **A part is an archive plus the steps after it,** up to the next repack archive: those steps process what it extracted. Leaving an archive out leaves its steps out too, including any file moves or deletes the script makes in the game folder meanwhile. Changes to the installer's own temporary files (codec settings) still happen, since later parts need them.
- **Unticked parts are left out.**
- **Untick the base game to add parts to an installed game.** The chosen folder must have this repack's game installed, by arc-unpack or by the original installer: every file on the repack's list must be there, and the game's own copy of the list must match (or, if `_Redist` was deleted, a few files are checked by MD5). Only the ticked parts' archives are needed; the main `.bin` files can be gone.
- **Adding a part** runs only that part's steps, adds its file list (`*.addon`) to the game's `_Redist\fitgirl.md5` the way the installer does, and checks the part's files against it. Game files a part replaces (a language pack, say) are moved to `_arc-unpack-backup\<part>` first.
- **Finish selected archives only (`--archives` / Only archives).** After a stop or a failed archive, pass the `.bin` names that still need work (comma-separated). Extracts into the game folder for other archives are skipped; extracts the script does into `{tmp}` (codec helpers such as `awc.exe` / `ttpf.exe` from a small tools archive) still run, or the selected archives can't decode. Early extraction (prefetch into a staging folder next to the game) is off for this mode: a selective retry must not stage a second full copy of a large `.bin` when free space is tight, and an elevated relaunch does not keep `ARC_UNPACK_NO_PREFETCH`. The disk-space estimate only counts bytes still missing under the target (files already present at full size need no extra room). Overlap-extract beside other steps also refuses every archive that lives in the repack folder, so filtering the prefetch list cannot accidentally start a skipped `.bin` as a side job.

From a terminal, list the parts to add without the base game's component: `arc-unpack install "<repack>" "<game folder>" --components bonus`.

To redo only failed archives into an existing game folder:

```powershell
arc-unpack install "<repack>" "<game folder>" --archives fg-03.bin,fg-04.bin --cache-dir S:\arc-unpack-cache
```

Preview what an installer will do without changing anything:

```text
> arc-unpack script "D:\Downloads\Some Repack"
Components (default install + downloaded optional parts):
  [x] text  Main game files
  [x] bonus  Bonus Content
Steps:
    1. run cmd.exe /C fnr.exe arc.ini fgrplc -1
    2. extract D:\Downloads\Some Repack\fg-optional-bonus-content.bin -> C:\Games\Game
    3. run cmd.exe /C x2.exe 01.fgpack 01.fgpack.x2&&del 01.fgpack.x2 (in C:\Games\Game)
   ...
```

If a script needs a function arc-unpack doesn't provide, the install stops with a message naming it. `--no-script` extracts the archives directly instead, with no post-processing.

## What makes it fast

- **Early extraction.** arc-unpack plans the whole script first. While the script works through one step, the repack archives it needs later are already being extracted, into a staging folder next to the game folder. When the script reaches them, the files are moved into place (a rename on the same drive), so the order of effects is the script's own. An archive waits only for steps that can change its codec settings: a FitGirl batch file is read first (with the lists it hands to the repack's `run.exe`), and one that only uses its own `work` folder and the game folder lets the archives after it extract while it runs. Off when `--archives` is set (see above), or with `ARC_UNPACK_NO_PREFETCH=1`.
- **Checking while writing.** Every file named in the repack's MD5 list is hashed as it's written. Files changed by a later step are re-checked from disk at the end. There's no second read of the whole game.
- **Checking the downloads while installing.** The `.bin` files are hashed against the repack's list while they're being decoded, not in a pass before. A damaged archive stops the install with its name.
- **A small plugin inside xtool.** xtool, the precompressor most repacks use, loads every plugin next to it. arc-unpack places a 10 KB one there ([`xtool-timer/`](../xtool-timer/src/lib.rs)) that registers no codecs and does two things inside xtool's own process:
  - **Shorter waits.** xtool coordinates its threads with `Sleep(1)`, which lasts about 15 ms at Windows' default timer resolution; the plugin requests 1 ms. On PCs that already run a 1 ms timer it makes no difference.
  - **A steady view of free memory.** xtool keeps the streams it has to repeat (deduplication) partly in memory, sized by the free memory it sees, and partly spilled. If free memory is low for a while and then rises during the decode, xtool reads the spilled streams back from the wrong place and silently restores the largest repeated files wrong (found on AI LIMIT, whose 13 largest files came out wrong when other archives were decoding at the same time). The plugin always shows xtool the same figures, with at most 1 GB free, so all of these streams go to its temporary file (in arc-unpack's cache folder) and come back right. Windows keeps that file in spare RAM and lets go of it when another program needs the room. (Up to v1.0.15 the plugin showed the free memory from when xtool started; xtool then had no limit, and could fill the RAM on very large games such as GTA V.) If the cache folder's drive has less free space than the PC has RAM, the figures from the start are still used. `ARC_UNPACK_XTOOL_LIVE_MEMORY=1` turns only this part off.

  Set `ARC_UNPACK_NO_XTOOL_TIMER=1` to leave the plugin out altogether.
- **xtool on several processes.** xtool restores its data in chunks of about 400 MB, one chunk at a time, and a chunk only ends when its slowest stream ends. When a few large images fill a chunk (PNGs rebuilt with preflate), most of its threads wait: on Factorio's main archive, xtool kept about 5 of 32 threads busy for 300 s. arc-unpack reads xtool's stream itself and gives each chunk to its own xtool process, several at once (as many as the CPU and free memory allow), then puts their output back in order. xtool still restores every byte, so the output is identical; that archive now takes 135 s. Streams in another layout, or whose chunks depend on each other (deduplicated streams), go to one xtool as before, and the log says why. `ARC_UNPACK_XTOOL_WORKERS=N` sets the number of processes (1 turns this off).
- **The 2018 XTool on several processes.** Older repacks (Mad Max, Dark Souls Remastered, Max Payne 3, Spintires, Rocksmith, Civ 6 and others) use an earlier XTool with its own stream layout. It restores one record at a time, and while a record's last streams finish it reads nothing, so the decoder before it waits. Its records don't depend on each other, so arc-unpack gives groups of whole records to several copies of it at once and puts their output back in order. pZLib v3, the same author's zlib restorer (Need for Speed: Most Wanted), works the same way and is split the same way.
- **Read-ahead for codecs that pause.** Some codecs read a whole batch, work on it and only then read on: ucrn (Unity textures), cls-pzlib and that XTool. arc-unpack keeps reading their input ahead into memory (up to an eighth of the free RAM), so the decoders before them keep working. The codec gets the same bytes in the same order. `ARC_UNPACK_READAHEAD=off` turns it off.
- **precomp on several processes.** Older repacks (PES 2017, Far Cry 3, CoD: Black Ops) restore precompressed data with precomp 0.4.3, one record after another on one core: PES 2017 waits 745 s on it. Each record of its stream restores on its own, so arc-unpack cuts the stream between records and gives the parts to several copies of the repack's own precomp.exe at once, then puts their output back in order. A part that doesn't come out at its expected size, and anything in the stream it doesn't recognise, goes through the repack's own precomp route as before. Newer repacks' `pref` (precomp 0.4.8 reading stdin, in Fran Bow, Hearts of Iron IV, Frontier Paladin, ATOM RPG, Civilization VI and others) is split the same way, each part through the repack's own `precomp.exe -ostdout -r stdin`; `ARC_UNPACK_NO_PREF_SPLIT=1` leaves those whole. `ARC_UNPACK_PRECOMP_WORKERS=N` sets the number of processes (1 turns both off).
- **Bink videos on several processes.** FitGirl's cls-zstd.dll, despite its name, recompresses Bink videos (Dark Souls Remastered, Far Cry 3, Left 4 Dead 2, Mad Max, Rocksmith 2014, Civ 6, Sleeping Dogs, Spintires). It restores one video at a time on about 1.4 cores: Rocksmith's videos take 113 s. Each video is a block of its own whose length can be read from its first few KB, and the DLL keeps nothing from one video to the next, so arc-unpack gives groups of whole videos to several copies of the repack's own DLL at once and puts their output back in order. From anything in the stream it doesn't recognise on, the rest goes to one copy as before. `ARC_UNPACK_BINK_WORKERS=N` sets the number of processes (1 turns this off).
- **Unreal Engine 3 LZO chunks on several processes.** FitGirl's cls-lzo1xl.dll (Batman: Arkham Asylum) stores UE3's .tfc and .upk files uncompressed and LZO-compresses them again during the install, one 128 KiB block after another on one core: Asylum's build steps spend 10 of their 11 minutes in it. Its stream starts with a table of records (chunks of blocks, and raw runs), and every block is compressed from fresh state, so arc-unpack cuts the table between records and gives each part, with its data, to a copy of the repack's own DLL; the outputs go back in order. A part must come out at the size its records say, and a stream it doesn't recognise goes to one copy as before. `ARC_UNPACK_LZO1XL_WORKERS=N` sets the number of processes (1 turns this off).
- **zstdrec inside arc-unpack.** Resident Evil 2 and Football Manager 2023 store their zstd data decompressed, and FitGirl's zstdrec compresses it again during the install, one group of records at a time with a pause after each, on about 6 cores. arc-unpack reads the same stream and calls the same function in the repack's own libzstd.dll for every record, on every core and several groups ahead, then writes the result in order. The zstd version decides the bytes, so it is always the repack's DLL. `ARC_UNPACK_NO_ZSTDREC=1` leaves it to zstdrec.exe.
- **xz inside arc-unpack.** Farming Simulator 17 and 22, PES 2017 and CoD: Black Ops pack some archives as xz streams (FitGirl's `lzma2` method), which the repack's installer decodes with a 32-bit 7-Zip 15.14 from 2015 on one core: Farming Simulator 22's 11.4 GB fg-03.bin keeps it busy for about 3 minutes. arc-unpack decodes the same stream itself, with the LZMA2 decoder of the LZMA SDK 25.01 and its 64-bit assembly loop, and reads the xz container by that 7-Zip's rules, so it decodes what that 7-Zip decodes, to the same bytes, and stops where it would stop. Only the repack's exact 7-Zip (lzma2.dll with its 7z.dll), run as the repack's arc.ini runs it, is replaced, and a stream with other filters in front of LZMA2 still goes to it. `ARC_UNPACK_NO_XZ=1` leaves them all to the 7-Zip.
- **bcm inside arc-unpack.** Batman: Arkham City, GTA IV, Prototype, Spider-Man: Shattered Dimensions and Stardew Valley pack some archives as `4x4:b64mb:bcm` or `4x4:b256mb:bcm`, and the repack's installer runs its 32-bit bcm.exe (BCM 1.25) on every block, with a temp file on each side: about 10 s per 64 MB block, most of it undoing the BWT one memory read after another. arc-unpack decodes those blocks itself with a port of BCM 1.25's decoder (MIT): the same model, the same checks and the same bytes, with the BWT undone along many stretches of its chain at once. Only the repack's exact bcm.exe, run as its arc.ini runs it, is replaced; the output is passed on once the stream's CRC matches, and a block that fails here (or is over 512 MB) goes to bcm.exe as before. `ARC_UNPACK_NO_BCM=1` leaves them all to bcm.exe.
- **Every codec stage at once.** A chain like `xtool + precomp + srep + lolz` runs as four concurrent processes connected by large pipes, instead of one after another.
- **Memory-aware scheduling.** Jobs are classed by codec: the lolz family and large srep blocks are memory-heavy, the rest are light and run alongside. The largest archive gets its slot first, because it decides when the install ends. A second heavy job only starts while plenty of RAM is free, and the limit is machine-wide, so two runs at once can't exhaust RAM or corrupt each other.
- **A RAM limit you set.** FitGirl's installers have a "limit RAM usage to 2 GB" switch that lowers the decoders' memory settings. arc-unpack has the same switch with a number: **Limit RAM to** in the window, `--memory-limit <GB>` in a terminal. The lolz decoders are told to use at most half of it, srep and fogg a quarter and xtool's deduplication a fifth; below 8 GB xtool also gets fewer threads. One memory-hungry decoder runs at a time, and arc-unpack's own buffers shrink. It's slower, and it's a target, not a hard cap: data packed with a large dictionary still needs that dictionary.
- **More audio blocks at once.** fogg, the Ogg Vorbis recompressor of Paradox and other repacks, decodes as many blocks at once as fit in its `-m` memory setting, and FitGirl's `-m2g` holds it to about ten. Without a RAM limit, arc-unpack raises it to a quarter of the free RAM (at most 8 GB). The setting only decides how many blocks are in flight; they are written in order, so the output doesn't change.
- **A safe setting for old decoders.** Four lolz decoders of 2017-2019 repacks (magic and magicl, lolly, lollypop, lollypop2) keep only 16 decode-thread slots: given 17 threads or more, they never start, use no CPU and wait forever. They default to 75% of the CPU threads, so on PCs with 23 or more the repack's own installer can hang (A Way Out on a 32-thread PC). arc-unpack always gives them at most 16 threads in the installer's CLS.ini. Their thread count doesn't change what they decode, and the newer magic2 and magic2l cap themselves.
- **Fast output.** A pool of writer threads creates, preallocates and timestamps files while decoding continues.
- **Never throttled.** Codec processes are opted out of Windows EcoQoS, so they aren't parked on efficiency cores.

The engine for one archive job:

```
                      ┌────────────── one job ───────────────┐
 archive ─► reader ─► │ codec N ─► … ─► codec 2 ─► codec 1   │─► splitter ─► writer pool ─► files
            (4 MiB)   │ (process / thread per stage, pipes)  │   (by size)   (N threads, CRC, MD5)
                      └──────────────────────────────────────┘
```

| Codec kind | Source | How it runs |
|---|---|---|
| External program | `arc.ini` / `[methods.x] cmd = …` | Child process, piped or through temp files |
| CLS DLL | `cls-<name>.dll` | `cls-host-x86/x64`, matched to the DLL's architecture |
| Built-in | `storing`, `lzma`; FitGirl's `lzma2` (xz, in place of the repack's 7-Zip 15.14) and `bcm` (in place of its bcm.exe 1.25) | In-process thread |
| FreeArc `4x4` | built in | Its blocks decoded several at a time through the inner method (`4x4:b16mb:mpz`, `4x4:b128mb:mpzz`) |
| Other FreeArc built-ins (`delta`, `dispack`, `tor`, …) | `unarc.dll` | Whole archive via `unarc-host-x86`, in its own working folder |

## Runtimes

FitGirl's installers don't contain most runtimes. For each runtime component (`vc_2022_x64`, `dotnet48`, `physx`, ...), the setup wizard downloads the official installer (Inno Download Plugin, `IdpAddFileComp(url, file, component)`), and the Finish page offers to run it. DirectX's web installer comes inside setup.exe.

arc-unpack reads the same information: the runtime components a default install includes, the links the script registers, and the installers setup.exe carries. It checks whether this PC has each runtime (Visual C++ and .NET by their registry keys, DirectX and PhysX by their system DLLs). Only the missing ones are offered: in the window, a checkbox ticked by default (as FitGirl's installer ticks them); on the command line, only with `--runtimes`:

- **The file:** taken from setup.exe if it's there, otherwise downloaded with Windows' `curl.exe` from the link the script registers.
- **The check:** it runs only with a valid signature from Microsoft (NVIDIA for PhysX).
- **The install:** silent, after the game, one runtime at a time. "Already installed" and "restart needed" count as success.

`arc-unpack runtimes "<repack>"` lists them for a repack (only setup.exe is needed); `--install` installs the missing ones.

## Uninstaller

Every install gets `uninstall.exe` and its list `uninstall.dat` in the game folder, and an entry in Windows' list of installed apps (Settings > Apps; for all users when installed as administrator). arc-unpack's own uninstaller is used rather than the repack's `unins000.exe`, which needs a log in its exact Inno Setup build's format and runs the repack's script and DLLs.

- **What it removes:** the files and folders the install added. The game folder is listed before installing (kept until an install into it succeeds, so a retry after a stopped one still counts what that left) and again afterwards; the difference is the list. The shortcuts made, and Start menu folders made for them, are listed too.
- **What it keeps:** files that were in the folder before, and files the game makes later (saves, settings). Folders go once they are empty; the last dialog says what's left and offers to open the folder.
- **How it runs:** it copies itself to the temporary folder and runs from there, so the copy in the game folder can be removed too, and asks for administrator rights only if the entry or shortcuts are for all users. `/S` uninstalls without asking (as `QuietUninstallString`).
- **Adding parts** to a game it installed extends its list; a game installed by FitGirl's own installer keeps that installer's uninstaller.
- **Runtimes** (DirectX, Visual C++) are never removed: other programs may use them.

## Safety

- **unarc.dll only where needed.** FreeArc's old unarc.dll handles archives that need its built-in codecs. On Cities: Skylines' bonus content it corrupted a PDF in more than half the runs, even alone, while arc-unpack's own engine decoded the same block correctly every time; that archive only went to unarc.dll for its `4x4` block, which arc-unpack now decodes itself. Each unarc.dll job runs in its own working folder (hard links to the codec folder), because some codecs keep fixed-name temp files where they run.
- **Untrusted archive paths.** `..`, absolute paths, drive letters, alternate data streams and device names are refused.
- **No orphans.** Every codec process lives in a kill-on-exit job object.
- **No stuck dialogs.** Codec error dialogs are closed automatically and their text is reported.
- **No silent hangs.** A stall watchdog stops hung codecs.
- **Honest checksums.** Repacks that use a modified FreeArc checksum are detected. Their files are verified against the repack's MD5 list instead of producing false CRC errors.

## Command line

```powershell
arc-unpack install  <repack> <target>        # one-step install (asks for admin rights; --dry-run to preview)
arc-unpack script   <repack>                 # what the installer's script would do (changes nothing)
arc-unpack script   <repack> --disasm CurStepChanged   # its bytecode, for the curious
arc-unpack runtimes <repack> [--install]     # runtimes the game needs, and whether this PC has them
arc-unpack list     data-01.bin --files      # blocks, codec chains, sizes, files
arc-unpack extract-setup setup.exe -o tools  # unpack an Inno Setup 5.5 installer's files (never runs it)
arc-unpack import-arcini tools\tmp\arc.ini -o codecs.toml
arc-unpack check    *.bin -c codecs.toml     # does every method have a decoder?
arc-unpack test     *.bin -c codecs.toml     # decode and verify, write nothing
arc-unpack extract  *.bin -c codecs.toml -o D:\Games\Title
```

To measure a single codec: run `test`, `extract` or `install` with `--tee-dir <folder>`, which saves every codec's input there (and the built-in LZMA's; `ARC_UNPACK_TEE_ONLY=<text>` saves only the codecs whose method contains the text), then `arc-unpack replay -c codecs.toml -m <method> <saved input>` runs that codec alone through the same engine and prints its time and the output's MD5. A built-in LZMA that is the first method of a block's chain (or of a 4x4 block's) is told its decoded size in an install and stops there; its saved input is named `...-size<bytes>.in`, and `--size <bytes>` (that exact number) makes replay stop there too and check the output's size. Without `--size`, LZMA reads up to the stream's end marker, as an LZMA later in a chain does in an install (its saved name has no size). The logs show each codec's CPU time, including the programs it starts (a CLS proxy's decoder, unarc.dll's external codecs). A development build (built with cargo, without the helpers inside) also takes the folder from `ARC_UNPACK_TEE_DIR=<folder>`, and `ARC_UNPACK_TEE_XTOOL=<file>` saves xtool's input alone; a release build doesn't read either from the environment: it runs as administrator, and any program of the user's can set the user's variables.

| Flag | Meaning |
|---|---|
| `--components a,b` | `install`: components to install (default: the installer's defaults plus downloaded optional parts). Optional parts left out aren't installed; without the base game's component, the parts are added to the game already in the target folder. |
| `--archives a.bin,b.bin` | `install`: only extract these archives by file name (see *Finish selected archives only*). Other game extracts are skipped; temp/codec archives the script needs still unpack. Prefetch is off. Passed through when relaunching elevated. |
| `--cache-dir FOLDER` | `install`: where prepared codecs, script temps and progress markers go (default `%LOCALAPPDATA%\arc-unpack`). Use a drive with free space if C: is tight. In the window: **Cache folder**. |
| `--no-verify` | `install`: skip the MD5 check of the downloaded archives. |
| `--no-script` | `install`: don't run the installer's script; extract every archive into the target. |
| `--runtimes` | `install`: afterwards, install the runtimes the game needs that this PC is missing (downloads them; see Runtimes). |
| `--shortcuts` | `install`: create the installer's desktop shortcut and Start menu entry. |
| `--no-uninstaller` | `install`: don't add an uninstaller (see Uninstaller). |
| `-j, --jobs N` | Jobs at once. Light jobs fill in around heavy ones. |
| `--heavy-jobs N` | Memory-heavy jobs at once, machine-wide (default 2). The first always runs; the others start only while at least a quarter of RAM (and 8 GB) is free. |
| `--memory-limit GB` | `install`: keep RAM use to about this much (see *A RAM limit you set*). One memory-heavy job at a time. Slower. |
| `--writers N` | File writer threads per job. |
| `--stall-timeout S` | Stop a job after S seconds without progress (default 600, 0 = never). |
| `--overwrite`, `--skip-missing`, `--no-tune` | Replace existing files / extract what's decodable / leave priorities alone. |

## Codec configuration

`install` reads the codec setup from the installer itself. To write one by hand for `extract`/`test`:

```toml
codec_dir = 'C:\setup-tools\tmp'
unarc     = 'unarc.dll'            # whole-archive fallback for FreeArc built-ins

[methods.srep]                     # external program, piped
cmd = 'srep64.exe -d {options}- -'
header = false                     # arc.ini "header" flag byte

[methods.rzwb]                     # external program, temp files
cmd = 'rzw d {input} {output} 1023 1023'
header = false

[methods.magic2]                   # CLS DLL under another name
cls = 'cls-lolz_x64.dll'
```

Placeholders follow FreeArc's: `{options}`, `{X option Y}`, `{params}`, `{input}`, `{output}`, `{codec_dir}`. A `cls-<name>.dll` in `codec_dir` is used automatically. See [`codecs.example.toml`](../codecs.example.toml).

## Project layout

```
src/pascal.rs          Pascal Script (IFPS) bytecode interpreter
src/setup_script.rs    the Inno Setup / ISDone functions an install script calls; plan, components, shortcuts
src/inno.rs            read-only Inno Setup 5.5 Unicode reader (files, components, icons, compiled code)
src/install.rs         one-step install: script run, early extraction, MD5 checks
src/runtimes.rs        runtimes a game needs (DirectX, Visual C++, ...): detection, download, install
src/uninstall.rs       the uninstaller's list, the Settings > Apps entry, the removal
src/format.rs          FreeArc container: footer, control blocks, directory, varints
src/extract.rs         scheduling, splitting, writer pool, watchdog, path safety
src/stage.rs           stage runners: built-ins, external programs, CLS hosts
src/xtsplit.rs         xtool's stream cut into chunks for several xtool processes
src/memlimit.rs        the RAM limit: the decoders' memory settings scaled to it
src/config.rs          codecs.toml, method resolution, FreeArc option templates
src/guard.rs           job objects, dialog handling, cross-process locks, elevation, RAM checks
xtool-timer/           the xtool timer plugin (its own tiny crate)
src/events.rs          progress events (terminal and window are listeners)
src/bin/arc-unpack-gui.rs   the window (egui)
src/bin/arc-unpack-uninstall.rs   the uninstaller put in every game folder
src/bin/cls-host.rs    CLS DLL host (x86 + x64)
src/bin/unarc-host.rs  unarc.dll host (x86)
tests/synthetic.rs     builds FreeArc archives byte by byte and runs the real binary
bench/bench.ps1        the decode-engine benchmark
bench/compare.ps1      a full install against the repack's own installer, file by file and timed
bench/golden.ps1       every archive of the repacks on disk decoded and CRC-checked (no install, no admin)
```
