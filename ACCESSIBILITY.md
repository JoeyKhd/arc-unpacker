# Accessibility

What arc-unpack does for accessibility, what it doesn't, and how to report a barrier. This page comes from reading the code. Nothing here was tried with a screen reader or other assistive technology, so anything that depends on one says "not tested". arc-unpack doesn't claim to meet any accessibility standard.

## Where it runs

Windows 10 and Windows 11, 64-bit. There are two ways to use it: the window (`arc-unpack-gui.exe`) and the command line (`arc-unpack.exe`). The uninstaller every install gets (`uninstall.exe`) uses Windows' own task dialogs.

## The window

The window is drawn by [egui](https://github.com/emilk/egui) (through eframe 0.37), not built from Windows' standard controls. That decides most of what follows.

- **Screen readers.** eframe's AccessKit support is built in (its `accesskit` feature, in `Cargo.toml`). It describes the window's buttons, checkboxes, radio buttons, text fields and text to Windows UI Automation, which screen readers such as Narrator and NVDA use. The hints some controls show when the mouse rests on them are passed on as their description, except one (see below). Not tested with a screen reader.
- **Keyboard.** Tab and Shift+Tab move between controls; Space or Enter presses the focused button or ticks the focused checkbox (egui's defaults). Folder paths can be typed into the **Repack** and **Install to** fields. The **Limit RAM to** number takes a typed value (see below for the arrow keys). There is no shortcut key for **Install**. The order Tab takes through the controls is not tested.
- **Copy and paste.** Ctrl+C, Ctrl+X and Ctrl+V use Windows' clipboard (eframe's `clipboard` feature, in `Cargo.toml`): a path copied in Explorer can be pasted into a folder field (the quotes Explorer's **Copy as path** adds are dropped), and the window's text (messages, errors, the **Log**) can be selected by dragging the mouse over it and copied with Ctrl+C. Dragging selects only what is in view: **Copy log**, at the top of the **Log**, copies all of it.
- **Size.** The window follows Windows' display scale (Settings → System → Display → Scale) on each monitor. Ctrl + Plus and Ctrl + Minus make everything larger or smaller, and Ctrl + 0 goes back (egui's defaults). The window doesn't keep that size for the next start.
- **No drag-and-drop needed.** **Browse…** next to each folder field opens Windows' own folder picker. Clicking the drop area opens it too.

## The command line

The command line runs the same installs as the window:

```powershell
arc-unpack script "<repack folder>"                    # the parts and the steps, as plain text (changes nothing)
arc-unpack install "<repack folder>" "<game folder>"   # install (asks for administrator rights)
```

`install` takes the window's choices as flags: `--components a,b` (the parts, by the names `script` lists; without the base game's, they are added to the game already in the folder), `--memory-limit <GB>` (**Limit RAM to**), `--no-verify` (**Skip archive check**), `--runtimes` (**Install missing runtimes**) and `--shortcuts` (the desktop shortcut and Start menu entry). `arc-unpack install --help` lists its flags; [How it works](docs/HOW-IT-WORKS.md#command-line) explains the main ones.

In a terminal it draws progress bars that redraw in place. When its error output (stderr, where the bars and messages go) isn't a terminal, redirected to a file for example, it prints its messages as plain lines instead. Started from a terminal without administrator rights, `install` runs in a new window of its own, which waits for Enter at the end.

## Known limitations

- **Contrast themes and light mode aren't followed.** The window always uses its own dark colours (light text on near-black, with a green accent). Windows' contrast themes don't change them.
- **Windows' text size setting isn't followed** (Settings → Accessibility → Text size): the window's text sizes are fixed. The display scale, or Ctrl + Plus, makes it larger.
- **The contrast of the dimmer grey text** (hints, the CPU and RAM line, finished steps) hasn't been measured.
- **Colour-only cues.** In the **Log**, warnings (amber) and errors (red) differ from other lines only by colour; the command line, and the text **Copy log** copies, start them with `warning:` and `error:`. Status lines start with a coloured dot, but their text says the same thing.
- **The drop area** shown before a repack is chosen is drawn as a picture, with its text painted on. A screen reader may find it without a name: use **Browse…** next to **Repack** instead. Not tested.
- **The two folder fields** aren't linked to their labels (**Repack**, **Install to**) in the code, so a screen reader may read them by their hint text instead. Not tested.
- **The arrow keys don't change Limit RAM to.** Up and Down, and a screen reader's increase and decrease, leave the number as it is: it steps by 0.1 and rounds back to the same whole number. Type the number instead.
- **Why a part is greyed out** ("Not downloaded: …") shows only when the mouse rests on it. It isn't passed on to screen readers.
- **The progress bar is drawn**, not a standard progress control. The line under it (percent, speed, time elapsed and time left) is text. Whether a screen reader announces its changes is not tested.
- **Animations** (the spinner while working, and the **Log** and **Details** sections sliding open) don't follow Windows' animation effects setting.
- **Administrator rights.** The window runs as administrator, as repack installers do. NVDA's user guide says a portable or temporary copy of NVDA can't read programs that run as administrator, nor the User Account Control prompt Windows shows before the window opens. It names these limits only for those copies, not for an installed NVDA.

## Reporting a barrier

Open an issue with the [Accessibility barrier form](https://github.com/JoeyKhd/arc-unpacker/issues/new?template=accessibility.yml). It gets the `accessibility` label. Say what you were trying to do, what stopped you, and what you use (a screen reader, a magnifier, the keyboard only, the display scale, a contrast theme). Only the first field and the checkbox are required. Please don't post download links to repacks or game files.
