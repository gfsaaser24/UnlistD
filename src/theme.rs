//! Visual language: every colour, radius, type size and button of the app.
//!
//! The default look is a quiet black workspace. The canvas and the sidebar
//! are black, one raised plane (cards, fields, menus) sits a small step above
//! them, and planes are told apart by hairlines and by type weight rather
//! than by fills. One blue marks the primary action, the focus and links;
//! the rest is neutral. Controls answer the press itself: a button's fill
//! changes on hover and on press, and it is drawn a little smaller while
//! held. Floating layers carry one wide black shadow. egui has no blur, so
//! there is no glass: a floating layer is the raised plane with a hairline.
//!
//! The look before this one stays as the "Classic" appearance, with its
//! blue-grey surfaces and red accent; OLED black and YouTube dark are the
//! other two. Inter is used at four weights, and egui draws the interface,
//! including the bundled Lucide icons.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Rect,
    Response, RichText, Sense, Stroke, TextStyle, Ui, Vec2, emath::TSTransform, epaint::Shadow,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

// ------------------------------------------------------------------- palette

// All painting happens on the UI thread, including custom-painted controls.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Appearance {
    /// The default: black, hairlines, one blue.
    #[default]
    RustTube,
    /// The look before it: blue-grey surfaces and a red accent.
    Classic,
    Oled,
    YouTube,
}

thread_local! { static APPEARANCE: std::cell::Cell<Appearance> = const { std::cell::Cell::new(Appearance::RustTube) }; }

impl Appearance {
    pub const ALL: [Appearance; 4] = [Self::RustTube, Self::Classic, Self::Oled, Self::YouTube];

    pub fn key(self) -> &'static str {
        match self {
            Self::RustTube => "rusttube",
            Self::Classic => "classic",
            Self::Oled => "oled",
            Self::YouTube => "youtube",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::RustTube => "RustTube",
            Self::Classic => "Classic",
            Self::Oled => "OLED black",
            Self::YouTube => "YouTube dark",
        }
    }

    /// The appearance a stored key names. Anything else, a missing setting
    /// included, is the default.
    pub fn load(key: &str) -> Self {
        Self::ALL.into_iter().find(|appearance| appearance.key() == key).unwrap_or_default()
    }

    pub fn apply(self, ctx: &egui::Context) {
        APPEARANCE.set(self);
        ctx.set_visuals(visuals());
        ctx.request_repaint();
    }
}

/// One colour of the palette, as 0xRRGGBB for each appearance in the order
/// of `Appearance::ALL`.
macro_rules! tone {
    ($(#[$doc:meta])* $name:ident, $default:expr, $classic:expr, $oled:expr, $youtube:expr) => {
        $(#[$doc])*
        pub fn $name() -> Color32 {
            let rgb: u32 = match APPEARANCE.get() {
                Appearance::RustTube => $default,
                Appearance::Classic => $classic,
                Appearance::Oled => $oled,
                Appearance::YouTube => $youtube,
            };
            Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        }
    };
}

tone!(
    /// The one accent: the primary action, the focus, the playing video's
    /// progress. Never a decoration.
    accent, 0x346bf1, 0xf23b33, 0xf23b33, 0xff0033
);
tone!(
    /// The accent as text or an icon on a dark surface, where the accent
    /// itself is too dark to read: links, a saved bookmark, "Resume at".
    accent_soft, 0x51a2ff, 0xff7466, 0xff7466, 0xff7466
);
tone!(
    /// Text and icons on an accent fill.
    on_accent, 0xffffff, 0x160807, 0x160807, 0x160807
);
tone!(
    /// Window behind everything.
    bg, 0x000000, 0x0f1114, 0x000000, 0x0f0f0f
);
tone!(
    /// Sidebar, player bar, dialogs.
    panel, 0x000000, 0x15181c, 0x000000, 0x0f0f0f
);
tone!(
    /// The raised plane: cards, inputs, menus.
    panel_2, 0x111111, 0x1d2127, 0x0c0c0c, 0x212121
);
tone!(
    /// Hover / selected.
    panel_3, 0x1c1c1c, 0x262b33, 0x191919, 0x303030
);
tone!(surface_active, 0x282828, 0x2f353f, 0x272727, 0x3f3f3f);
tone!(
    /// Hairlines: separators, panel edges, the outline of a quiet button.
    line, 0x232323, 0x2a3038, 0x282828, 0x383838
);
tone!(text, 0xf5f5f5, 0xf2f4f6, 0xf5f5f5, 0xf1f1f1);
tone!(dim, 0xa1a1a1, 0xa9b1bc, 0xababab, 0xaaaaaa);
tone!(dim_2, 0x8f8f8f, 0x6e7784, 0x888888, 0x909090);
pub const DANGER: Color32 = Color32::from_rgb(0xf5, 0x71, 0x7f);
/// Healthy state: the sync tick.
pub const GOOD: Color32 = Color32::from_rgb(0x5e, 0xd6, 0x8c);

// ------------------------------------------------------------------- metrics

/// Controls: buttons, fields, chips, rows.
pub const RADIUS: u8 = 8;
/// Badges and the small marks on a picture.
pub const RADIUS_SMALL: u8 = 4;
/// Cards and pictures.
pub const RADIUS_CARD: u8 = 12;
/// Floating layers: dialogs, large menus, the mini player.
pub const RADIUS_FLOAT: u8 = 16;
/// How small a button is drawn while the pointer holds it down.
const PRESS_SCALE: f32 = 0.97;

/// The one shadow of a floating layer: wide, black and straight down, so
/// the layer sinks into the black behind it instead of glowing.
pub fn float_shadow() -> Shadow {
    Shadow { offset: [0, 16], blur: 40, spread: 0, color: Color32::from_black_alpha(200) }
}
pub const TOP_BAR_HEIGHT: f32 = 56.0;
pub const SIDEBAR_WIDTH: f32 = 240.0;
/// Corner reserved for the custom Windows caption buttons (minimize,
/// maximize/restore, close). The native frame is gone on Windows, so the app
/// draws them and everything else on the right keeps clear of them.
pub const WINDOW_BUTTONS_WIDTH: f32 = 126.0;
pub const WINDOW_BUTTON_WIDTH: f32 = 42.0;

// --------------------------------------------------------------------- fonts

const INTER_400: &[u8] = include_bytes!("../assets/fonts/Inter-400.ttf");
const INTER_500: &[u8] = include_bytes!("../assets/fonts/Inter-500.ttf");
const INTER_600: &[u8] = include_bytes!("../assets/fonts/Inter-600.ttf");
const INTER_700: &[u8] = include_bytes!("../assets/fonts/Inter-700.ttf");

fn family(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, family("Inter Medium"))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, family("Inter SemiBold"))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, family("Inter Bold"))
}

/// Inter for every weight, with egui's own faces kept behind it so scripts and
/// emoji the Latin subset lacks still render.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (key, bytes) in [
        ("inter-400", INTER_400),
        ("inter-500", INTER_500),
        ("inter-600", INTER_600),
        ("inter-700", INTER_700),
    ] {
        fonts
            .font_data
            .insert(key.to_string(), Arc::new(FontData::from_static(bytes)));
    }

    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter-400".to_string());

    for (name, key) in [
        ("Inter Medium", "inter-500"),
        ("Inter SemiBold", "inter-600"),
        ("Inter Bold", "inter-700"),
    ] {
        let mut list = vec![key.to_string()];
        list.extend(fallback.iter().cloned());
        fonts.families.insert(family(name), list);
    }

    ctx.set_fonts(fonts);
}

// --------------------------------------------------------------------- style

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals();
    style.text_styles = [
        (TextStyle::Small, regular(11.5)),
        (TextStyle::Body, regular(14.0)),
        (TextStyle::Button, medium(13.0)),
        (TextStyle::Heading, semibold(22.0)),
        (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size = Vec2::new(40.0, 30.0);

    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 8.0;
    scroll.floating_width = 6.0;
    scroll.handle_min_length = 28.0;
    set_scrollbar_opacity(&mut scroll, 0.0);
    style.spacing.scroll = scroll;

    // Menus and tooltips arrive in 150 ms: long enough to read as arriving,
    // short enough never to be waited for.
    style.animation_time = 0.15;
    ctx.set_style(style);
}

/// Reveal scrollbars only while the user is actively scrolling, then let them
/// disappear again. egui's floating style normally fades one in whenever the
/// pointer enters the scroll area, which leaves the bar visible while merely
/// reading or moving across a page.
pub fn update_scrollbars(ctx: &egui::Context) {
    // Hold the bar just long enough to read as responsive after the last scroll,
    // then ease it out rather than snapping it away.
    const VISIBLE_FOR: f32 = 0.35;
    const FADE_OUT: f32 = 0.25;

    let since_scroll = ctx.input(|input| input.time_since_last_scroll());
    let fade = ((since_scroll - VISIBLE_FOR) / FADE_OUT).clamp(0.0, 1.0);
    // Smoothstep, so there is no visible step where the hold ends or the fade
    // finishes.
    let eased = fade * fade * (3.0 - 2.0 * fade);
    let alpha = 1.0 - eased;

    ctx.style_mut(|style| set_scrollbar_opacity(&mut style.spacing.scroll, alpha));

    if fade >= 1.0 {
        return;
    }
    if fade > 0.0 {
        // Animation frames while the bar is fading out.
        ctx.request_repaint_after(Duration::from_millis(16));
    } else {
        // Asleep while the bar is held, wake once to start the fade.
        ctx.request_repaint_after(Duration::from_secs_f32(VISIBLE_FOR - since_scroll));
    }
}

fn set_scrollbar_opacity(scroll: &mut egui::style::ScrollStyle, alpha: f32) {
    let (background, handle) = (0.4 * alpha, 0.6 * alpha);
    scroll.dormant_background_opacity = 0.0;
    scroll.dormant_handle_opacity = 0.0;
    scroll.active_background_opacity = background;
    scroll.active_handle_opacity = handle;
    scroll.interact_background_opacity = background;
    scroll.interact_handle_opacity = handle;
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = panel();
    // A menu or a dialog is the raised plane with a hairline and one shadow.
    v.window_fill = panel_2();
    v.window_stroke = Stroke::new(1.0_f32, line());
    v.window_shadow = float_shadow();
    v.popup_shadow = float_shadow();
    v.extreme_bg_color = panel_2();
    v.faint_bg_color = panel_2();
    v.override_text_color = Some(text());
    v.hyperlink_color = accent_soft();
    v.selection.bg_fill = accent().gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, accent());

    let radius = CornerRadius::same(RADIUS);
    for widget in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        widget.corner_radius = radius;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0_f32, text());
        widget.expansion = 0.0;
    }
    v.widgets.noninteractive.corner_radius = radius;
    v.widgets.noninteractive.bg_fill = panel();
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, line());
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text());
    v.widgets.inactive.bg_fill = panel_2();
    v.widgets.inactive.weak_bg_fill = panel_2();
    v.widgets.hovered.bg_fill = panel_3();
    v.widgets.hovered.weak_bg_fill = panel_3();
    v.widgets.active.bg_fill = surface_active();
    v.widgets.active.weak_bg_fill = surface_active();
    v.widgets.open.bg_fill = panel_3();
    v.widgets.open.weak_bg_fill = panel_3();

    v.window_corner_radius = CornerRadius::same(RADIUS_FLOAT);
    v.menu_corner_radius = CornerRadius::same(RADIUS_CARD);
    v
}

// -------------------------------------------------------------------- blocks

/// A page's title. Large type is set a little tighter than body type,
/// whose spacing is drawn for small sizes.
pub fn h1(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(semibold(22.0)).extra_letter_spacing(-0.3).color(self::text()));
}

pub fn sub(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(regular(13.0)).color(dim()));
}

/// Sentence-case section heading.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).font(semibold(17.0)).extra_letter_spacing(-0.15).color(self::text()));
    ui.add_space(4.0);
}

/// A bordered region on the canvas.
pub fn panel_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(panel())
        .stroke(Stroke::new(1.0_f32, line()))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::same(16))
}

/// A card: the raised plane with a hairline. Nothing raised goes inside
/// one; a second level is told apart by a hairline or by space.
pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(panel_2())
        .stroke(Stroke::new(1.0_f32, line()))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(16, 14))
}

// ------------------------------------------------------------------- buttons

/// Adds a button through `add` and draws it a little smaller while the
/// pointer holds it down, so the press is felt before the release acts.
/// Only the drawing shrinks: the button keeps its place and its hit area.
fn pressable(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> Response) -> Response {
    // Where the button was held on the frame before. Kept under the place
    // the button takes in its parent, which is the same on every frame; the
    // scope below is entered held or not, so the button's own id is too.
    let slot = ui.next_auto_id().with("held");
    let held_at: Option<egui::Pos2> = ui.data(|data| data.get_temp(slot));
    let transform = match held_at {
        Some(center) => TSTransform::new(center.to_vec2() * (1.0 - PRESS_SCALE), PRESS_SCALE),
        None => TSTransform::IDENTITY,
    };
    let response = ui.with_visual_transform(transform, add).inner;
    let held = response.is_pointer_button_down_on().then(|| response.rect.center());
    if held != held_at {
        ui.data_mut(|data| match held {
            Some(center) => data.insert_temp(slot, center),
            None => data.remove::<egui::Pos2>(slot),
        });
    }
    response
}

/// A button whose fill is `fills` at rest, under the pointer and held.
/// The fills are set on the widget states of a scope: `Button::fill` would
/// fix one fill for all three, and the button would stop answering.
fn tinted_button(ui: &mut Ui, button: egui::Button<'_>, fills: [Color32; 3], stroke: Stroke, radius: u8) -> Response {
    pressable(ui, |ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        let states = [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active];
        for (state, fill) in states.into_iter().zip(fills) {
            state.weak_bg_fill = fill;
            state.bg_stroke = stroke;
            state.corner_radius = CornerRadius::same(radius);
        }
        ui.add(button)
    })
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The fills of a button that rests on `fill`: a step darker under the
/// pointer and another while held.
fn filled(fill: Color32) -> [Color32; 3] {
    [fill, fill.gamma_multiply(0.9), fill.gamma_multiply(0.8)]
}

/// The fills of a button that rests clear: a trace of white that grows
/// under the pointer and while held.
fn clear(rest: u8) -> [Color32; 3] {
    [Color32::from_white_alpha(rest), Color32::from_white_alpha(rest + 10), Color32::from_white_alpha(rest + 20)]
}

/// The primary action of a group: the one accent-filled button in it.
pub fn accent_button(ui: &mut Ui, label: &str) -> Response {
    let text = RichText::new(label).font(medium(13.0)).color(on_accent());
    tinted_button(ui, egui::Button::new(text), filled(accent()), Stroke::NONE, RADIUS)
}

/// Outlined button, the secondary action beside an accent one.
pub fn quiet_button(ui: &mut Ui, label: &str) -> Response {
    quiet_button_wide(ui, label, 0.0)
}

/// A quiet button at least `width` wide, so that buttons of different
/// labels in a column line up.
pub fn quiet_button_wide(ui: &mut Ui, label: &str, width: f32) -> Response {
    let text = RichText::new(label).font(medium(13.0)).color(text());
    let button = egui::Button::new(text).min_size(Vec2::new(width, 0.0));
    tinted_button(ui, button, clear(8), Stroke::new(1.0_f32, line()), RADIUS)
}

pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    let text = RichText::new(label).font(medium(12.5)).color(DANGER);
    let fills = [Color32::TRANSPARENT, DANGER.gamma_multiply(0.12), DANGER.gamma_multiply(0.2)];
    tinted_button(ui, egui::Button::new(text), fills, Stroke::new(1.0_f32, DANGER.gamma_multiply(0.6)), RADIUS)
}

/// One of a row of choices: tabs, filters, the player's quality and speed.
/// The chosen one is a neutral fill, not the accent, which is kept for the
/// action. Both states use one weight, so choosing never shifts the row.
pub fn chip(ui: &mut Ui, selected: bool, label: &str, size: f32, height: f32) -> Response {
    let text = RichText::new(label).font(medium(size)).color(if selected { text() } else { dim() });
    let fills = if selected { clear(28) } else { [Color32::TRANSPARENT, Color32::from_white_alpha(12), Color32::from_white_alpha(22)] };
    let button = egui::Button::new(text).min_size(Vec2::new(0.0, height));
    tinted_button(ui, button, fills, Stroke::NONE, RADIUS)
}

/// Sidebar navigation row: a trace of white under the pointer, a step more
/// while held, and a steady fill on the page that is shown.
pub fn nav_row(ui: &mut Ui, label: &str, active: bool) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());
    let hovered = response.hovered();
    let fill = if response.is_pointer_button_down_on() {
        Some(28)
    } else if active {
        Some(22)
    } else if hovered {
        Some(14)
    } else {
        None
    };
    if let Some(alpha) = fill {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS), Color32::from_white_alpha(alpha));
    }
    ui.painter().text(
        egui::pos2(rect.left() + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        medium(13.5),
        if active || hovered { text() } else { dim() },
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ----------------------------------------------------------------- icon skins

/// The active skin lives in egui's temp data so `paint_icon` stays a free
/// function and every call site picks up a new skin automatically.
const SKIN_DATA_ID: &str = "rusttube.icon-skin";

/// Stable names used by `skin.json` and the built-in Lucide fallback.
pub const ICON_KEYS: &[&str] = &[
    "play",
    "pause",
    "settings",
    "bookmark",
    "bookmark-check",
    "skip-back",
    "skip-forward",
    "volume",
    "volume-muted",
    "fullscreen",
    "exit-fullscreen",
    "back",
    "forward",
    "sidebar",
    "pop-out",
    "pop-in",
    "expand",
    "pin",
    "close",
];

#[derive(Clone)]
pub struct SkinInfo {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
}

#[derive(Deserialize)]
struct SkinManifest {
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    author: String,
    #[serde(default)]
    #[allow(dead_code)]
    version: u32,
    /// Cut the seek number into the PNG instead of drawing it over the glyph.
    #[serde(default)]
    baked_seek_labels: bool,
    #[serde(default)]
    icons: HashMap<String, String>,
}

struct SkinTextures {
    icons: HashMap<&'static str, egui::TextureHandle>,
    baked_seek_labels: bool,
}

/// Pseudo-skin id for the system symbols. Nothing is stored on disk: the
/// macOS build asks AppKit for each symbol and uploads the result as a mask.
pub const SF_SYMBOLS_ID: &str = "sf-symbols";
pub const SF_SYMBOLS_NAME: &str = "SF Symbols (macOS)";

#[cfg(target_os = "macos")]
mod sf_native {
    use super::*;
    use std::ffi::CString;
    use std::os::raw::{c_char, c_uchar};

    extern "C" {
        fn rusttube_render_sf_symbol(
            name: *const c_char,
            size: u32,
            with_check: bool,
            out: *mut c_uchar,
        ) -> bool;
    }

    pub fn render(name: &str, size: u32, with_check: bool) -> Option<egui::ColorImage> {
        let name = CString::new(name).ok()?;
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        let ok = unsafe {
            rusttube_render_sf_symbol(name.as_ptr(), size, with_check, pixels.as_mut_ptr())
        };
        if !ok {
            return None;
        }
        let pixels = pixels
            .chunks_exact(4)
            .map(|pixel| Color32::from_white_alpha(pixel[3]))
            .collect();
        Some(egui::ColorImage::new(
            [size as usize, size as usize],
            pixels,
        ))
    }
}

fn read_manifest(dir: &Path) -> Result<SkinManifest, String> {
    let path = dir.join("skin.json");
    let text = std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    let manifest: SkinManifest =
        serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
    if manifest.name.trim().is_empty() {
        return Err(format!("{}: name is empty", path.display()));
    }
    Ok(manifest)
}

fn icon_file(dir: &Path, file: &str) -> Result<PathBuf, String> {
    let relative = Path::new(file);
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("icon path must stay inside the skin: {file}"));
    }
    Ok(dir.join(relative))
}

/// Every folder with a readable `skin.json`. The folder name is the id stored
/// in settings; renaming it after selection falls back to the built-in set
/// until it is picked again.
pub fn scan_skins(dir: &Path) -> Vec<SkinInfo> {
    let _ = std::fs::create_dir_all(dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut skins = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if let Ok(manifest) = read_manifest(&path) {
            skins.push(SkinInfo {
                id: entry.file_name().to_string_lossy().into_owned(),
                name: manifest.name,
                dir: path,
            });
        }
    }
    skins.sort_by_key(|skin| skin.name.to_lowercase());
    skins
}

/// Load a skin's PNG masks into textures and make it the active icon set.
/// Missing or unknown entries fall back to the bundled glyphs, so a partial
/// skin is still usable.
pub fn install_skin(ctx: &egui::Context, dir: &Path) -> Result<String, String> {
    let manifest = read_manifest(dir)?;
    let mut icons = HashMap::new();
    for (key, file) in &manifest.icons {
        let Some(key) = ICON_KEYS.iter().copied().find(|known| known == key) else {
            continue;
        };
        let path = icon_file(dir, file)?;
        let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let pixels = image::load_from_memory(&bytes)
            .map_err(|err| format!("{}: {err}", path.display()))?
            .to_rgba8();
        let mask = egui::ColorImage::new(
            [pixels.width() as usize, pixels.height() as usize],
            pixels
                .pixels()
                .map(|pixel| Color32::from_white_alpha(pixel[3]))
                .collect(),
        );
        let texture = ctx.load_texture(
            format!("skin:{}:{key}", dir.display()),
            mask,
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        icons.insert(key, texture);
    }
    if icons.is_empty() {
        return Err("no usable icons in skin".to_string());
    }
    let name = manifest.name;
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(SKIN_DATA_ID),
            Arc::new(SkinTextures {
                icons,
                baked_seek_labels: manifest.baked_seek_labels,
            }),
        );
    });
    Ok(name)
}

#[cfg(target_os = "macos")]
pub fn install_sf_symbols(ctx: &egui::Context) -> Result<String, String> {
    const MAP: &[(&str, &str, bool)] = &[
        ("play", "play.fill", false),
        ("pause", "pause.fill", false),
        ("settings", "ellipsis", false),
        ("bookmark", "bookmark.fill", false),
        ("bookmark-check", "bookmark.fill", true),
        ("skip-back", "gobackward.10", false),
        ("skip-forward", "goforward.10", false),
        ("volume", "speaker.wave.2.fill", false),
        ("volume-muted", "speaker.slash.fill", false),
        ("fullscreen", "arrow.up.left.and.arrow.down.right", false),
        ("exit-fullscreen", "arrow.down.right.and.arrow.up.left", false),
        ("back", "chevron.left", false),
        ("forward", "chevron.right", false),
        ("sidebar", "line.3.horizontal", false),
    ];

    let mut icons = HashMap::new();
    for (key, symbol, with_check) in MAP {
        let Some(mask) = sf_native::render(symbol, 192, *with_check) else {
            eprintln!("sf symbols: {symbol} unavailable");
            continue;
        };
        let texture = ctx.load_texture(
            format!("sf-symbol:{key}"),
            mask,
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        icons.insert(*key, texture);
    }
    if icons.is_empty() {
        return Err("SF Symbols are unavailable on this macOS version".to_string());
    }
    let missing: Vec<&str> = ICON_KEYS
        .iter()
        .copied()
        .filter(|key| !icons.contains_key(key))
        .collect();
    if !missing.is_empty() {
        eprintln!("sf symbols: missing {missing:?}");
    }
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(SKIN_DATA_ID),
            Arc::new(SkinTextures {
                icons,
                baked_seek_labels: true,
            }),
        );
    });
    Ok(SF_SYMBOLS_NAME.to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn install_sf_symbols(_ctx: &egui::Context) -> Result<String, String> {
    Err("SF Symbols are only available on macOS".to_string())
}

pub fn clear_skin(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<Arc<SkinTextures>>(egui::Id::new(SKIN_DATA_ID)));
}

// --------------------------------------------------------------------- icons

/// Small monochrome transport/status icons painted with shapes.
#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Settings,
    Bookmark,
    BookmarkCheck,
    Pause,
    Back,
    Forward,
    SkipBack,
    SkipForward,
    Sidebar,
    Volume,
    VolumeMuted,
    Fullscreen,
    ExitFullscreen,
    /// Moves the picture to its own window.
    PopOut,
    /// Brings the picture from its window back into the app.
    PopIn,
    /// Back to the video's page from the mini player.
    Expand,
    /// Keeps the pop-out window above other windows.
    Pin,
    /// Closes a player surface.
    Close,
}

impl Icon {
    /// Key used by skin manifests. Keep these stable: they are the public
    /// contract between the app and any icon pack.
    pub fn key(self) -> &'static str {
        match self {
            Icon::Play => "play",
            Icon::Pause => "pause",
            Icon::Settings => "settings",
            Icon::Bookmark => "bookmark",
            Icon::BookmarkCheck => "bookmark-check",
            Icon::SkipBack => "skip-back",
            Icon::SkipForward => "skip-forward",
            Icon::Volume => "volume",
            Icon::VolumeMuted => "volume-muted",
            Icon::Fullscreen => "fullscreen",
            Icon::ExitFullscreen => "exit-fullscreen",
            Icon::Back => "back",
            Icon::Forward => "forward",
            Icon::Sidebar => "sidebar",
            Icon::PopOut => "pop-out",
            Icon::PopIn => "pop-in",
            Icon::Expand => "expand",
            Icon::Pin => "pin",
            Icon::Close => "close",
        }
    }
}

/// Bright primary transport control: a solid disc that stays legible over
/// bright video frames.
pub fn player_primary_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let fill = if response.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgb(0xe8, 0xec, 0xf1)
    };
    ui.painter()
        .circle_filled(rect.center(), size * 0.5, fill);
    paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(24.0)), &icon, bg());
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Quiet utility control for the video overlay: white glyph, translucent
/// circular hover, no opaque widget background.
pub fn player_icon_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let color = if matches!(icon, Icon::BookmarkCheck) {
        accent_soft()
    } else {
        text()
    };
    if response.hovered() || response.has_focus() {
        ui.painter().circle_filled(
            rect.center(),
            size * 0.5,
            Color32::from_white_alpha(28),
        );
    }
    let glyph = if matches!(icon, Icon::SkipBack | Icon::SkipForward) {
        28.0
    } else {
        24.0
    };
    paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(glyph)), &icon, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Small chip used for the quality and speed choices in the playback menu.
pub fn choice_chip(ui: &mut Ui, selected: bool, label: &str) -> Response {
    chip(ui, selected, label, 11.5, 24.0)
}

pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: &Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    use Icon::*;

    let skin = painter
        .ctx()
        .data(|data| data.get_temp::<Arc<SkinTextures>>(egui::Id::new(SKIN_DATA_ID)));
    if let Some(skin) = &skin {
        if let Some(texture) = skin.icons.get(icon.key()) {
            paint_texture(painter, rect, texture, color);
            if matches!(icon, SkipBack | SkipForward) && !skin.baked_seek_labels {
                paint_seek_number(painter, rect, color);
            }
            return;
        }
    }

    let asset = match icon {
        Play => Some(("play", &include_bytes!("../assets/lucide/play.png")[..])),
        Pause => Some(("pause", &include_bytes!("../assets/lucide/pause.png")[..])),
        Settings => Some(("settings", &include_bytes!("../assets/lucide/settings.png")[..])),
        Bookmark => Some(("bookmark", &include_bytes!("../assets/lucide/bookmark.png")[..])),
        BookmarkCheck => Some(("bookmark-check", &include_bytes!("../assets/lucide/bookmark-check.png")[..])),
        SkipBack => Some(("rotate-ccw", &include_bytes!("../assets/lucide/rotate-ccw.png")[..])),
        SkipForward => Some(("rotate-cw", &include_bytes!("../assets/lucide/rotate-cw.png")[..])),
        Volume => Some(("volume-2", &include_bytes!("../assets/lucide/volume-2.png")[..])),
        VolumeMuted => Some(("volume-x", &include_bytes!("../assets/lucide/volume-x.png")[..])),
        Fullscreen => Some(("maximize", &include_bytes!("../assets/lucide/maximize.png")[..])),
        ExitFullscreen => Some(("minimize", &include_bytes!("../assets/lucide/minimize.png")[..])),
        PopOut => Some(("picture-in-picture-2", &include_bytes!("../assets/lucide/picture-in-picture-2.png")[..])),
        PopIn => Some(("picture-in-picture", &include_bytes!("../assets/lucide/picture-in-picture.png")[..])),
        Expand => Some(("maximize-2", &include_bytes!("../assets/lucide/maximize-2.png")[..])),
        Pin => Some(("pin", &include_bytes!("../assets/lucide/pin.png")[..])),
        Close => Some(("x", &include_bytes!("../assets/lucide/x.png")[..])),
        Back | Forward | Sidebar => None,
    };
    if let Some((name, bytes)) = asset {
        let ctx = painter.ctx();
        let id = egui::Id::new(("lucide", name));
        let cached = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id));
        let texture = cached.unwrap_or_else(|| {
            let pixels = image::load_from_memory(bytes).expect("bundled Lucide PNG").to_rgba8();
            let mask = egui::ColorImage::new(
                [pixels.width() as usize, pixels.height() as usize],
                pixels.pixels().map(|pixel| Color32::from_white_alpha(pixel[3])).collect(),
            );
            let texture = ctx.load_texture(
                name,
                mask,
                egui::TextureOptions::LINEAR
                    .with_mipmap_mode(Some(egui::TextureFilter::Linear)),
            );
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
        paint_texture(painter, rect, &texture, color);
        if matches!(icon, SkipBack | SkipForward) {
            paint_seek_number(painter, rect, color);
        }
        return;
    }
    match icon {
        Icon::Back => {
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x + s * 0.25, c.y - s * 0.4),
                    egui::pos2(c.x - s * 0.25, c.y),
                    egui::pos2(c.x + s * 0.25, c.y + s * 0.4),
                ],
                Stroke::new(1.8_f32, color),
            ));
        }
        Icon::Forward => {
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x - s * 0.25, c.y - s * 0.4),
                    egui::pos2(c.x + s * 0.25, c.y),
                    egui::pos2(c.x - s * 0.25, c.y + s * 0.4),
                ],
                Stroke::new(1.8_f32, color),
            ));
        }
        Icon::Sidebar => {
            for offset in [-0.32, 0.0, 0.32] {
                painter.rect_filled(
                    Rect::from_min_size(
                        egui::pos2(c.x - s * 0.36, c.y + s * offset - s * 0.05),
                        Vec2::new(s * 0.72, s * 0.1),
                    ),
                    CornerRadius::same(1),
                    color,
                );
            }
        }
        _ => unreachable!("player icons have bundled assets"),
    }
}

/// Caption glyphs for the window controls. Painted rather than taken from an
/// icon pack: they are chrome, not player icons, so a skin must not change a
/// close button into something else.
#[derive(Clone, Copy)]
pub enum WindowGlyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

pub fn paint_window_glyph(
    painter: &egui::Painter,
    rect: Rect,
    glyph: WindowGlyph,
    color: Color32,
) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    let stroke = Stroke::new(1.2_f32, color);
    match glyph {
        WindowGlyph::Minimize => {
            painter.line_segment(
                [
                    egui::pos2(c.x - s, c.y + s * 0.3),
                    egui::pos2(c.x + s, c.y + s * 0.3),
                ],
                stroke,
            );
        }
        WindowGlyph::Maximize => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(s * 1.6)),
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        WindowGlyph::Restore => {
            let back = Rect::from_min_size(
                egui::pos2(c.x - s * 0.85, c.y - s * 0.8),
                Vec2::splat(s * 1.35),
            );
            let front = Rect::from_min_size(
                egui::pos2(c.x - s * 0.5, c.y - s * 0.35),
                Vec2::splat(s * 1.35),
            );
            // Only the top and right of the back square show, the way the
            // Windows restore glyph overlaps its two frames.
            painter.line_segment([back.left_top(), back.right_top()], stroke);
            painter.line_segment([back.right_top(), back.right_bottom()], stroke);
            painter.rect_stroke(
                front,
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        WindowGlyph::Close => {
            painter.line_segment(
                [
                    egui::pos2(c.x - s * 0.6, c.y - s * 0.6),
                    egui::pos2(c.x + s * 0.6, c.y + s * 0.6),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + s * 0.6, c.y - s * 0.6),
                    egui::pos2(c.x - s * 0.6, c.y + s * 0.6),
                ],
                stroke,
            );
        }
    }
}

/// Draw a tinted glyph mask, snapped to the physical pixel grid so a 24 px
/// icon stays crisp on a 100% display.
fn paint_texture(
    painter: &egui::Painter,
    rect: Rect,
    texture: &egui::TextureHandle,
    color: Color32,
) {
    let c = rect.center();
    let ppp = painter.ctx().pixels_per_point();
    let pixel = |value: f32| (value * ppp).round() / ppp;
    let snapped = Rect::from_center_size(
        egui::pos2(pixel(c.x), pixel(c.y)),
        Vec2::splat(pixel(rect.width().min(rect.height()))),
    );
    painter.image(
        texture.id(),
        snapped,
        Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        color,
    );
}

fn paint_seek_number(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let ppp = painter.ctx().pixels_per_point();
    let pixel = |value: f32| (value * ppp).round() / ppp;
    painter.text(
        egui::pos2(pixel(c.x), pixel(c.y + 1.0)),
        Align2::CENTER_CENTER,
        "10",
        semibold(10.0),
        color,
    );
}

/// Rounded placeholder used while a thumbnail downloads (or when it failed).
pub fn placeholder_thumbnail(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, CornerRadius::same(RADIUS), panel_2());
    paint_icon(
        painter,
        Rect::from_center_size(rect.center(), Vec2::splat(28.0)),
        &Icon::Play,
        dim_2(),
    );
}

/// Progress bar with rounded ends. Returns the response, track, and the target
/// fraction while the user is pressing or dragging, so callers can seek to an
/// absolute position instead of accumulating relative seeks.
pub fn progress(
    ui: &mut Ui,
    width: f32,
    fraction: f32,
    height: f32,
    hovered_fill: Color32,
) -> (Response, Rect, Option<f32>) {
    let width = width.max(1.0);
    // Give the bar a generous invisible hit area so it is easy to grab, but
    // keep the resting line hairline-thin and let it grow under the pointer.
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click_and_drag());
    let active = response.hovered() || response.dragged();
    let hover = ui.ctx().animate_bool_with_time(response.id.with("grip"), active || response.has_focus(), 0.12);
    let thickness = height + 2.0 * hover;
    let line = Rect::from_center_size(rect.center(), Vec2::new(width, thickness));
    let target = response.interact_pointer_pos().and_then(|pos| {
        (width > 0.0).then(|| ((pos.x - line.left()) / width).clamp(0.0, 1.0))
    });
    let shown = target.unwrap_or(fraction).clamp(0.0, 1.0);
    let radius = CornerRadius::same((thickness * 0.5).round() as u8);
    ui.painter()
        .rect_filled(line, radius, Color32::from_white_alpha(46));
    let filled = Rect::from_min_size(line.min, Vec2::new(width * shown, thickness));
    if shown > 0.0 {
        ui.painter().rect_filled(filled, radius, hovered_fill);
    }
    if hover > 0.0 {
        ui.painter().circle_filled(
            egui::pos2(filled.right(), line.center().y), 6.0 * hover, text(),
        );
    }
    if response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (
        response.on_hover_cursor(egui::CursorIcon::PointingHand),
        line,
        target,
    )
}

// ----------------------------------------------------------------- formatting

pub fn format_clock(total: f64) -> String {
    let value = total.max(0.0).round() as i64;
    let h = value / 3600;
    let m = (value % 3600) / 60;
    let s = value % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_long(seconds: i64) -> String {
    let value = seconds.max(0);
    let h = value / 3600;
    let m = (value % 3600) / 60;
    if h >= 100 {
        format!("{h}h")
    } else if h > 0 {
        if m > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{h}h")
        }
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{value}s")
    }
}

pub fn format_compact(value: u64) -> String {
    if value >= 1_000_000_000 {
        format!("{:.1}B", value as f64 / 1_000_000_000.0)
    } else if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}K", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

pub fn format_relative(ms: i64) -> String {
    if ms <= 0 {
        return "unknown".into();
    }
    let diff = (chrono::Utc::now().timestamp_millis() - ms).max(0);
    let minutes = diff / 60_000;
    if minutes < 1 {
        return "just now".into();
    }
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days}d ago");
    }
    let months = days / 30;
    if months < 12 {
        return format!("{months}mo ago");
    }
    format!("{}y ago", months / 12)
}

// ------------------------------------------------------------------ motion

/// Ease-out curve for the thumbnail-to-player animation: quick departure,
/// long settle, which reads as deliberate rather than mechanical.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Slow, steady, slow. Unlike `ease_out_cubic` this starts at zero velocity,
/// so a panel that is already large on screen does not jump a quarter of the
/// way open on its very first frame.
pub fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Interpolate both corners, so a rect can grow from a thumbnail to the player.
pub fn lerp_rect(from: Rect, to: Rect, t: f32) -> Rect {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Rect::from_min_max(
        egui::pos2(mix(from.min.x, to.min.x), mix(from.min.y, to.min.y)),
        egui::pos2(mix(from.max.x, to.max.x), mix(from.max.y, to.max.y)),
    )
}

pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .take(2)
        .filter_map(|part| part.chars().next())
        .collect::<String>()
        .to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_keeps_pointing_hand_while_dragging_off_track() {
        let ctx = egui::Context::default();
        let mut track = Rect::NOTHING;
        let mut frame = |events| {
            ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    track = progress(ui, 200.0, 0.3, 3.0, accent()).0.rect;
                });
            }).platform_output.cursor_icon
        };
        // The first widget begins at the default panel margin.
        frame(vec![]);
        let inside = egui::pos2(50.0, 20.0);
        let outside = egui::pos2(110.0, 65.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(frame(vec![egui::Event::PointerMoved(inside)]), egui::CursorIcon::PointingHand);
        frame(vec![button(inside, true)]);
        assert_eq!(frame(vec![egui::Event::PointerMoved(outside)]), egui::CursorIcon::PointingHand);
        assert_eq!(frame(vec![button(outside, false)]), egui::CursorIcon::Default);
        assert!(track.contains(inside) && !track.contains(outside));
    }

    #[test]
    fn ease_out_cubic_is_clamped_and_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(-2.0), 0.0);
        assert_eq!(ease_out_cubic(3.0), 1.0);
        let mut previous = 0.0;
        for step in 0..=20 {
            let value = ease_out_cubic(step as f32 / 20.0);
            assert!(value >= previous, "curve must not go backwards");
            previous = value;
        }
        // Fast departure, long settle: halfway through time is most of the way.
        assert!(ease_out_cubic(0.5) > 0.8);
    }

    #[test]
    fn smoothstep_is_symmetric_and_starts_at_rest() {
        assert_eq!(smoothstep(0.0), 0.0);
        assert_eq!(smoothstep(1.0), 1.0);
        assert!((smoothstep(0.5) - 0.5).abs() < 1e-6);
        // Almost nothing happens in the first frame, which is what stops the
        // drawer from looking like it was simply switched on.
        assert!(smoothstep(0.1) < 0.04);
        assert!(smoothstep(0.9) > 0.96);
        let mut previous = 0.0;
        for step in 0..=20 {
            let value = smoothstep(step as f32 / 20.0);
            assert!(value >= previous, "curve must not go backwards");
            previous = value;
        }
    }

    #[test]
    fn skin_manifest_loads_known_icons_and_ignores_unknown_ones() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rusttube-skin-{}-{stamp}", std::process::id()));
        let dir = root.join("reel");
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 255, 255, 255]))
            .save(dir.join("play.png"))
            .unwrap();
        std::fs::write(
            dir.join("skin.json"),
            r#"{"name":"Test Reel","baked_seek_labels":true,"icons":{"play":"play.png","not-a-real-icon":"missing.png"}}"#,
        )
        .unwrap();

        let skins = scan_skins(&root);
        assert_eq!(skins.len(), 1);
        assert_eq!(skins[0].name, "Test Reel");
        assert!(icon_file(&dir, "../play.png").is_err());

        let ctx = egui::Context::default();
        assert_eq!(install_skin(&ctx, &dir).unwrap(), "Test Reel");
        let active = ctx
            .data(|data| data.get_temp::<Arc<SkinTextures>>(egui::Id::new(SKIN_DATA_ID)))
            .expect("skin installed");
        assert!(active.icons.contains_key("play"));
        assert!(active.baked_seek_labels);

        clear_skin(&ctx);
        assert!(ctx
            .data(|data| data.get_temp::<Arc<SkinTextures>>(egui::Id::new(SKIN_DATA_ID)))
            .is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sf_symbols_render_and_install() {
        let ctx = egui::Context::default();
        assert!(install_sf_symbols(&ctx).is_ok());
        let active = ctx
            .data(|data| data.get_temp::<Arc<SkinTextures>>(egui::Id::new(SKIN_DATA_ID)))
            .expect("SF Symbols installed");
        assert!(active.icons.contains_key("play"));
        assert!(active.icons.contains_key("skip-back"));
        assert!(active.icons.contains_key("bookmark-check"));
        assert!(active.baked_seek_labels);
        clear_skin(&ctx);
    }

    #[test]
    fn lerp_rect_starts_at_the_thumbnail_and_ends_at_the_player() {
        let from = Rect::from_min_size(egui::pos2(10.0, 20.0), Vec2::new(200.0, 112.0));
        let to = Rect::from_min_size(egui::pos2(40.0, 60.0), Vec2::new(800.0, 450.0));
        assert_eq!(lerp_rect(from, to, 0.0), from);
        assert_eq!(lerp_rect(from, to, 1.0), to);
        assert_eq!(lerp_rect(from, to, -1.0), from);
        assert_eq!(lerp_rect(from, to, 9.0), to);
        let mid = lerp_rect(from, to, 0.5);
        assert!(mid.width() > from.width() && mid.width() < to.width());
        assert!(mid.min.x > from.min.x && mid.min.x < to.min.x);
    }


}

