# Security

## Supported versions

Only the latest release on the [Releases page](https://github.com/JoeyKhd/arc-unpacker/releases) gets security fixes. Older releases don't: update to the latest.

## Reporting a vulnerability

Report it privately through GitHub: the repository's **Security** tab → **Report a vulnerability** ([direct link](https://github.com/JoeyKhd/arc-unpacker/security/advisories/new)). Please don't open a public issue for it. There is no email address for reports.

Include:

- the arc-unpack version, and whether you used the window or the command line;
- what an attacker controls (a repack folder, an archive, a file in a folder arc-unpack uses) and what they gain;
- the steps to reproduce it, best with a small archive or folder made for the purpose (no real repacks, and no download links to them);
- what arc-unpack should have done instead.

Reports are handled as time allows. There is no fixed response time.

## What arc-unpack trusts, by design

arc-unpack does what a repack's own installer does, with the same rights:

- **It runs as administrator,** as repack installers do: the repack's codecs need it. The window asks for it at start, and `arc-unpack install` asks too (unless `--no-elevate` or `--dry-run`).
- **It runs the repack's own code:** its codecs (FreeArc's `unarc.dll`, the `cls-*.dll` codecs, the programs its `arc.ini` names) and the programs and `cmd.exe` lines its install script starts. They run with administrator rights and without a sandbox.
- **It starts some of Windows' own programs:** `cmd.exe`, `powershell.exe` (to make shortcuts and check runtime installers' signatures), `curl.exe` (to download runtimes that setup.exe only links to), `msiexec.exe` (the PhysX installer) and `explorer.exe` (**Open game folder**), each by its full path in the folder Windows names (System32, or the Windows folder for `explorer.exe`), never by its bare name (which is looked for next to arc-unpack first) or from the environment (`ComSpec`, `SystemRoot`). `cmd.exe` starts with `/D`, so it doesn't first run the AutoRun commands the user's registry can name; a `cmd.exe` that the repack's own programs or batch files start themselves is theirs. Every program arc-unpack starts gets `ComSpec` naming Windows' `cmd.exe` (as Windows sets it), not one set in the user's environment: `cmd.exe` starts the program `ComSpec` names for a pipe or a `FOR /F` command, and so do the C runtime's `system()` and `_popen()` in a repack's tools. `powershell.exe` gets nothing of the user's environment it could take code from: only System32's folders on its `PATH`, only Windows' own modules on its `PSModulePath` (none from the user's Documents folder), no .NET profiler settings. `curl.exe` reads no config file (`-q`), so a `.curlrc` in the user's folders can't add downloads or name where they go. A runtime installer runs only with a valid signature from Microsoft (NVIDIA for PhysX).
- **It writes outside the game folder:** in `%LOCALAPPDATA%\arc-unpack` (or the folder `--cache-dir` names), which holds the codec cache, its helpers and each install's temporary folder; in `%TEMP%`, files and folders whose names start with `arc-unpack-` or `arcunp-` (for example the installer's `{tmp}` files, kept there for the next look at the same setup.exe's script, and the uninstaller's copy of itself); the shortcuts; and the Settings → Apps entry in the registry.

So a malicious repack can do anything its own installer could. That is not a vulnerability in arc-unpack: only install repacks you trust.

The install script's own calls are limited (it may write and delete only in the game folder and its temporary folder, start programs only from those folders, the repack folder and `cmd.exe`, and never the uninstaller), but the programs it starts are not.

## In scope

Problems in arc-unpack's own code. For example:

- **Writing or deleting outside these places:** the game folder, the staging folder next to it (`<game folder>.arc-unpack-staging`), `%LOCALAPPDATA%\arc-unpack` (or `--cache-dir`) and its own `arc-unpack-*` and `arcunp-*` files and folders in `%TEMP%`, apart from the shortcuts and the Settings → Apps entry it makes and the folder a `--tee-dir` on its command line names (a release build takes no such folder from the environment).
- **Starting other programs** than the repack's own, arc-unpack's own programs and helpers, the Windows programs above and signed runtime installers.
- **Path handling:** archive paths that get past its checks (it refuses `..`, absolute paths, drive letters, alternate data streams and device names), or install-script calls that get past the limits above.
- **The uninstaller** (`uninstall.exe` and its list `uninstall.dat` in the game folder): removing anything the install didn't add, or anything outside the game folder other than the shortcuts and Start menu folders it made.
- **Its own helper programs:** `cls-host` (runs `cls-*.dll` codecs), `unarc-host` (runs `unarc.dll`), `arc-unpack-tool` (the stand-in for repack tools it knows exactly) and the xtool plugin `zz-arc-unpack-timer.dll`. Release builds run only the copies they carry, unpacked into `%LOCALAPPDATA%\arc-unpack\helpers`, never one next to the program or in the folder `ARC_UNPACK_HOST_DIR` names (development builds, which carry none, use those). That copy is used only when it is byte for byte the one inside the program and alone in its folder, and it is held open until arc-unpack exits, so it can't be written, renamed or deleted meanwhile, and started by its real path (through no junction or link). The helpers load the DLLs they import from System32 only, and the codec DLLs they load take the DLLs they import from System32 or the codec's own folder, never the helper's (what a codec loads itself as it runs is the codec's). The stand-in for FreeArc's unarc has the extraction done by the arc-unpack program the install runs in (`arc-unpack.exe` or `arc-unpack-gui.exe`), never by one found next to it or named in the environment.
- **The codec cache** in `%LOCALAPPDATA%\arc-unpack\codecs`, where the files of a repack's setup.exe are unpacked and reused for the next install of the same setup.exe. Each install checks it against setup.exe first (every file's size and SHA-1, no other files but arc-unpack's xtool plugin, no links, also on the way to it) and unpacks it again if it differs, into folders made anew (it stops when what was there can't be deleted, or when a folder on the way can't be checked for a link); a change made there while the install runs is not checked.
- **Each install's temporary folder** in `%LOCALAPPDATA%\arc-unpack\run`, where the installer's `{tmp}` files are unpacked for its script: made anew for every install, through no link, and the install stops when what an earlier one left can't be deleted.
- **Runtimes:** a runtime installer that runs without a valid signature from Microsoft (NVIDIA for PhysX).

## Out of scope

- What a repack's own codecs, tools and install script do (see above).
- Bugs in FreeArc's, FitGirl's or other repackers' programs: report those to their authors.
