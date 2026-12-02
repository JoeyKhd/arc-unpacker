//! arc-unpack window: pick (or drop) a repack folder, choose what to install, press Install.
//! Launch it by double-clicking, or drop the repack folder onto the .exe.
#![windows_subsystem = "windows"]

use arc_unpack::events::{Event, Level, Sink};
use arc_unpack::extract::human;
use arc_unpack::inno::Setup;
use arc_unpack::install::{self, InstallOptions, InstallReport, Scan};
use arc_unpack::pascal::Script;
use arc_unpack::setup_script::{self as ss, Choice};
use crossbeam_channel::{Receiver, unbounded};
use eframe::egui::{self, Color32, RichText};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// White on black with one accent (docs/logo.svg).
const BG: Color32 = Color32::from_rgb(10, 10, 10);
const SURFACE: Color32 = Color32::from_rgb(20, 20, 22);
const BORDER: Color32 = Color32::from_rgb(39, 39, 42);
const BORDER_STRONG: Color32 = Color32::from_rgb(63, 63, 70);
const TEXT: Color32 = Color32::from_rgb(228, 228, 231);
const MUTED: Color32 = Color32::from_rgb(161, 161, 170);
const ACCENT: Color32 = Color32::from_rgb(34, 197, 94);
const OK: Color32 = Color32::from_rgb(74, 222, 128);
const BAD: Color32 = Color32::from_rgb(248, 113, 113);
const WARN: Color32 = Color32::from_rgb(251, 191, 36);

/// The mark, 128 x 128 RGBA (made from docs/logo.svg).
const LOGO: &[u8] = include_bytes!("../../assets/icon-128.rgba");

fn semibold() -> egui::FontFamily {
    egui::FontFamily::Name("semibold".into())
}

/// Semibold text of a given size (headings, the primary button).
fn sb(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(egui::FontId::new(size, semibold()))
}

/// Fonts and colours. Segoe UI comes from this PC's Windows folder; without it egui's own
/// font is used.
fn apply_theme(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = arc_unpack::sysdirs::windows().join("Fonts");
    if let Ok(bytes) = std::fs::read(dir.join("segoeui.ttf")) {
        fonts.font_data.insert("segoe".into(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    let mut bold: Vec<String> = Vec::new();
    if let Ok(bytes) = std::fs::read(dir.join("seguisb.ttf")) {
        fonts.font_data.insert("segoe-semibold".into(), Arc::new(egui::FontData::from_owned(bytes)));
        bold.push("segoe-semibold".into());
    }
    bold.extend(fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(semibold(), bold);
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        use egui::{FontFamily::Proportional, FontId, Stroke, TextStyle};
        style.text_styles.insert(TextStyle::Body, FontId::new(15.0, Proportional));
        style.text_styles.insert(TextStyle::Button, FontId::new(15.0, Proportional));
        style.text_styles.insert(TextStyle::Small, FontId::new(12.5, Proportional));
        style.text_styles.insert(TextStyle::Heading, FontId::new(22.0, semibold()));
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(14.0, 7.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.icon_width = 18.0;
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = BG;
        v.extreme_bg_color = SURFACE;
        v.faint_bg_color = SURFACE;
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = Color32::from_rgb(22, 101, 52);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        let radius = egui::CornerRadius::same(8);
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.corner_radius = radius;
        for (state, fill, border) in [
            (&mut w.inactive, Color32::from_rgb(32, 32, 36), BORDER),
            (&mut w.hovered, Color32::from_rgb(44, 44, 48), BORDER_STRONG),
            (&mut w.active, Color32::from_rgb(56, 56, 62), BORDER_STRONG),
            (&mut w.open, Color32::from_rgb(44, 44, 48), BORDER_STRONG),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, border);
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.corner_radius = radius;
            state.expansion = 0.0;
        }
    });
}

/// A status line: a small dot in `color`, then the text (red when it's an error, dimmed when
/// the line is being re-checked).
fn status(ui: &mut egui::Ui, color: Color32, text: impl Into<String>) {
    ui.horizontal_wrapped(|ui| {
        let h = ui.text_style_height(&egui::TextStyle::Body);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, h), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        let ink = if color == BAD {
            BAD
        } else if color == ui.visuals().weak_text_color() {
            color
        } else {
            ui.visuals().text_color()
        };
        ui.label(RichText::new(text).color(ink));
    });
}

/// A rounded progress bar.
fn bar(ui: &mut egui::Ui, fraction: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
    let r = height / 2.0;
    ui.painter().rect_filled(rect, r, BORDER);
    let mut fill = rect;
    fill.set_width((rect.width() * fraction.clamp(0.0, 1.0)).max(height));
    ui.painter().rect_filled(fill, r, ACCENT);
}

/// A tick box (or, for a pick-one group, a round one) with its label: solid green with a dark
/// mark when on, as the Install button. Returns the response; the caller flips the value when
/// it's clicked.
struct Tick<'a> {
    on: bool,
    label: &'a str,
    radio: bool,
}

impl egui::Widget for Tick<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        use egui::{Rect, Stroke, pos2, vec2};
        let box_size = 17.0;
        let gap = 10.0;
        let galley = egui::WidgetText::from(self.label).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
        let size = vec2(box_size + gap + galley.size().x, 26.0f32.max(galley.size().y));
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let kind = if self.radio { egui::Role::RadioButton } else { egui::Role::CheckBox };
        response.widget_info(|| egui::WidgetInfo::selected(kind, ui.is_enabled(), self.on, self.label));
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let enabled = ui.is_enabled();
        let dim = |c: Color32| if enabled { c } else { c.gamma_multiply(0.4) };
        let b = Rect::from_center_size(pos2(rect.left() + box_size / 2.0, rect.center().y), vec2(box_size, box_size));
        let p = ui.painter();
        let radius = if self.radio { box_size / 2.0 } else { 4.0 };
        if self.on {
            p.rect_filled(b, radius, dim(ACCENT));
        } else {
            let edge = if response.hovered() && enabled { MUTED } else { BORDER_STRONG };
            p.rect(b, radius, Color32::from_rgb(24, 24, 27), Stroke::new(1.5, dim(edge)), egui::StrokeKind::Inside);
        }
        if self.on {
            let ink = Color32::from_rgb(5, 24, 12);
            if self.radio {
                p.circle_filled(b.center(), 3.5, ink);
            } else {
                let at = |x: f32, y: f32| b.min + vec2(x, y) * (box_size / 18.0);
                p.line(vec![at(4.5, 9.5), at(7.5, 12.5), at(13.5, 6.0)], Stroke::new(2.2, ink));
            }
        }
        if response.has_focus() {
            p.rect_stroke(b.expand(3.0), radius + 3.0, Stroke::new(1.5, ACCENT), egui::StrokeKind::Outside);
        }
        let text = if enabled { TEXT } else { ui.visuals().weak_text_color() };
        p.galley(pos2(b.right() + gap, rect.center().y - galley.size().y / 2.0), galley, text);
        response
    }
}

/// A tick box for `value`, flipped when clicked (`changed()` says so).
fn tick_box(ui: &mut egui::Ui, value: &mut bool, label: &str) -> egui::Response {
    let mut r = ui.add(Tick { on: *value, label, radio: false });
    if r.clicked() {
        *value = !*value;
        r.mark_changed();
    }
    r
}

/// A bordered group for one section of the window.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(egui::Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The drop area shown until a repack is picked, in the logo's style (as docs/drop.svg): its three
/// streams, white, green and white, trail a folder that the pointer carries in. While a folder is
/// dragged over the window, the area turns green and the folder settles. (Run as administrator,
/// the window only hears of the drop itself, not the drag before it, so then nothing lights up.)
fn drop_zone(ui: &mut egui::Ui, active: bool) -> egui::Response {
    use egui::epaint::RectShape;
    use egui::{CornerRadius, Rect, Shape, Stroke, pos2, vec2};
    let ctx = ui.ctx().clone();
    let t = ctx.animate_bool_with_time(egui::Id::unique("drop-zone-active"), active, 0.2);
    // The art is drawn in the units of docs/drop.svg (x 180..640, y 120..350), at this scale;
    // below it, two lines of text.
    let s = 0.55;
    let (pad, text_h) = (30.0, 16.0 + 29.0 + 20.0);
    let (zone, response) = ui.allocate_exact_size(vec2(ui.available_width(), pad + 230.0 * s + text_h + pad), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    // Clicking it opens the folder picker: a lighter border says so on hover.
    let border = if response.hovered() && !active { MUTED.gamma_multiply(0.7) } else { BORDER_STRONG };
    let painter = ui.painter_at(zone);
    painter.rect(
        zone,
        12u8,
        Color32::TRANSPARENT.lerp_to_gamma(ACCENT.gamma_multiply(0.08), t),
        Stroke::new(1.0 + t, border.lerp_to_gamma(ACCENT, t)),
        egui::StrokeKind::Inside,
    );

    let origin = pos2(zone.center().x - (640.0 - 180.0) * s / 2.0, zone.top() + pad);
    let at = |x: f32, y: f32| origin + vec2((x - 180.0) * s, (y - 120.0) * s);

    // The streams: fading in from the left, as long as the logo's (green longest, then white,
    // white), ending under the folder.
    let ramp_id = egui::Id::unique("drop-zone-ramp");
    let ramp = ctx.data(|d| d.get_temp::<egui::TextureHandle>(ramp_id)).unwrap_or_else(|| {
        let pixels = (0..64).map(|i| Color32::from_white_alpha((i * 255 / 63) as u8)).collect();
        let texture = ctx.load_texture("drop-zone-ramp", egui::ColorImage::new([64, 1], pixels), egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(ramp_id, texture.clone()));
        texture
    });
    let up = vec2(2.0, -1.0).normalized();
    let white = Color32::WHITE.gamma_multiply(0.3);
    for (y, len, color) in [(180.0, 230.0, white), (215.0, 280.0, ACCENT.gamma_multiply(0.95)), (250.0, 170.0, white)] {
        let center = at(470.0, y) - up * (len * s / 2.0);
        let stream = RectShape::filled(Rect::from_center_size(center, vec2(len * s, 16.0 * s)), 0u8, color)
            .with_texture(ramp.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)))
            .with_angle(up.angle());
        painter.add(stream);
    }

    // The folder, tilted on its way in; it straightens and settles while a drop is coming.
    let shift = vec2(4.0, 12.0) * (t * s);
    let tilt = (-8.0f32).to_radians() * (1.0 - t);
    let pivot = at(540.0, 200.0) + shift;
    let r = |v: f32| (v * s).round() as u8;
    let part = |x0: f32, y0: f32, x1: f32, y1: f32, corners: CornerRadius, fill: Color32| {
        RectShape::filled(Rect::from_min_max(at(x0, y0) + shift, at(x1, y1) + shift), corners, fill).with_angle_and_pivot(tilt, pivot)
    };
    painter.add(part(460.0, 138.0, 530.0, 168.0, CornerRadius { nw: r(14.0), ne: r(8.0), sw: 0, se: 0 }, MUTED));
    painter.add(part(460.0, 154.0, 620.0, 262.0, CornerRadius::same(r(14.0)), MUTED));
    painter.add(part(460.0, 170.0, 620.0, 262.0, CornerRadius { nw: r(12.0), ne: r(12.0), sw: r(14.0), se: r(14.0) }, Color32::WHITE));

    // The pointer carrying it: filled as triangles (its outline isn't convex), then outlined.
    let tip = at(598.0, 224.0) + shift;
    let outline: Vec<egui::Pos2> =
        [(0.0, 0.0), (0.0, 40.0), (10.0, 31.0), (18.0, 48.0), (26.0, 44.0), (18.0, 28.0), (32.0, 28.0)].iter().map(|&(x, y)| tip + vec2(x, y) * s).collect();
    let mut mesh = egui::Mesh::default();
    for &p in &outline {
        mesh.colored_vertex(p, Color32::WHITE);
    }
    for [a, b, c] in [[0, 1, 2], [0, 2, 5], [0, 5, 6], [2, 3, 4], [2, 4, 5]] {
        mesh.add_triangle(a, b, c);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::closed_line(outline, Stroke::new(1.4, BG)));

    let title = if active { "Drop to use this repack" } else { "Drop a repack folder here, or click to browse" };
    let y = at(0.0, 350.0).y + 16.0;
    painter.text(pos2(zone.center().x, y), egui::Align2::CENTER_TOP, title, egui::FontId::new(17.0, semibold()), TEXT.lerp_to_gamma(Color32::WHITE, t));
    painter.text(
        pos2(zone.center().x, y + 29.0),
        egui::Align2::CENTER_TOP,
        "The folder with setup.exe and the fg-*.bin files",
        egui::TextStyle::Body.resolve(ui.style()),
        MUTED,
    );
    response
}

fn main() -> eframe::Result {
    // Before anything else: every program this one starts gets Windows' cmd.exe as ComSpec,
    // never one set in the user's environment (`sysdirs::comspec`).
    arc_unpack::sysdirs::use_windows_comspec();
    // Started by a stand-in for FreeArc's unarc as arc-unpack's program (an install from this
    // window runs it, never one found next to it): it extracts, with no window.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = arc_unpack::tools::extract_main(&args) {
        std::process::exit(code);
    }
    arc_unpack::guard::kill_descendants_on_exit();
    arc_unpack::perf::tune_self();
    let flags = Flags::parse();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 600.0])
            .with_min_inner_size([600.0, 460.0])
            .with_icon(egui::IconData { rgba: LOGO.to_vec(), width: 128, height: 128 })
            // Run as administrator, the window can't receive Explorer's drag-and-drop: see
            // `elevated_drop`, which takes over then.
            .with_drag_and_drop(!arc_unpack::guard::is_elevated()),
        ..Default::default()
    };
    eframe::run_native(
        "arc-unpack",
        options,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx);
            if arc_unpack::guard::is_elevated() {
                elevated_drop::install(cc);
            }
            Ok(Box::new(App::new(flags)))
        }),
    )
}

/// Drag-and-drop for a window run as administrator. Explorer runs without administrator rights,
/// and Windows doesn't deliver its (OLE) drag-and-drop to a program with more rights. The older
/// WM_DROPFILES way can be let through, so the window uses that instead.
mod elevated_drop {
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW, WM_COPYDATA, WM_DROPFILES};

    /// The message Windows uses to copy the dropped file list across to the window.
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    static DROPPED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

    pub fn install(cc: &eframe::CreationContext<'_>) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = cc.window_handle() else { return };
        let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
        let hwnd = h.hwnd.get() as HWND;
        let _ = CTX.set(cc.egui_ctx.clone());
        // SAFETY: a live window of this thread; the subclass procedure lives for the program.
        unsafe {
            for msg in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
                ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, std::ptr::null_mut());
            }
            DragAcceptFiles(hwnd, 1);
            SetWindowSubclass(hwnd, Some(on_message), 1, 0);
        }
    }

    /// Paths dropped since the last call.
    pub fn take() -> Vec<PathBuf> {
        std::mem::take(&mut *DROPPED.lock().unwrap_or_else(|e| e.into_inner()))
    }

    unsafe extern "system" fn on_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        if msg != WM_DROPFILES {
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        let drop = wparam as HDROP;
        let mut paths = Vec::new();
        // SAFETY: `drop` is the HDROP Windows passed with WM_DROPFILES; buffers are sized to it.
        unsafe {
            for i in 0..DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0) {
                let mut buf = vec![0u16; DragQueryFileW(drop, i, std::ptr::null_mut(), 0) as usize + 1];
                let n = DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32) as usize;
                paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
            }
            DragFinish(drop);
        }
        DROPPED.lock().unwrap_or_else(|e| e.into_inner()).extend(paths);
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
        0
    }
}

/// Command line: an optional repack folder (or a file in it), plus hidden flags used for
/// screenshots and end-to-end tests of the window.
#[derive(Default)]
struct Flags {
    repack: Option<PathBuf>,
    /// `--install-to <dir>`
    target: Option<String>,
    /// `--auto-install`: press Install as soon as it's possible.
    auto_install: bool,
    /// `--screenshot <file.png>`: save the window when it's ready (or, with --auto-install,
    /// `<file>-installing.png` mid-install and `<file>-done.png` at the end), then close.
    screenshot: Option<PathBuf>,
    /// `--select a,b`: tick exactly these components once the repack is read.
    select: Option<BTreeSet<String>>,
    /// `--ram-limit <GB>`: tick "Limit RAM to" with this value.
    ram_limit: Option<u32>,
}

impl Flags {
    fn parse() -> Flags {
        let mut f = Flags::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(a) = args.next() {
            match a.to_str() {
                Some("--install-to") => f.target = args.next().map(|v| v.to_string_lossy().into_owned()),
                Some("--auto-install") => f.auto_install = true,
                Some("--screenshot") => f.screenshot = args.next().map(PathBuf::from),
                Some("--ram-limit") => f.ram_limit = args.next().and_then(|v| v.to_str()?.parse().ok()),
                Some("--select") => {
                    f.select = args.next().map(|v| v.to_string_lossy().split(',').map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty()).collect())
                }
                _ => f.repack = f.repack.take().or_else(|| repack_dir_of(PathBuf::from(&a))),
            }
        }
        f
    }
}

/// A dropped/opened path as a repack folder: the folder itself, or the folder of a setup.exe /
/// .bin file inside it.
fn repack_dir_of(p: PathBuf) -> Option<PathBuf> {
    if p.is_dir() {
        Some(p)
    } else if p.is_file() {
        p.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

fn default_target(repack: &Path) -> String {
    let name = repack.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // "Title [Some Repack]" -> "Title"
    let clean = name.split(" [").next().unwrap_or(&name).trim().to_string();
    let base = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    format!("{base}\\Games\\{}", if clean.is_empty() { "Game".into() } else { clean })
}

/// "1 min 24 s", "45 s", "1 h 3 min".
fn duration(secs: f64) -> String {
    let s = secs.round() as u64;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// "0:51", "1:02:05".
fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// "3,489".
fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What reading a repack folder found (done in the background).
struct Analysis {
    repack: PathBuf,
    setup_exe: Option<PathBuf>,
    inno: Option<Arc<Setup>>,
    /// The installer's script, if arc-unpack can run it.
    script: Option<Arc<Script>>,
    scan: Arc<Scan>,
    choices: Vec<Choice>,
    /// The base game's components (unticking all of them = add parts to an installed game).
    base: BTreeSet<String>,
    /// Runtimes the game needs (DirectX, Visual C++, ...), with whether this PC has them.
    runtimes: Vec<arc_unpack::runtimes::Runtime>,
    /// Why the script can't be used (then the archives are extracted directly).
    note: Option<String>,
    /// Optional parts that weren't downloaded, with their missing archives.
    not_downloaded: BTreeMap<String, Vec<String>>,
}

/// The optional parts whose archives aren't in the repack folder, with those archives (the
/// repack's own installer greys these out too). Each part is planned on its own on top of the
/// base game: the optional archives it adds that are missing are its own.
fn not_downloaded(inno: &Setup, script: &Script, exe: &Path, repack: &Path, choices: &[Choice], base: &BTreeSet<String>) -> BTreeMap<String, Vec<String>> {
    let missing = |selected: BTreeSet<String>| -> Vec<String> {
        match ss::plan_with(inno, script, exe, repack, Path::new("C:\\arc-unpack-plan"), Some(selected)) {
            Ok(plan) => ss::preflight(&plan, repack).missing.into_iter().filter(|m| ss::is_optional_archive(m)).collect(),
            Err(_) => Vec::new(),
        }
    };
    let always: BTreeSet<String> = choices.iter().filter(|c| c.fixed || base.contains(&c.name)).map(|c| c.name.clone()).collect();
    let before = missing(always.clone());
    let mut out = BTreeMap::new();
    for c in choices.iter().filter(|c| !always.contains(&c.name)) {
        let mut selected = always.clone();
        selected.insert(c.name.clone());
        if let Some((parent, _)) = c.name.rsplit_once('\\') {
            selected.insert(parent.to_string());
        }
        let own: Vec<String> = missing(selected).into_iter().filter(|m| !before.contains(m)).collect();
        if !own.is_empty() {
            out.insert(c.name.clone(), own);
        }
    }
    out
}

fn analyze(repack: PathBuf) -> Result<Analysis, String> {
    let scan = install::scan(&repack, None).map_err(|e| format!("{e:#}"))?;
    let setup_exe = scan.setup.clone();
    let mut a = Analysis {
        repack: repack.clone(),
        setup_exe: setup_exe.clone(),
        inno: None,
        script: None,
        scan: Arc::new(scan),
        choices: Vec::new(),
        base: BTreeSet::new(),
        runtimes: Vec::new(),
        note: None,
        not_downloaded: BTreeMap::new(),
    };
    let Some(exe) = setup_exe else {
        a.note = Some("No setup.exe here, so its install steps can't be run.".into());
        return Ok(a);
    };
    let inno = match Setup::open(&exe) {
        Ok(i) => Arc::new(i),
        Err(e) => {
            a.note = Some(format!("This setup.exe isn't supported ({e:#})."));
            return Ok(a);
        }
    };
    let usable = (|| -> anyhow::Result<(Script, Vec<Choice>)> {
        anyhow::ensure!(!inno.code.is_empty(), "it has no install script");
        let script = Script::load(&inno.code)?;
        let plan = ss::plan_with(&inno, &script, &exe, &repack, Path::new("C:\\arc-unpack-plan"), None)?;
        if let Some(e) = &plan.error {
            anyhow::bail!("{e}");
        }
        let choices = ss::choices(&inno, &plan, &repack);
        Ok((script, choices))
    })();
    match usable {
        Ok((script, choices)) => {
            a.runtimes = arc_unpack::runtimes::of_repack(&inno, Some(&script), &ss::repack_files(&repack));
            a.base = ss::base_components(&inno);
            a.not_downloaded = not_downloaded(&inno, &script, &exe, &repack, &choices, &a.base);
            a.script = Some(Arc::new(script));
            a.choices = choices;
        }
        Err(e) => {
            a.note = Some(format!("The installer's own steps can't be run ({e:#}); the archives will be extracted directly."));
            a.base = ss::base_components(&inno);
        }
    }
    a.inno = Some(inno);
    Ok(a)
}

/// Creates the installer's desktop shortcuts: "Created <names> on the desktop", or why not.
/// Creates the installer's desktop shortcuts after the install (and adds them to the game's
/// uninstall list, so uninstalling removes them too).
fn make_shortcuts(shortcuts: &[ss::Shortcut], game: &Path) -> Result<String, String> {
    let made = ss::create_desktop_shortcuts(shortcuts).map_err(|e| format!("{e:#}"))?;
    let _ = arc_unpack::uninstall::add_shortcuts(game, &made);
    Ok(format!("Created {} on the desktop", made.iter().filter_map(|p| p.file_stem()).map(|n| n.to_string_lossy()).collect::<Vec<_>>().join(", ")))
}

/// "1 step" / "35 steps".
fn steps(n: usize) -> String {
    if n == 1 { "1 step".into() } else { format!("{n} steps") }
}

/// Whether this selection only adds parts to an installed game (no base-game component ticked).
fn adding_parts(a: &Analysis, selected: &BTreeSet<String>) -> bool {
    !a.base.is_empty() && a.base.is_disjoint(selected)
}

/// The ticked optional parts, by their labels ("Bonus Soundtrack, Artbook").
fn part_labels(a: &Analysis, selected: &BTreeSet<String>) -> String {
    let labels: Vec<&str> = a.choices.iter().filter(|c| !a.base.contains(&c.name) && selected.contains(&c.name)).map(|c| c.label.as_str()).collect();
    if labels.is_empty() { "nothing".into() } else { labels.join(", ") }
}

/// What the current selection needs from the folder and the disk.
#[derive(Default, Clone)]
struct Check {
    missing: Vec<String>,
    need: u64,
    steps: usize,
    error: Option<String>,
    /// Archives this selection takes.
    parts: ss::Parts,
    /// Repack archives the selection extracts.
    archives: usize,
    /// Adding parts: the game installed in the chosen folder, or why it isn't usable.
    installed: Option<Result<install::InstalledGame, String>>,
}

fn check(a: &Analysis, selected: &BTreeSet<String>, target: &str) -> Check {
    let (Some(inno), Some(script), Some(exe)) = (&a.inno, &a.script, &a.setup_exe) else {
        let (need, _) = install::needed_size(&a.scan, None);
        return Check { need, ..Default::default() };
    };
    match ss::plan_with(inno, script, exe, &a.repack, Path::new("C:\\arc-unpack-plan"), Some(selected.clone())) {
        Ok(plan) => {
            let pf = ss::preflight(&plan, &a.repack);
            let (need, _) = install::needed_size(&a.scan, Some(&pf));
            let installed = plan.parts.only_optional.then(|| install::find_installed(inno, Path::new(target.trim())).map_err(|e| format!("{e:#}")));
            let archives = pf.needed.len();
            Check { missing: pf.missing, need, steps: plan.steps.len(), error: plan.error, parts: plan.parts, archives, installed }
        }
        Err(e) => Check { error: Some(format!("{e:#}")), ..Default::default() },
    }
}

struct JobView {
    label: String,
    total: u64,
    done: u64,
    /// Decoded bytes expected / produced so far.
    out_total: u64,
    out_done: u64,
    started: Instant,
    finished: Option<(f64, Option<String>)>,
}

#[derive(Default)]
struct Progress {
    phase: String,
    phase_started: Option<Instant>,
    jobs: BTreeMap<usize, JobView>,
    total: u64,
    total_fixed: bool,
    /// Decoded bytes the whole install produces (0 if unknown).
    total_out: u64,
    step: Option<(usize, usize, String)>,
    log: Vec<(Level, String)>,
    /// (time, bytes done) over the last few seconds, for a steady speed readout.
    samples: std::collections::VecDeque<(Instant, u64)>,
}

impl Progress {
    /// Bytes per second over the last ~4 seconds.
    fn speed(&mut self, done: u64) -> Option<f64> {
        let now = Instant::now();
        if self.samples.back().is_none_or(|(t, _)| now.duration_since(*t) >= Duration::from_millis(250)) {
            self.samples.push_back((now, done));
        }
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(4)) {
            self.samples.pop_front();
        }
        let (t0, d0) = *self.samples.front()?;
        let secs = now.duration_since(t0).as_secs_f64();
        (secs >= 1.0).then(|| done.saturating_sub(d0) as f64 / secs)
    }
}

struct Running {
    events: Receiver<Event>,
    result: Receiver<anyhow::Result<InstallReport>>,
    cancel: Arc<AtomicBool>,
    skip_verify: Arc<AtomicBool>,
    started: Instant,
}

enum Outcome {
    Done { report: InstallReport, secs: f64 },
    Failed(String),
}

struct App {
    repack: String,
    target: String,
    /// The target was filled in automatically (so a new repack may replace it).
    target_auto: bool,
    edited: Instant,
    analysis: Option<Result<Arc<Analysis>, String>>,
    /// The folder `analysis` is about (also when reading it failed, so it isn't read again and again).
    analyzed: Option<String>,
    analyzing: Option<(String, Receiver<Result<Analysis, String>>)>,
    selected: BTreeSet<String>,
    check: Option<Check>,
    checking: Option<((BTreeSet<String>, String), Receiver<Check>)>,
    checked_for: Option<(BTreeSet<String>, String)>,
    /// `--select`: the parts to tick once the repack is read.
    preset: Option<BTreeSet<String>>,
    /// The parts being added to an installed game (for the result's title), if that's the run.
    adding: Option<String>,
    /// When the running check started (its result is only dimmed if it takes a moment).
    check_started: Instant,
    limit_ram: bool,
    /// The limit to use when `limit_ram` is ticked, in GB.
    ram_limit_gb: u32,
    skip_check: bool,
    /// Install the runtimes this PC is missing after the game (opt-in: it downloads).
    install_runtimes: bool,
    progress: Progress,
    running: Option<Running>,
    outcome: Option<Outcome>,
    /// "Create a desktop shortcut" and "Create a Start menu entry" (made once the install
    /// succeeded), and whether the desktop one was asked for in the install that ran.
    create_shortcut: bool,
    start_menu: bool,
    desktop_asked: bool,
    shortcut_result: Option<Result<String, String>>,
    cpu: f64,
    ram: (u64, u64),
    free: Option<(String, Option<u64>, Instant)>,
    last_sample: Instant,
    logo: Option<egui::TextureHandle>,
    screenshot: Option<PathBuf>,
    /// Frames the window has been settled for (screenshot timing).
    settled_frames: u32,
    shots_taken: u32,
    auto_install: bool,
    /// The path being typed in, if one is (clicking a step's path turns it into a text box).
    editing: Option<Field>,
}

/// The two paths the window asks for.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Repack,
    Target,
}

impl App {
    fn new(flags: Flags) -> Self {
        let mut app = App {
            repack: String::new(),
            target: String::new(),
            target_auto: true,
            edited: Instant::now(),
            analysis: None,
            analyzed: None,
            analyzing: None,
            selected: BTreeSet::new(),
            check: None,
            checking: None,
            checked_for: None,
            preset: flags.select,
            adding: None,
            check_started: Instant::now(),
            limit_ram: flags.ram_limit.is_some(),
            ram_limit_gb: flags.ram_limit.map_or_else(default_ram_limit_gb, |gb| gb.clamp(2, physical_ram_gb())),
            skip_check: false,
            // As FitGirl's installer, which ticks DirectX and Visual C++ (only offered when missing).
            install_runtimes: true,
            progress: Progress::default(),
            running: None,
            outcome: None,
            create_shortcut: true,
            start_menu: true,
            desktop_asked: false,
            shortcut_result: None,
            cpu: 0.0,
            ram: (0, 0),
            free: None,
            last_sample: Instant::now() - Duration::from_secs(1),
            logo: None,
            screenshot: flags.screenshot,
            settled_frames: 0,
            shots_taken: 0,
            auto_install: flags.auto_install,
            editing: None,
        };
        if let Some(d) = flags.repack {
            app.set_repack(&d);
        }
        if let Some(t) = flags.target {
            app.target = t;
            app.target_auto = false;
        }
        app
    }

    fn set_repack(&mut self, dir: &Path) {
        self.repack = dir.display().to_string();
        self.edited = Instant::now() - Duration::from_secs(1);
        if self.target_auto || self.target.is_empty() {
            self.target = default_target(dir);
            self.target_auto = true;
        }
    }

    /// Reads the repack folder in the background once its path has stopped changing.
    fn analyze_if_needed(&mut self, ctx: &egui::Context) {
        let path = self.repack.trim().to_string();
        let current = self.analyzing.as_ref().map(|(p, _)| p.clone()).or_else(|| self.analyzed.clone());
        if path.is_empty() || current.as_deref() == Some(path.as_str()) || self.edited.elapsed() < Duration::from_millis(300) {
            return;
        }
        if !Path::new(&path).is_dir() {
            self.analysis = Some(Err("That folder doesn't exist.".into()));
            return;
        }
        let (tx, rx) = unbounded();
        let (p, c) = (PathBuf::from(&path), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(analyze(p));
            c.request_repaint();
        });
        self.analyzing = Some((path, rx));
        self.analysis = None;
        self.check = None;
        self.checked_for = None;
        self.outcome = None;
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        if let Some((path, rx)) = &self.analyzing
            && let Ok(r) = rx.try_recv()
        {
            let path = path.clone();
            let stale = path.as_str() != self.repack.trim();
            self.analyzing = None;
            if !stale {
                if let Ok(a) = &r {
                    self.selected = match &self.preset {
                        Some(p) => p.clone(),
                        None => a
                            .choices
                            .iter()
                            .filter(|c| (c.fixed || c.default) && !a.not_downloaded.contains_key(&c.name))
                            .map(|c| c.name.clone())
                            .collect(),
                    };
                }
                self.analysis = Some(r.map(Arc::new));
                self.analyzed = Some(path.clone());
            }
        }
        let key = (self.selected.clone(), self.target.trim().to_string());
        if let Some((for_key, rx)) = &self.checking
            && let Ok(c) = rx.try_recv()
        {
            if *for_key == key {
                self.check = Some(c);
                self.checked_for = Some(for_key.clone());
            }
            self.checking = None;
        }
        // Re-check what the selection needs whenever it (or the game folder) changes.
        if let Some(Ok(a)) = &self.analysis
            && self.checking.is_none()
            && self.checked_for.as_ref() != Some(&key)
        {
            let (tx, rx) = unbounded();
            let (a, sel, target, c) = (a.clone(), key.0.clone(), key.1.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(check(&a, &sel, &target));
                c.request_repaint();
            });
            self.checking = Some((key, rx));
            self.check_started = Instant::now();
        }
    }

    fn free_space(&mut self) -> Option<u64> {
        let stale = self.free.as_ref().is_none_or(|(t, _, at)| *t != self.target || at.elapsed() > Duration::from_secs(3));
        if stale {
            let t = self.target.trim();
            let f = if t.is_empty() { None } else { arc_unpack::guard::free_space(Path::new(t)) };
            self.free = Some((self.target.clone(), f, Instant::now()));
        }
        self.free.as_ref().and_then(|(_, f, _)| *f)
    }

    fn start(&mut self, ctx: &egui::Context) {
        let (etx, erx) = unbounded::<Event>();
        let (rtx, rrx) = unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        let skip_verify = Arc::new(AtomicBool::new(false));
        let repaint = ctx.clone();
        let sink: Sink = Arc::new(move |e| {
            let _ = etx.send(e);
            repaint.request_repaint();
        });
        let script = matches!(&self.analysis, Some(Ok(a)) if a.script.is_some());
        self.adding = match (&self.analysis, &self.check) {
            (Some(Ok(a)), Some(c)) if c.parts.only_optional => Some(part_labels(a, &self.selected)),
            _ => None,
        };
        let opts = InstallOptions {
            repack_dir: PathBuf::from(self.repack.trim()),
            target_dir: PathBuf::from(self.target.trim()),
            cache_dir: install::default_cache_dir(),
            config: None,
            verify_md5: !self.skip_check,
            jobs: 3,
            heavy_jobs: if self.limit_ram { 1 } else { 2 },
            writers: 8,
            overwrite: true,
            stall_timeout: 600,
            tune: true,
            host_dir: std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default(),
            cancel: cancel.clone(),
            skip_verify: skip_verify.clone(),
            dry_run: false,
            script,
            components: script.then(|| self.selected.iter().cloned().collect()),
            runtimes: self.install_runtimes && self.adding.is_none(),
            memory_limit: self.limit_ram.then(|| (self.ram_limit_gb.max(1) as u64) << 30),
            uninstaller: true,
            desktop_shortcut: self.create_shortcut && self.adding.is_none(),
            start_menu: self.start_menu && self.adding.is_none(),
        };
        self.desktop_asked = opts.desktop_shortcut;
        let done_ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = install::install(&opts, &sink);
            let _ = rtx.send(r);
            done_ctx.request_repaint();
        });
        self.progress = Progress::default();
        self.outcome = None;
        self.shortcut_result = None;
        self.running = Some(Running { events: erx, result: rrx, cancel, skip_verify, started: Instant::now() });
    }

    fn pump(&mut self) {
        let Some(run) = &self.running else { return };
        while let Ok(e) = run.events.try_recv() {
            let p = &mut self.progress;
            match e {
                Event::Phase { name } => {
                    p.phase = name;
                    p.phase_started = Some(Instant::now());
                    p.jobs.clear();
                    p.total = 0;
                    p.total_fixed = false;
                    p.total_out = 0;
                    p.samples.clear();
                    p.step = None;
                }
                Event::Total { compressed, output } => {
                    p.total = compressed;
                    p.total_out = output;
                    p.total_fixed = true;
                }
                Event::JobOutput { id, done } => {
                    if let Some(j) = p.jobs.get_mut(&id) {
                        j.out_done = done.max(j.out_done);
                    }
                }
                Event::Plan { compressed, .. } if !p.total_fixed => p.total += compressed,
                Event::Plan { .. } => {}
                Event::Step { index, total, label } => p.step = Some((index, total, label)),
                Event::JobStarted { id, label, compressed, output, .. } => {
                    p.jobs.insert(
                        id,
                        JobView { label, total: compressed, done: 0, out_total: output, out_done: 0, started: Instant::now(), finished: None },
                    );
                }
                Event::JobProgress { id, done } => {
                    if let Some(j) = p.jobs.get_mut(&id) {
                        j.done = done.max(j.done);
                    }
                }
                Event::JobFinished { id, secs, error, .. } => {
                    if let Some(j) = p.jobs.get_mut(&id) {
                        j.done = j.total;
                        j.out_done = j.out_total;
                        j.finished = Some((secs, error));
                    }
                }
                Event::Message { level, text } => p.log.push((level, text)),
            }
        }
        if let Ok(r) = run.result.try_recv() {
            let secs = run.started.elapsed().as_secs_f64();
            self.outcome = Some(match r {
                Ok(report) => Outcome::Done { report, secs },
                Err(e) => Outcome::Failed(format!("{e:#}")),
            });
            self.running = None;
        }
    }

    fn sample_system(&mut self) {
        if self.last_sample.elapsed() >= Duration::from_millis(1000) {
            let (cpu, used, total) = arc_unpack::guard::system_usage();
            self.cpu = cpu;
            self.ram = (used, total);
            self.last_sample = Instant::now();
        }
    }

    fn take_dropped(&mut self, ctx: &egui::Context) {
        let mut dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        dropped.extend(elevated_drop::take());
        if self.running.is_none()
            && let Some(dir) = dropped.into_iter().find_map(repack_dir_of)
        {
            self.set_repack(&dir);
        }
    }

    /// Test hooks: --auto-install presses Install once it's possible; --screenshot saves the
    /// window at the right moments and closes it at the end.
    fn test_hooks(&mut self, ctx: &egui::Context) {
        let ready = self.check.as_ref().is_some_and(|c| c.missing.is_empty() && c.error.is_none()) && self.checking.is_none();
        if self.auto_install && ready && self.running.is_none() && self.outcome.is_none() {
            self.auto_install = false;
            self.start(ctx);
        }
        let Some(path) = self.screenshot.clone() else { return };
        let in_install = self.progress.phase == "Installing" && self.progress.step.as_ref().is_some_and(|s| s.0 >= 3);
        let (moment, last) = if self.outcome.is_some() {
            (Some("done"), true)
        } else if in_install && self.shots_taken == 0 && self.running.is_some() {
            (Some("installing"), false)
        } else if self.repack.trim().is_empty() && self.running.is_none() {
            (Some(""), true)
        } else if !self.auto_install && self.running.is_none() && self.outcome.is_none() && ready && self.analyzing.is_none() {
            (Some(""), true)
        } else {
            (None, false)
        };
        let Some(moment) = moment else {
            self.settled_frames = 0;
            ctx.request_repaint();
            return;
        };
        self.settled_frames += 1;
        if self.settled_frames == 20 {
            let file = if moment.is_empty() {
                path
            } else {
                let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                path.with_file_name(format!("{stem}-{moment}.png"))
            };
            self.shots_taken += 1;
            let c = ctx.clone();
            ctx.request_screenshot(move |img| {
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
                let _ = save_png(&file, img.size[0] as u32, img.size[1] as u32, &rgba);
                if last {
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                c.request_repaint();
            });
        }
        ctx.request_repaint();
    }
}

/// This PC's RAM in whole GB (at least 2).
fn physical_ram_gb() -> u32 {
    let (_, total) = arc_unpack::guard::memory();
    (((total as f64) / (1u64 << 30) as f64).round() as u32).max(2)
}

/// The limit offered when "Limit RAM" is ticked: half of this PC's RAM.
fn default_ram_limit_gb() -> u32 {
    (physical_ram_gb() / 2).max(2)
}

fn save_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> anyhow::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgba)?;
    Ok(())
}

/// The icons of the three steps, drawn as lines in the logo's isometric style (sized for 44 px).
#[derive(Clone, Copy)]
enum StepIcon {
    Repack,
    Drive,
    Install,
    Done,
}

fn step_icon(painter: &egui::Painter, kind: StepIcon, r: egui::Rect, color: Color32) {
    use egui::{Shape, Stroke, vec2};
    let k = r.width() / 44.0;
    let s = Stroke::new(2.6, color);
    let at = |x: f32, y: f32| r.min + vec2(x, y) * k;
    match kind {
        StepIcon::Repack => {
            // A box, as the logo's, with the tape across its lid.
            let (top, ur, lr, bottom, ll, ul, mid) = (at(22.0, 3.0), at(40.0, 12.0), at(40.0, 32.0), at(22.0, 41.0), at(4.0, 32.0), at(4.0, 12.0), at(22.0, 21.0));
            painter.add(Shape::closed_line(vec![top, ur, lr, bottom, ll, ul], s));
            painter.add(Shape::line(vec![ul, mid, ur], s));
            painter.line_segment([mid, bottom], s);
            painter.line_segment([at(13.0, 7.5), at(31.0, 16.5)], s);
        }
        StepIcon::Drive => {
            painter.add(Shape::closed_line(vec![at(9.0, 9.0), at(35.0, 9.0), at(42.0, 22.0), at(42.0, 35.0), at(2.0, 35.0), at(2.0, 22.0)], s));
            painter.line_segment([at(2.0, 22.0), at(42.0, 22.0)], s);
            painter.circle_filled(at(34.5, 28.5), 2.4 * k, color);
        }
        StepIcon::Install => {
            painter.line_segment([at(22.0, 3.0), at(22.0, 27.0)], s);
            painter.add(Shape::line(vec![at(12.5, 17.5), at(22.0, 27.0), at(31.5, 17.5)], s));
            painter.add(Shape::line(vec![at(4.0, 25.0), at(4.0, 37.0), at(40.0, 37.0), at(40.0, 25.0)], s));
        }
        StepIcon::Done => {
            painter.circle_stroke(at(22.0, 22.0), 18.0 * k, s);
            painter.add(Shape::line(vec![at(14.0, 22.5), at(20.0, 28.5), at(31.0, 16.5)], s));
        }
    }
}

/// The drive a path is on ("C:"), for "free on C:".
fn drive_of(path: &str) -> String {
    Path::new(path).components().next().map(|p| p.as_os_str().to_string_lossy().into_owned()).unwrap_or_default()
}

/// Before installing, what the install step says: whether Install can be pressed, the line
/// under its button, and what's wrong (said across the window, under the steps).
struct Readiness {
    can: bool,
    adding: bool,
    caption: String,
    problem: Option<(Color32, String)>,
    /// A changed choice is being re-checked: the previous result stays, dimmed, so nothing moves.
    dim: bool,
}

/// The install in progress, as the install step shows it.
struct ProgressView {
    title: String,
    /// "Step 3 of 749 · ..." while the installer's steps run.
    sub: String,
    frac: f64,
    show_bar: bool,
    /// Speed and time left.
    rate: String,
    cancelled: bool,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump();
        self.take_dropped(&ctx);
        self.analyze_if_needed(&ctx);
        self.poll_background(&ctx);
        self.sample_system();
        if self.running.is_some() || self.analyzing.is_some() || self.checking.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let busy = self.running.is_some();
        let dragging = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let logo = self
            .logo
            .get_or_insert_with(|| ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([128, 128], LOGO), egui::TextureOptions::LINEAR))
            .clone();
        egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin { left: 18, right: 18, top: 12, bottom: 18 }).show(ui, |ui| {
            // Panels come first: the options keep the foot of the window.
            if self.offers_install() && !dragging {
                egui::Panel::bottom("options")
                    .frame(egui::Frame::new().inner_margin(egui::Margin { top: 14, left: 6, ..Default::default() }))
                    .show(ui, |ui| self.options_row(ui));
            }
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.add(egui::Image::new(&logo).fit_to_exact_size(egui::vec2(42.0, 42.0)));
                ui.add_space(6.0);
                ui.label(sb("arc-unpack", 23.0).color(Color32::WHITE));
            });
            ui.add_space(1.0);
            let ready = self.step_row(ui, &ctx, busy);
            if !busy && !self.installed() && self.analyzing.is_none() {
                if let Some((color, text)) = &ready.problem {
                    // (Some come from an error that starts in lower case.)
                    let mut t = text.clone();
                    if let Some(first) = t.get(..1) {
                        t.replace_range(..1, &first.to_uppercase());
                    }
                    status(ui, if ready.dim { ui.visuals().weak_text_color() } else { *color }, t);
                }
                if let Some(Ok(a)) = &self.analysis
                    && let Some(note) = &a.note
                {
                    status(ui, WARN, note.clone());
                }
            }
            ui.add_space(12.0);

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if dragging {
                    let _ = drop_zone(ui, true);
                    return;
                }
                self.before_install(ui, busy);
                self.installing(ui, busy);
                self.result(ui);
                if !self.progress.log.is_empty() {
                    ui.add_space(10.0);
                    egui::CollapsingHeader::new(format!("Log ({})", self.progress.log.len())).show(ui, |ui| {
                        // All of it, as the terminal prints it (warning: and error: say what the
                        // colours do). Dragging selects only what's in view: egui 0.37 follows a
                        // selection on the labels in view only, and drops it when one of its ends
                        // isn't (widgets/label.rs, text_selection/label_text_selection.rs).
                        if ui.button("Copy log").clicked() {
                            let lines: Vec<String> = self
                                .progress
                                .log
                                .iter()
                                .map(|(level, text)| match level {
                                    Level::Info => text.clone(),
                                    Level::Warn => format!("warning: {text}"),
                                    Level::Error => format!("error: {text}"),
                                })
                                .collect();
                            ui.ctx().copy_text(lines.join("\n"));
                        }
                        for (level, text) in &self.progress.log {
                            let color = match level {
                                Level::Info => ui.visuals().text_color(),
                                Level::Warn => WARN,
                                Level::Error => BAD,
                            };
                            ui.colored_label(color, text);
                        }
                    });
                }
            });
        });
        self.test_hooks(&ctx);
    }
}

impl App {
    /// The window's top: three steps, left to right, as single-purpose tools such as Etcher lay
    /// them out: the repack, where it goes, and the install (its button, then its progress,
    /// then how it went). Returns what the install step found before installing.
    fn step_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, busy: bool) -> Readiness {
        use egui::{Rect, Stroke, UiBuilder, pos2, vec2};
        let ready = self.readiness();
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), egui::Sense::hover());
        let col1 = Rect::from_min_size(row.min + vec2(10.0, 0.0), vec2(232.0, row.height()));
        let col2 = Rect::from_min_size(row.min + vec2(260.0, 0.0), vec2(214.0, row.height()));
        let col3 = Rect::from_min_max(pos2(row.right() - 202.0, row.top()), pos2(row.right() - 4.0, row.bottom()));
        let icon = |col: Rect| Rect::from_min_size(col.min + vec2(0.0, 6.0), vec2(44.0, 44.0));
        let icon3 = Rect::from_min_size(col3.min + vec2(21.0, 4.0), vec2(48.0, 48.0));
        let text = |col: Rect| Rect::from_min_max(pos2(col.left(), row.top() + 56.0), col.max);
        let painter = ui.painter().clone();
        let have = !self.repack.trim().is_empty();
        let y = row.top() + 29.0;
        let line = Stroke::new(2.0, BORDER_STRONG);
        painter.line_segment([pos2(col1.left() + 111.0, y), pos2(col2.left() - 27.0, y)], line);
        painter.line_segment([pos2(col2.left() + 92.0, y), pos2(icon3.left() - 30.0, y)], line);
        step_icon(&painter, StepIcon::Repack, icon(col1), if have { TEXT } else { MUTED });
        step_icon(&painter, StepIcon::Drive, icon(col2), if have { TEXT } else { MUTED });

        // 1. The repack: the game's name, its folder, Change.
        ui.scope_builder(UiBuilder::new().max_rect(text(col1)), |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(RichText::new("Repack").color(MUTED));
            let name = self.game_name().or_else(|| Path::new(self.repack.trim()).file_name().map(|n| n.to_string_lossy().into_owned()));
            let shown = match name {
                Some(n) => sb(n, 19.0).color(Color32::WHITE),
                None => sb("No repack yet", 19.0).color(MUTED),
            };
            ui.add(egui::Label::new(shown).truncate());
            let path = if have { self.repack.trim().to_string() } else { "The folder with setup.exe and the .bin files".into() };
            self.path_text(ui, Field::Repack, busy, RichText::new(path).size(13.5).color(MUTED), "the repack folder");
            if !busy
                && ui.link(if have { "Change" } else { "Choose…" }).clicked()
                && let Some(dir) = rfd::FileDialog::new().pick_folder().and_then(repack_dir_of)
            {
                self.set_repack(&dir);
            }
        });

        // 2. Where it goes: the folder, the space free there, Change.
        ui.scope_builder(UiBuilder::new().max_rect(text(col2)), |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(RichText::new("Install to").color(MUTED));
            let target = self.target.trim().to_string();
            let shown = if target.is_empty() { sb("Chosen with the repack", 19.0).color(MUTED) } else { sb(target.clone(), 19.0).color(Color32::WHITE) };
            self.path_text(ui, Field::Target, busy, shown, "where the game goes");
            let free = if target.is_empty() { None } else { self.free_space() };
            let line = match free {
                Some(f) => {
                    let short = self.check.as_ref().is_some_and(|c| c.need + (1 << 30) > f);
                    RichText::new(format!("{} free on {}", human(f), drive_of(&target))).size(13.5).color(if short { BAD } else { MUTED })
                }
                None => RichText::new(" ").size(13.5),
            };
            ui.label(line);
            if !busy
                && have
                && ui.link("Change").clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.target = d.display().to_string();
                self.target_auto = false;
            }
        });

        // 3. The install: its button; while it runs, its progress; once done, how it went.
        let area = Rect::from_min_max(pos2(col3.left(), row.top() + 62.0), col3.max);
        if busy {
            // The Install button becomes the progress: it fills up, with the phase and percentage
            // on it (dark on the green part, white on the rest), and the time left under it.
            step_icon(&painter, StepIcon::Install, icon3, ACCENT);
            let v = self.progress_view();
            let b = Rect::from_min_size(pos2(col3.left(), row.top() + 66.0), vec2(col3.width(), 48.0));
            painter.rect_filled(b, 8, Color32::from_rgb(22, 38, 28));
            let frac = if v.show_bar { v.frac as f32 } else { 0.0 };
            let filled = Rect::from_min_max(b.min, pos2(b.left() + b.width() * frac, b.bottom()));
            painter.with_clip_rect(filled).rect_filled(b, 8, ACCENT);
            let label = if v.cancelled || !v.show_bar { v.title.clone() } else { format!("{} {}%", v.title, (v.frac * 100.0).floor()) };
            let font = egui::FontId::new(18.0, semibold());
            painter.with_clip_rect(filled).text(b.center(), egui::Align2::CENTER_CENTER, &label, font.clone(), Color32::from_rgb(5, 24, 12));
            painter
                .with_clip_rect(Rect::from_min_max(pos2(filled.right(), b.top()), b.max))
                .text(b.center(), egui::Align2::CENTER_CENTER, &label, font, Color32::WHITE);
            if !v.cancelled {
                painter.text(pos2(b.center().x, b.bottom() + 16.0), egui::Align2::CENTER_CENTER, &v.rate, egui::FontId::proportional(14.0), MUTED);
            }
            // Stop, where it's always in view.
            if let Some(r) = &self.running
                && !v.cancelled
            {
                let at = Rect::from_center_size(pos2(b.center().x, b.bottom() + 40.0), vec2(col3.width(), 20.0));
                let stop = ui.put(at, |ui: &mut egui::Ui| ui.vertical_centered(|ui| ui.link(RichText::new("Stop installing").color(MUTED))).inner);
                if stop.clicked() {
                    r.cancel.store(true, Ordering::Relaxed);
                }
            }
        } else if self.installed() {
            step_icon(&painter, StepIcon::Done, icon3, OK);
            let (title, secs) = match &self.outcome {
                Some(Outcome::Done { secs, .. }) => (self.adding.as_ref().map(|p| format!("Added {p}")).unwrap_or_else(|| "Installed".to_string()), *secs),
                _ => (String::new(), 0.0),
            };
            ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(egui::Label::new(sb(title, 19.0).color(Color32::WHITE)).truncate());
                ui.label(RichText::new(format!("in {}", duration(secs))).color(MUTED));
                ui.add_space(4.0);
                let open = egui::Button::new(RichText::new("Open game folder").color(TEXT)).fill(SURFACE).stroke(Stroke::new(1.0, BORDER_STRONG)).corner_radius(8);
                if ui.add(open.min_size(vec2(ui.available_width(), 34.0))).clicked() {
                    // (By its full path: a bare name is looked for next to this program first.)
                    let _ = std::process::Command::new(arc_unpack::sysdirs::explorer()).arg(self.target.trim()).spawn();
                }
            });
        } else {
            step_icon(&painter, StepIcon::Install, icon3, if ready.can { ACCENT } else { MUTED });
            let (label, size) = if ready.adding { ("Add to installed game", 17.0) } else { ("Install", 21.0) };
            let label = sb(label, size);
            let button = egui::Button::new(if ready.can { label.color(Color32::from_rgb(5, 24, 12)) } else { label.color(MUTED) })
                .fill(if ready.can { ACCENT } else { Color32::from_rgb(32, 32, 36) })
                .stroke(Stroke::NONE)
                .corner_radius(8);
            let b = Rect::from_min_size(pos2(col3.left(), row.top() + 66.0), vec2(col3.width(), 48.0));
            if ui.put(b, |ui: &mut egui::Ui| ui.add_enabled(ready.can, button.min_size(b.size()))).clicked() {
                self.start(ctx);
            }
            let ink = if ready.dim { ui.visuals().weak_text_color() } else { MUTED };
            painter.text(
                pos2(b.center().x, b.bottom() + 16.0),
                egui::Align2::CENTER_CENTER,
                &ready.caption,
                egui::FontId::proportional(14.0),
                ink,
            );
        }
        // The steps' own placements (the button above all) moved the cursor; the row is its height.
        ui.advance_cursor_after_rect(row);
        ready
    }

    /// A step's path as text; clicking it turns it into a text box for typing or pasting a
    /// path (Enter or clicking elsewhere ends that).
    fn path_text(&mut self, ui: &mut egui::Ui, field: Field, busy: bool, shown: RichText, hint: &str) {
        let id = ui.make_persistent_id(("path", field as u8));
        if self.editing == Some(field) && !busy {
            let (changed, done) = {
                let value = match field {
                    Field::Repack => &mut self.repack,
                    Field::Target => &mut self.target,
                };
                let edit = ui.add(egui::TextEdit::singleline(value).id(id).hint_text(hint).desired_width(ui.available_width()).margin(egui::vec2(6.0, 2.0)));
                // Explorer's Copy as path (Ctrl+Shift+C) puts the path in double quotes, a
                // character no Windows file name can have, so a pasted one would never be found.
                if edit.changed() && value.contains('"') {
                    value.retain(|c| c != '"');
                }
                (edit.changed(), edit.lost_focus())
            };
            if changed {
                match field {
                    Field::Repack => {
                        self.edited = Instant::now();
                        if self.target_auto {
                            self.target = default_target(Path::new(self.repack.trim()));
                        }
                    }
                    Field::Target => self.target_auto = false,
                }
            }
            if done {
                self.editing = None;
            }
            return;
        }
        let full = match field {
            Field::Repack => self.repack.trim(),
            Field::Target => self.target.trim(),
        };
        let tip = if full.is_empty() { "Click to type or paste a path".to_string() } else { format!("{full}\nClick to type or paste another path") };
        let resp = ui.add(egui::Label::new(shown).truncate().sense(egui::Sense::click()));
        if !busy {
            let resp = resp.on_hover_cursor(egui::CursorIcon::Text).on_hover_text(tip);
            if resp.clicked() {
                self.editing = Some(field);
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
    }

    /// Whether the last install succeeded (then the steps show how it went, until another
    /// repack is picked).
    fn installed(&self) -> bool {
        matches!(&self.outcome, Some(Outcome::Done { report, .. }) if report.summary.problems.is_empty() && !report.summary.cancelled)
    }

    /// Pre-flight: are the needed files here, and does it fit?
    fn readiness(&mut self) -> Readiness {
        let mut r = Readiness { can: false, adding: false, caption: String::new(), problem: None, dim: false };
        let Some(Ok(a)) = self.analysis.clone() else {
            if self.repack.trim().is_empty() {
                r.caption = "Choose a repack first".into();
            }
            return r;
        };
        let free = self.free_space();
        r.dim = self.checking.is_some() && self.check_started.elapsed() > Duration::from_millis(150);
        let Some(c) = &self.check else {
            r.caption = "Checking what's needed…".into();
            return r;
        };
        let fits = free.is_none_or(|f| f > c.need + (1 << 30));
        r.adding = c.parts.only_optional;
        if let (true, Some(Err(e))) = (r.adding, &c.installed) {
            r.problem = Some((BAD, format!("{e}. Choose the folder the game is installed in, or tick the base game.")));
        } else if r.adding && c.archives == 0 {
            r.problem = Some((WARN, "Tick the parts to add to the installed game.".into()));
        } else if !c.missing.is_empty() {
            let (s, it) = if c.missing.len() == 1 { ("", "it") } else { ("s", "them") };
            r.problem = Some((BAD, format!("Missing file{s}: {}. Download {it} into the repack folder, or untick the part that needs {it}.", c.missing.join(", "))));
        } else if let Some(e) = &c.error {
            r.problem = Some((BAD, format!("The installer's steps can't be run: {e}")));
        } else if !fits {
            r.problem = Some((BAD, format!("Needs {}, but only {} is free on {}", human(c.need), human(free.unwrap_or(0)), drive_of(self.target.trim()))));
        } else {
            // Pressing Install mid-check is safe: the install checks for itself.
            r.can = !self.target.trim().is_empty();
        }
        if r.problem.is_some() {
            // What's wrong is said under the steps.
        } else if r.adding {
            r.caption = format!("adds {} · needs {}", part_labels(&a, &self.selected), human(c.need));
        } else if c.steps > 0 {
            r.caption = format!("needs {} · {}", human(c.need), steps(c.steps));
        } else {
            r.caption = format!("needs {}", human(c.need));
        }
        r
    }

    fn before_install(&mut self, ui: &mut egui::Ui, busy: bool) {
        if self.repack.trim().is_empty() {
            if drop_zone(ui, false).clicked()
                && let Some(dir) = rfd::FileDialog::new().pick_folder().and_then(repack_dir_of)
            {
                self.set_repack(&dir);
            }
            return;
        }
        if self.analyzing.is_some() || (self.analysis.is_none() && Path::new(self.repack.trim()).is_dir()) {
            let h = ui.text_style_height(&egui::TextStyle::Body);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(h));
                ui.label(RichText::new("Reading setup.exe…").weak());
            });
            return;
        }
        let a = match &self.analysis {
            Some(Ok(a)) => a.clone(),
            Some(Err(e)) => {
                ui.colored_label(BAD, e);
                return;
            }
            None => return,
        };

        // While installing, and once that succeeded, the choices can't change any more: one line
        // says what was chosen.
        if busy || self.installed() {
            let mut parts: Vec<String> = a.choices.iter().filter(|c| self.selected.contains(&c.name)).map(|c| c.label.clone()).collect();
            if self.limit_ram {
                parts.push(format!("RAM limited to {} GB", self.ram_limit_gb));
            }
            if !parts.is_empty() {
                ui.add(egui::Label::new(RichText::new(parts.join(" · ")).color(MUTED)).truncate());
            }
            return;
        }

        // What to install. Parts that weren't downloaded are greyed out, as in the repack's own
        // installer; a pick-one group (such as the voice language) gets round boxes.
        let adding = adding_parts(&a, &self.selected);
        if a.choices.is_empty() {
            return;
        }
        let mut toggled: Option<(String, bool, bool)> = None;
        let installed_parts = match &self.check {
            Some(Check { installed: Some(Ok(g)), .. }) if adding => g.parts.clone(),
            _ => BTreeSet::new(),
        };
        card(ui, |ui| {
            ui.label(sb("What to install", 18.0));
            ui.add_space(2.0);
            // Rows 30 px apart (a row is as tall as its tallest part: the tick, not a button).
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 26.0;
            for c in &a.choices {
                ui.horizontal(|ui| {
                    ui.add_space(36.0 * c.name.matches('\\').count() as f32);
                    let on = self.selected.contains(&c.name);
                    let missing = a.not_downloaded.get(&c.name);
                    let explain = |resp: egui::Response| match missing {
                        Some(files) => {
                            let verb = if files.len() == 1 { "isn't" } else { "aren't" };
                            resp.on_disabled_hover_text(format!("Not downloaded: {} {verb} in the repack folder", files.join(", ")))
                        }
                        None if a.base.contains(&c.name) => resp.on_hover_text("Untick to add only the parts below to a game that's already installed"),
                        None => resp,
                    };
                    let tick = Tick { on, label: &c.label, radio: c.exclusive };
                    if explain(ui.add_enabled(missing.is_none(), tick)).clicked() && !(c.exclusive && on) {
                        toggled = Some((c.name.clone(), !on, c.exclusive));
                    }
                    if adding && a.base.contains(&c.name) {
                        ui.label(RichText::new("not reinstalled: adding parts to the installed game").weak());
                    } else if installed_parts.contains(&c.name) {
                        ui.label(RichText::new("already installed").weak());
                    }
                });
            }
        });
        if let Some((name, on, exclusive)) = toggled {
            if on {
                if exclusive {
                    // Only one of an exclusive group (e.g. a language) at a time.
                    let parent = |n: &str| n.rsplit_once('\\').map(|(p, _)| p.to_string()).unwrap_or_default();
                    let group = parent(&name);
                    for other in a.choices.iter().filter(|o| o.exclusive && o.name != name && parent(&o.name) == group) {
                        self.selected.remove(&other.name);
                    }
                }
                self.selected.insert(name);
            } else {
                self.selected.remove(&name);
            }
        }
    }

    /// The options, in one row along the foot of the window, as the repack's own installer
    /// offers them.
    fn options_row(&mut self, ui: &mut egui::Ui) {
        let Some(Ok(a)) = self.analysis.clone() else { return };
        let adding = adding_parts(&a, &self.selected);
        let (shortcuts, menu_entries) = match &a.inno {
            Some(inno) if !adding => {
                let app = Path::new(self.target.trim());
                (ss::desktop_shortcuts(inno, &self.selected, app).len(), ss::start_menu_shortcuts(inno, &self.selected, app).len())
            }
            _ => (0, 0),
        };
        // Runtimes are only offered when this PC lacks something the game needs (most PCs have them all).
        let runtimes = if adding { Vec::new() } else { arc_unpack::runtimes::missing(&a.runtimes) };
        let has_list = a.scan.md5_file.is_some();
        let skip_tip = if has_list {
            "Don't check the downloaded .bin files before installing. Faster; installed files are still checked as they're written."
        } else {
            "This repack has no MD5 list for its .bin files."
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(24.0, 8.0);
            ui.spacing_mut().interact_size.y = 26.0;
            if shortcuts > 0 {
                tick_box(ui, &mut self.create_shortcut, if shortcuts == 1 { "Create a desktop shortcut" } else { "Create desktop shortcuts" });
            }
            if menu_entries > 0 {
                tick_box(ui, &mut self.start_menu, if menu_entries == 1 { "Create a Start menu entry" } else { "Create Start menu entries" });
            }
            let skip = ui.add_enabled(has_list, Tick { on: self.skip_check, label: "Skip archive check", radio: false });
            if skip.clicked() {
                self.skip_check = !self.skip_check;
            }
            skip.on_hover_text(skip_tip);
            if !runtimes.is_empty() {
                let names = arc_unpack::runtimes::labels(&runtimes);
                tick_box(ui, &mut self.install_runtimes, &format!("Install missing runtimes: {names}")).on_hover_text(
                    "This PC doesn't have them, and the game may not start without them. They're downloaded from Microsoft                      (DirectX's installer comes with the repack), checked for Microsoft's signature, and installed silently                      after the game. FitGirl's installer offers the same.",
                );
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let hint = "Tells the decoders to stay within this much RAM and runs one memory-hungry decoder at a time. Slower. A game packed with very large settings can still need more.";
                tick_box(ui, &mut self.limit_ram, "Limit RAM to").on_hover_text(hint);
                ui.add_enabled(self.limit_ram, egui::DragValue::new(&mut self.ram_limit_gb).range(2..=physical_ram_gb()).speed(0.1).suffix(" GB"))
                    .on_hover_text(hint);
            });
        });
    }

    /// The game's name for the repack step, once its repack is read: setup.exe's AppName,
    /// else the repack folder's name.
    fn game_name(&self) -> Option<String> {
        let Some(Ok(a)) = &self.analysis else { return None };
        // Not while the folder box says another folder (until that one is read).
        if self.analyzing.is_some() || self.analyzed.as_deref() != Some(self.repack.trim()) {
            return None;
        }
        let app = a.inno.as_ref().map(|i| i.app.name.trim()).filter(|n| !n.is_empty() && !n.contains('{'));
        app.map(str::to_string).or_else(|| a.repack.file_name().map(|n| n.to_string_lossy().into_owned()))
    }

    /// Whether the window offers to install: a repack was read, nothing is running, and it
    /// hasn't just been installed (picking another folder offers it again).
    fn offers_install(&self) -> bool {
        matches!(&self.analysis, Some(Ok(_))) && self.analyzing.is_none() && self.running.is_none() && !self.installed()
    }

    /// The install's progress: measured in decoded output when it's known (decoders may read
    /// all their input first); otherwise in compressed input.
    fn progress_view(&mut self) -> ProgressView {
        let p = &self.progress;
        let out_done: u64 = p.jobs.values().map(|j| j.out_done.min(j.out_total.max(j.out_done))).sum();
        let by_output = p.total_out > 0 || p.jobs.values().any(|j| j.out_done > 0);
        let (done, total) = if by_output {
            let total: u64 = if p.total_out > 0 { p.total_out } else { p.jobs.values().map(|j| j.out_total).sum() };
            (out_done, total)
        } else {
            let (d, t) = p.jobs.values().fold((0u64, 0u64), |(d, t), j| (d + j.done.min(j.total), t + j.total));
            (d, if p.total_fixed { p.total } else { t.max(p.total) })
        };
        let speed = self.progress.speed(done);
        let p = &self.progress;
        let frac = (done as f64 / total.max(1) as f64).min(0.995);
        let elapsed = p.phase_started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        let cancelled = self.running.as_ref().is_some_and(|r| r.cancel.load(Ordering::Relaxed));
        let (title, sub) = match p.phase.as_str() {
            _ if cancelled => ("Stopping…".to_string(), String::new()),
            "Verifying archives" => ("Checking files".to_string(), "Checking the downloaded files".to_string()),
            "Checking files" => ("Checking files".to_string(), "Checking the installed files".to_string()),
            "Installing" | "Installing game files" => (
                "Installing".to_string(),
                p.step.as_ref().map(|(i, n, l)| format!("Step {i} of {n} · {l}")).unwrap_or_default(),
            ),
            other => (other.to_string(), String::new()),
        };
        let mut rate = Vec::new();
        if let Some(bps) = speed.filter(|b| *b > 0.0) {
            rate.push(format!("{}/s", human(bps as u64)));
        }
        if frac > 0.02 && elapsed > 5.0 && !p.jobs.is_empty() {
            rate.push(format!("about {} left", clock(elapsed * (1.0 - frac) / frac)));
        } else {
            rate.push(format!("{} elapsed", clock(elapsed)));
        }
        ProgressView { title, sub, frac, show_bar: !p.jobs.is_empty() || p.total_fixed, rate: rate.join(" · "), cancelled }
    }

    /// Below the steps while installing: a panel with the step it's on, each decoder's progress,
    /// and the PC's load.
    fn installing(&mut self, ui: &mut egui::Ui, busy: bool) {
        if !busy {
            return;
        }
        let v = self.progress_view();
        let p = &self.progress;
        let (cpu, ram) = (self.cpu, self.ram);
        let mut skip = false;
        card(ui, |ui| {
            ui.label(sb(if v.sub.is_empty() { &v.title } else { &v.sub }, 18.0).color(Color32::WHITE));
            ui.add_space(4.0);
            let running: Vec<&JobView> = p.jobs.values().filter(|j| j.finished.is_none()).collect();
            let finished: Vec<&JobView> = p.jobs.values().filter(|j| j.finished.is_some()).collect();
            for j in &running {
                let (d, t) = if j.out_total > 0 && j.out_done > 0 { (j.out_done, j.out_total) } else { (j.done, j.total) };
                let rate = d as f64 / j.started.elapsed().as_secs_f64().max(0.1);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&j.label).color(TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{}/s", human(rate as u64))).color(MUTED));
                    });
                });
                bar(ui, d as f32 / t.max(1) as f32, 6.0);
                ui.add_space(4.0);
            }
            for j in finished.iter().rev().take(5) {
                match &j.finished {
                    Some((secs, None)) => ui.label(RichText::new(format!("{} done ({})", j.label, duration(*secs))).weak()),
                    Some((_, Some(err))) => ui.colored_label(BAD, format!("{} failed: {}", j.label, err.lines().next().unwrap_or(""))),
                    None => unreachable!(),
                };
            }
            if finished.len() > 5 {
                ui.label(RichText::new(format!("… and {} more finished", finished.len() - 5)).weak());
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("CPU {:.0}% · RAM {} of {}", cpu * 100.0, human(ram.0), human(ram.1))).weak());
                if let Some(r) = &self.running
                    && p.phase == "Verifying archives"
                    && !r.skip_verify.load(Ordering::Relaxed)
                {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        skip = ui.button("Skip archive check").on_hover_text("Stop checking the downloaded files and start installing now.").clicked();
                    });
                }
            });
        });
        if skip && let Some(r) = &self.running {
            r.skip_verify.store(true, Ordering::Relaxed);
        }
    }

    /// Below the steps once an install ended: what it did, what to check, and (when it didn't
    /// succeed, as the install step then offers Install again) how it went.
    fn result(&mut self, ui: &mut egui::Ui) {
        let installed = self.installed();
        let Some(outcome) = &self.outcome else { return };
        match outcome {
            Outcome::Done { report, secs } => {
                let s = &report.summary;
                card(ui, |ui| {
                    if !installed {
                        let (title, color) = if s.cancelled {
                            ("Install stopped".to_string(), WARN)
                        } else {
                            (format!("Finished with {} problem{}", s.problems.len(), if s.problems.len() == 1 { "" } else { "s" }), BAD)
                        };
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 28.0), egui::Sense::hover());
                            ui.painter().circle_filled(rect.center(), 6.0, color);
                            ui.label(sb(title, 20.0).color(Color32::WHITE));
                        });
                    }
                    if !s.cancelled {
                        ui.label(format!(
                            "{} files · {} · {} · {}/s on average",
                            count(s.files_ok + s.files_unverified),
                            human(s.bytes),
                            duration(*secs),
                            human((s.bytes as f64 / secs.max(0.1)) as u64)
                        ));
                    }
                    if report.files_md5 > 0 {
                        status(ui, OK, format!("All {} files match the repack's MD5 list", count(report.files_md5 as u64)));
                    }
                    for p in &s.problems {
                        ui.colored_label(BAD, p);
                    }
                    for n in s.notes.iter().filter(|n| n.contains(install::BACKUP_DIR)) {
                        ui.label(RichText::new(n).weak());
                    }
                    for line in &report.runtimes {
                        ui.colored_label(OK, line);
                    }
                    // Where the shortcuts went, and how to uninstall.
                    let in_menu = |p: &PathBuf| p.to_string_lossy().to_lowercase().contains("\\start menu\\");
                    let places: Vec<&str> = [
                        report.shortcuts_made.iter().any(|p| !in_menu(p)).then_some("on the desktop"),
                        report.shortcuts_made.iter().any(in_menu).then_some("in the Start menu"),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    if !places.is_empty() {
                        status(ui, OK, format!("Shortcut created {}", places.join(" and ")));
                    }
                    if report.uninstaller.is_some() {
                        ui.label(RichText::new("To uninstall it: Settings → Apps, or uninstall.exe in the game folder").color(MUTED));
                    }
                    // (Only when there's a button to show.)
                    if !installed || (!self.desktop_asked && !report.shortcuts.is_empty() && self.shortcut_result.is_none()) {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if !installed && ui.button("Open game folder").clicked() {
                                let _ = std::process::Command::new(arc_unpack::sysdirs::explorer()).arg(self.target.trim()).spawn();
                            }
                            // A desktop shortcut that wasn't asked for can still be made.
                            if installed && !self.desktop_asked && !report.shortcuts.is_empty() && self.shortcut_result.is_none() {
                                let label = if report.shortcuts.len() == 1 { "Create desktop shortcut" } else { "Create desktop shortcuts" };
                                if ui.button(label).clicked() {
                                    self.shortcut_result = Some(make_shortcuts(&report.shortcuts, Path::new(self.target.trim())));
                                }
                            }
                        });
                    }
                    match &self.shortcut_result {
                        Some(Ok(t)) => {
                            ui.colored_label(OK, t);
                        }
                        Some(Err(e)) => {
                            ui.colored_label(BAD, format!("Couldn't create the shortcut: {e}"));
                        }
                        None => {}
                    }
                });
            }
            Outcome::Failed(e) => {
                ui.label(sb("Install failed", 20.0).color(BAD));
                ui.colored_label(BAD, e);
            }
        }
    }
}
