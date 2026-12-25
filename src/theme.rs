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
//! other two. Inter is used at three weights, and egui draws the interface,
//! including the bundled Lucide icons.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Rect,
    RectAlign, Response, RichText, Sense, Stroke, TextStyle, Ui, Vec2, WidgetText, emath::TSTransform,
    epaint::Shadow,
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
    UnlistD,
    /// The look before it: blue-grey surfaces and a red accent.
    Classic,
    UnlistDLight,
    Oled,
    YouTube,
}

thread_local! { static APPEARANCE: std::cell::Cell<Appearance> = const { std::cell::Cell::new(Appearance::UnlistD) }; }

impl Appearance {
    pub const ALL: [Appearance; 5] = [Self::UnlistD, Self::UnlistDLight, Self::Classic, Self::Oled, Self::YouTube];

    pub fn key(self) -> &'static str {
        match self {
            Self::UnlistD => "unlistd",
            Self::Classic => "classic",
            Self::UnlistDLight => "unlistd-light",
            Self::Oled => "oled",
            Self::YouTube => "youtube",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::UnlistD => "UnlistD",
            Self::Classic => "Classic",
            Self::UnlistDLight => "UnlistD Light",
            Self::Oled => "OLED black",
            Self::YouTube => "YouTube dark",
        }
    }

    /// The appearance a stored key names. Anything else, a missing setting
    /// included, is the default.
    pub fn load(key: &str) -> Self {
        // The default look was stored as "rusttube" before the app was renamed.
        if key == "rusttube" {
            return Self::UnlistD;
        }
        Self::ALL.into_iter().find(|appearance| appearance.key() == key).unwrap_or_default()
    }

    pub fn apply(self, ctx: &egui::Context) {
        APPEARANCE.set(self);
        ctx.set_visuals(visuals());
        ctx.request_repaint();
    }
}

/// One colour of the palette, expressed as 0xRRGGBB per appearance.
macro_rules! tone {
    ($(#[$doc:meta])* $name:ident, $default:expr, $classic:expr, $oled:expr, $youtube:expr, $light:expr) => {
        $(#[$doc])*
        pub fn $name() -> Color32 {
            let rgb: u32 = match APPEARANCE.get() {
                Appearance::UnlistD => $default,
                Appearance::Classic => $classic,
                Appearance::Oled => $oled,
                Appearance::YouTube => $youtube,
                Appearance::UnlistDLight => $light,
            };
            Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        }
    };
}

tone!(
    /// The one accent: the primary action, the focus, the playing video's
    /// progress. Never a decoration.
    accent, 0x346bf1, 0xf23b33, 0xf23b33, 0xff0033, 0x2357cf
);
tone!(
    /// The accent as text or an icon on a dark surface, where the accent
    /// itself is too dark to read: links, a saved bookmark, "Resume at".
    accent_soft, 0x51a2ff, 0xff7466, 0xff7466, 0xff7466, 0x194bb1
);
tone!(
    /// Text and icons on an accent fill.
    on_accent, 0xffffff, 0x160807, 0x160807, 0x160807, 0xffffff
);
tone!(
    /// Window behind everything.
    bg, 0x000000, 0x0f1114, 0x000000, 0x0f0f0f, 0xf5f7fa
);
tone!(
    /// Sidebar, player bar, dialogs.
    panel, 0x000000, 0x15181c, 0x000000, 0x0f0f0f, 0xf5f7fa
);
tone!(
    /// The raised plane: cards, inputs, menus.
    panel_2, 0x111111, 0x1d2127, 0x0c0c0c, 0x212121, 0xffffff
);
tone!(
    /// Hover / selected.
    panel_3, 0x1c1c1c, 0x262b33, 0x191919, 0x303030, 0xe8edf4
);
tone!(surface_active, 0x282828, 0x2f353f, 0x272727, 0x3f3f3f, 0xdce4ef);
tone!(
    /// Hairlines: separators, panel edges, the outline of a quiet button.
    line, 0x232323, 0x2a3038, 0x282828, 0x383838, 0xcbd4e0
);
tone!(
    /// The edge of a control that has no label of its own to show it: a
    /// tick box, a slider's rail. Unlike a hairline it must read at 3 to 1
    /// on the raised plane and on the canvas.
    edge, 0x6b6b6b, 0x7a8593, 0x6b6b6b, 0x737373, 0x737f8e
);
tone!(text, 0xf5f5f5, 0xf2f4f6, 0xf5f5f5, 0xf1f1f1, 0x101827);
tone!(
    /// Running text read at length, a rendered note: a shade under the
    /// white of its headings and bold words, so those stand out.
    prose, 0xd4d4d4, 0xd0d5dc, 0xd4d4d4, 0xd4d4d4, 0x202a3a
);
tone!(dim, 0xa1a1a1, 0xa9b1bc, 0xababab, 0xaaaaaa, 0x273445);
tone!(dim_2, 0x8f8f8f, 0x6e7784, 0x888888, 0x909090, 0x4d5b6e);
tone!(danger, 0xf5717f, 0xf5717f, 0xf5717f, 0xf5717f, 0xa51e32);
/// The fill under a destructive window control, the way Windows draws its
/// close button: dark enough for a white glyph to read on it.
pub const DANGER_FILL: Color32 = Color32::from_rgb(0xc4, 0x2b, 0x1c);
// Healthy state: the sync tick.
tone!(good, 0x5ed68c, 0x5ed68c, 0x5ed68c, 0x5ed68c, 0x17673c);
/// Glyphs and marks drawn over a picture, which is never one of the app's
/// surfaces, so they are white in every appearance.
pub const ON_MEDIA: Color32 = Color32::WHITE;

/// Black laid over a picture so controls on it stay legible: `strength` is
/// the alpha, 0 to 255. A picture is not a surface of the palette, so these
/// shades are the one place black is mixed in.
pub fn scrim(strength: u8) -> Color32 {
    Color32::from_black_alpha(strength)
}

/// The hairline at the edge of something floating over a picture.
pub fn media_line() -> Color32 {
    Color32::from_white_alpha(46)
}

/// A trace of white over a surface: the hover and held fills of quiet
/// controls and the neutral fill of a chosen tab, chip or row.
pub fn tint(alpha: u8) -> Color32 {
    if APPEARANCE.get() == Appearance::UnlistDLight {
        Color32::from_black_alpha(alpha)
    } else {
        Color32::from_white_alpha(alpha)
    }
}

/// How much of the accent selected text is laid on: 40 percent over the
/// canvas or the raised plane. In every appearance white text keeps at
/// least 9 to 1 on it, running text 6.7 to 1 and dim text 4.5 to 1, and the
/// band stands out from the surface at about 1.5 to 1. More would take dim
/// text under 4.5 to 1.
const TEXT_SELECTION_ALPHA: f32 = 0.4;

/// The highlight behind selected text: a tint of the accent, under text
/// that keeps its own colour.
pub fn text_selection() -> Color32 {
    let alpha = if APPEARANCE.get() == Appearance::UnlistDLight { 0.28 } else { TEXT_SELECTION_ALPHA };
    accent().gamma_multiply(alpha)
}

/// Inside a combo box's list: its chosen entry gets the neutral fill of a
/// chosen item, not the accent tint egui would take from the selection
/// colour, which is kept for selected text.
pub fn neutral_choices(ui: &mut Ui) {
    ui.visuals_mut().selection.bg_fill = tint(TINT_HELD);
}

/// Fills of quiet rows and controls: under the pointer, a chosen one, held.
pub const TINT_HOVER: u8 = 14;
pub const TINT_SELECTED: u8 = 22;
pub const TINT_HELD: u8 = 30;

// ------------------------------------------------------------------- metrics

/// Controls: buttons, fields, chips, rows.
pub const RADIUS: u8 = 8;
/// Badges and the small marks on a picture.
pub const RADIUS_SMALL: u8 = 4;
/// Cards and pictures.
pub const RADIUS_CARD: u8 = 12;
/// Floating layers: dialogs, large menus, the mini player.
pub const RADIUS_FLOAT: u8 = 16;
/// Tooltips, and the small menus egui draws itself: a combo box's list, a
/// context menu, a submenu. Under a third of a one-line tooltip's height,
/// so it reads as a soft box, not a pill with its text against the ends.
pub const RADIUS_POPUP: u8 = 6;
/// The room around a tooltip's text, and inside egui's small menus: more
/// at the sides than above and below, as a line of text needs.
pub const POPUP_MARGIN: Margin = Margin::symmetric(10, 6);
/// The widest a tooltip grows before its text wraps: about 45 characters of
/// body text, a line read at a glance. egui's 500 turned a long tooltip
/// into a wide, flat strip.
pub const TOOLTIP_WIDTH: f32 = 320.0;
/// How small a button is drawn while the pointer holds it down.
const PRESS_SCALE: f32 = 0.97;
/// The keyboard focus ring: two points of the accent, inside the control.
const FOCUS_RING: f32 = 2.0;

/// The spacing scale: every gap and padding is one of these.
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;

/// Height of a compact control: chips, tab rows, small buttons.
pub const CONTROL_HEIGHT: f32 = 30.0;
/// The padding inside a text field: room around the text on the 4-point scale.
pub const FIELD_MARGIN: Vec2 = Vec2::new(8.0, 6.0);
/// Height of a row in the sidebar or a menu.
pub const ROW_HEIGHT: f32 = 36.0;

/// How long a menu or a tooltip takes to arrive.
pub const POP_SECONDS: f32 = 0.15;
/// How long a panel, a toast or the mini player takes to arrive.
pub const PANEL_SECONDS: f32 = 0.24;

/// The one shadow of a floating layer: wide, black and straight down, so
/// the layer sinks into the black behind it instead of glowing.
pub fn float_shadow() -> Shadow {
    Shadow { offset: [0, 16], blur: 40, spread: 0, color: Color32::from_black_alpha(if APPEARANCE.get() == Appearance::UnlistDLight { 48 } else { 200 }) }
}

/// The shadow of a tooltip or a small menu: short and close. egui widens a
/// shadow's corners by half its blur, and on a shape shorter than that the
/// corners cross: `float_shadow` under a one-line tooltip drew diagonal
/// streaks from its corners and a smear over the picture below. This one
/// fits: `RADIUS_POPUP` and half the blur stay within half a tooltip's
/// height, which a test keeps true.
pub fn popup_shadow() -> Shadow {
    Shadow { offset: [0, 4], blur: 12, spread: 0, color: Color32::from_black_alpha(if APPEARANCE.get() == Appearance::UnlistDLight { 28 } else { 150 }) }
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

/// Inter for every weight, with egui's own faces kept behind it so scripts and
/// emoji the Latin subset lacks still render.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (key, bytes) in [
        ("inter-400", INTER_400),
        ("inter-500", INTER_500),
        ("inter-600", INTER_600),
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
        (TextStyle::Small, regular(11.0)),
        (TextStyle::Body, regular(14.0)),
        (TextStyle::Button, medium(13.0)),
        (TextStyle::Heading, semibold(22.0)),
        (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size = Vec2::new(40.0, 30.0);
    // egui draws every tooltip, its own included (the whole text of a label
    // cut short), and its small menus in one popup frame, from these and
    // `menu_corner_radius` and `popup_shadow` in `visuals`.
    style.spacing.menu_margin = POPUP_MARGIN;
    style.spacing.tooltip_width = TOOLTIP_WIDTH;

    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 8.0;
    scroll.floating_width = 6.0;
    scroll.handle_min_length = 28.0;
    set_scrollbar_opacity(&mut scroll, 0.0);
    style.spacing.scroll = scroll;

    // Menus and tooltips arrive in 150 ms: long enough to read as arriving,
    // short enough never to be waited for.
    style.animation_time = POP_SECONDS;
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
    let mut v = if APPEARANCE.get() == Appearance::UnlistDLight {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.panel_fill = panel();
    // A menu or a dialog is the raised plane with a hairline and one shadow.
    v.window_fill = panel_2();
    v.window_stroke = Stroke::new(1.0_f32, line());
    v.window_shadow = float_shadow();
    v.popup_shadow = popup_shadow();
    v.extreme_bg_color = panel_2();
    // A field is the raised plane on the canvas, edged by a hairline.
    v.text_edit_bg_color = Some(panel_2());
    v.faint_bg_color = panel_2();
    v.override_text_color = Some(text());
    v.hyperlink_color = accent_soft();
    // egui has one selection colour for selected text and for a chosen item
    // it draws. Here it is the accent tint of selected text, in fields,
    // notes and descriptions; the one kind of chosen item egui draws in
    // this app, a combo box's entry, takes the neutral fill back where its
    // list is drawn (`neutral_choices`). egui draws the text of a chosen
    // item, and the ring of a focused field, in the stroke; the accent ring
    // of a field comes from `paint_focus_ring`.
    v.selection.bg_fill = text_selection();
    v.selection.stroke = Stroke::new(1.0_f32, text());
    v.text_cursor.stroke = Stroke::new(2.0_f32, text());

    let radius = CornerRadius::same(RADIUS);
    for widget in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        widget.corner_radius = radius;
        widget.fg_stroke = Stroke::new(1.0_f32, text());
        widget.expansion = 0.0;
    }
    // Fields and menus' buttons rest on a hairline, which firms up under the
    // pointer and while held or open.
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, line());
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, dim_2().gamma_multiply(0.6));
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, edge());
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, edge());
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
    v.menu_corner_radius = CornerRadius::same(RADIUS_POPUP);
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
    ui.add_space(SPACE_2);
    ui.label(RichText::new(text).font(semibold(17.0)).extra_letter_spacing(-0.15).color(self::text()));
    ui.add_space(SPACE_1);
}

/// The small label over a group of controls: "Quality", "Sleep timer".
/// Sentence case and dim, where it used to be shouted in capitals.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(medium(12.0)).color(dim()));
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
        .inner_margin(Margin::symmetric(16, 12))
}

/// A floating layer: the raised plane with a hairline and the one shadow.
/// `radius` is `RADIUS_FLOAT` for dialogs and large menus, `RADIUS_CARD`
/// for toasts and small menus.
pub fn float_frame(radius: u8) -> egui::Frame {
    egui::Frame::NONE
        .fill(panel_2())
        .stroke(Stroke::new(1.0_f32, line()))
        .corner_radius(CornerRadius::same(radius))
        .shadow(float_shadow())
        .inner_margin(Margin::same(12))
}

/// A menu that is a small panel, with a heading, fields and lists: the save
/// menu, the queue, the notes, a channel's tabs. It keeps the floating
/// layer's radius and shadow, which its height has room for; egui's own
/// popup frame is cut for tooltips.
pub fn panel_menu_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(panel_2())
        .stroke(Stroke::new(1.0_f32, line()))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .shadow(float_shadow())
        .inner_margin(Margin::same(6))
}

/// The app's one way to give something a tooltip: centred under what it
/// explains, or over it, or from one of its edges where the window ends
/// there, in the popup frame `apply` styles. egui's `on_hover_text` hangs
/// it from the left edge, off centre under an icon; a test keeps that out
/// of the app. A line that may be cut short is a `cut_label`, whose whole
/// text is its tooltip while it is cut.
pub trait Hint: Sized {
    /// The tooltip while the pointer rests on an enabled control.
    fn hint(self, text: impl Into<WidgetText>) -> Self;
    /// The tooltip while the pointer rests on a disabled control: why it is.
    fn disabled_hint(self, text: impl Into<WidgetText>) -> Self;
    /// The tooltip of one `part` of something wide, centred on that part: a
    /// chart's bar, rather than the middle of the chart.
    fn hint_at(self, part: Rect, text: impl Into<WidgetText>) -> Self;
}

/// Where a tooltip goes when centred below does not fit: centred above,
/// then from either edge, below and above.
static HINT_ALIGNS: [RectAlign; 5] =
    [RectAlign::TOP, RectAlign::BOTTOM_START, RectAlign::BOTTOM_END, RectAlign::TOP_START, RectAlign::TOP_END];

impl Hint for Response {
    fn hint(self, text: impl Into<WidgetText>) -> Self {
        show_hint(egui::Tooltip::for_enabled(&self), text);
        self
    }

    fn disabled_hint(self, text: impl Into<WidgetText>) -> Self {
        show_hint(egui::Tooltip::for_disabled(&self), text);
        self
    }

    fn hint_at(self, part: Rect, text: impl Into<WidgetText>) -> Self {
        let mut tooltip = egui::Tooltip::for_enabled(&self);
        tooltip.popup = tooltip.popup.anchor(part);
        show_hint(tooltip, text);
        self
    }
}

/// The text becomes a `WidgetText` inside the tooltip, so a control whose
/// tooltip is not showing pays nothing for it on a frame.
fn show_hint(mut tooltip: egui::Tooltip<'_>, text: impl Into<WidgetText>) {
    tooltip.popup = tooltip.popup.align(RectAlign::BOTTOM).align_alternatives(&HINT_ALIGNS);
    tooltip.show(|ui| {
        // As `on_hover_text` does, so the last tooltip's width cannot
        // narrow the next one (egui issue 5167).
        ui.set_max_width(ui.spacing().tooltip_width);
        ui.add(egui::Label::new(text));
    });
}

/// A line of text cut short with an ellipsis where it has no room. While it
/// is cut, its whole text is its tooltip, placed like every other (`Hint`):
/// egui's own tooltip for a cut label hangs from its left edge, in the
/// label's type.
pub fn cut_label(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    cut_label_with(ui, text, |label| label)
}

/// `cut_label`, with `label` adding what the label needs besides its text:
/// a sense, or no selecting.
pub fn cut_label_with(
    ui: &mut Ui,
    text: impl Into<WidgetText>,
    label: impl FnOnce(egui::Label) -> egui::Label,
) -> Response {
    // Laid out here as a truncated `Label` lays itself out, to know whether
    // it was cut; the label then draws this galley as it is.
    let mut job = Arc::unwrap_or_clone(text.into().into_layout_job(
        ui.style(),
        egui::FontSelection::Default,
        ui.text_valign(),
    ));
    job.wrap = egui::text::TextWrapping::truncate_at_width(ui.available_width());
    job.halign = ui.layout().horizontal_placement();
    job.justify = ui.layout().horizontal_justify();
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let response = ui.add(label(egui::Label::new(galley.clone())).show_tooltip_when_elided(false));
    if galley.elided {
        response.hint(galley.text())
    } else {
        response
    }
}

/// Inside a raised layer (a menu, a card), fields and tick boxes sink to
/// the canvas instead of rising a third level: a field there is black with
/// a hairline.
pub fn sunken_fields(ui: &mut Ui) {
    let visuals = ui.visuals_mut();
    visuals.text_edit_bg_color = Some(bg());
    visuals.extreme_bg_color = bg();
    visuals.widgets.inactive.bg_fill = bg();
    visuals.widgets.inactive.weak_bg_fill = bg();
}

/// Paints the two-point accent ring around the widget that has keyboard
/// focus, once a frame after everything else. egui shows focus as its held
/// state, which on a black canvas reads as nothing, and a field's own
/// outline is drawn in the neutral selection colour. One ring for every
/// control, fields included, keeps focus findable as Tab moves on.
pub fn paint_focus_ring(ctx: &egui::Context) {
    let Some(id) = ctx.memory(|memory| memory.focused()) else {
        return;
    };
    let Some(response) = ctx.read_response(id) else {
        return;
    };
    // Scrolled out of its view: nothing to ring.
    if !response.interact_rect.is_positive() {
        return;
    }
    let rect = response.rect;
    // A square control is one of the round icon buttons.
    let radius = if (rect.width() - rect.height()).abs() < 1.0 {
        (rect.width() * 0.5).round().clamp(0.0, 255.0) as u8
    } else {
        RADIUS
    };
    ctx.layer_painter(response.layer_id).with_clip_rect(response.interact_rect).rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(FOCUS_RING, accent()),
        egui::StrokeKind::Inside,
    );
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
        // The press is drawn on the next frame; ask for it now, or a
        // pointer held still would not see the button go down until it moved.
        ui.ctx().request_repaint();
    }
    response
}

/// What a button is for, which decides how it is filled.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The primary action of a group: the one accent-filled button in it.
    Accent,
    /// A secondary action: an outline and a trace of white.
    Quiet,
    /// An action that removes something.
    Danger,
}

impl Kind {
    /// Fills at rest, under the pointer and held; the outline; the text.
    fn paint(self) -> ([Color32; 3], Stroke, Color32) {
        match self {
            Kind::Accent => (filled(accent()), Stroke::NONE, on_accent()),
            Kind::Quiet => (clear(8), Stroke::new(1.0_f32, line()), text()),
            Kind::Danger => (
                [Color32::TRANSPARENT, danger().gamma_multiply(0.12), danger().gamma_multiply(0.2)],
                Stroke::new(1.0_f32, danger().gamma_multiply(0.6)),
                danger(),
            ),
        }
    }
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
    [tint(rest), tint(rest + 10), tint(rest + 20)]
}

/// The fills of a control with no outline: clear until the pointer comes.
fn ghost() -> [Color32; 3] {
    [Color32::TRANSPARENT, tint(TINT_HOVER), tint(TINT_HELD)]
}

/// A button of `kind` with its label at `size` points, at least `min_size`
/// large. The label stays on one line: in a wrapping row a button near the
/// edge would otherwise break its own label in two.
pub fn button(ui: &mut Ui, kind: Kind, label: &str, size: f32, min_size: Vec2) -> Response {
    let (fills, stroke, color) = kind.paint();
    let text = RichText::new(label).font(medium(size)).color(color);
    let button = egui::Button::new(text).min_size(min_size).wrap_mode(egui::TextWrapMode::Extend);
    tinted_button(ui, button, fills, stroke, RADIUS)
}

/// A button laid on `rect` by hand, in a row or a tile placed with a
/// painter, leaving the layout around it as it was.
pub fn button_at(ui: &mut Ui, rect: Rect, kind: Kind, label: &str, size: f32) -> Response {
    let mut child = ui.new_child(
        egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    button(&mut child, kind, label, size, rect.size())
}

/// The primary action of a group: the one accent-filled button in it.
pub fn accent_button(ui: &mut Ui, label: &str) -> Response {
    button(ui, Kind::Accent, label, 13.0, Vec2::ZERO)
}

/// Outlined button, the secondary action beside an accent one.
pub fn quiet_button(ui: &mut Ui, label: &str) -> Response {
    quiet_button_wide(ui, label, 0.0)
}

/// A quiet button at least `width` wide, so that buttons of different
/// labels in a column line up.
pub fn quiet_button_wide(ui: &mut Ui, label: &str, width: f32) -> Response {
    button(ui, Kind::Quiet, label, 13.0, Vec2::new(width, 0.0))
}

pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    button(ui, Kind::Danger, label, 13.0, Vec2::ZERO)
}

/// A row of a menu, as wide as the menu with its label at the left: clear
/// until the pointer comes, so the menu stays one plane.
pub fn menu_item(ui: &mut Ui, label: &str) -> Response {
    let text = RichText::new(label).font(medium(13.0)).color(text());
    let button = egui::Button::new(text)
        .min_size(Vec2::new(ui.available_width(), 32.0))
        .wrap_mode(egui::TextWrapMode::Truncate);
    pressable(ui, |ui| {
        // A menu's labels sit one small step in from the edge of its rows.
        ui.spacing_mut().button_padding.x = SPACE_2;
        let widgets = &mut ui.visuals_mut().widgets;
        let states = [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active];
        for (state, fill) in states.into_iter().zip(ghost()) {
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.corner_radius = CornerRadius::same(RADIUS);
        }
        // A menu sets its labels at the left edge of the row.
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| ui.add(button)).inner
    })
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One of a row of choices: tabs, filters, the player's quality and speed.
/// The chosen one is a neutral fill, not the accent, which is kept for the
/// action. Both states use one weight and the label never wraps, so
/// choosing never shifts the row.
pub fn chip(ui: &mut Ui, selected: bool, label: &str, size: f32, height: f32) -> Response {
    let text = RichText::new(label).font(medium(size)).color(if selected { text() } else { dim() });
    let fills = if selected {
        [tint(TINT_SELECTED), tint(TINT_SELECTED + 8), tint(TINT_HELD + 8)]
    } else {
        ghost()
    };
    let button = egui::Button::new(text).min_size(Vec2::new(0.0, height)).wrap_mode(egui::TextWrapMode::Extend);
    tinted_button(ui, button, fills, Stroke::NONE, RADIUS)
}

/// The choice chips `labels` set out across the width there is, in as many
/// rows as they need, a whole chip at a time, every row one small gap below
/// the last. `chip` draws the one at an index, with `choice_chip`.
///
/// The rows are broken here rather than by egui's wrapping layout: egui
/// wraps a widget it lays out itself, but a chip is drawn in a scope of its
/// own (so it can shrink while held), which goes wherever the cursor is, so
/// a row of chips whose labels never wrap would run on past the edge.
pub fn choice_chip_rows(ui: &mut Ui, labels: &[&str], mut chip: impl FnMut(&mut Ui, usize, &str)) {
    let width = ui.available_width();
    let padding = 2.0 * ui.spacing().button_padding.x;
    let font = medium(CHOICE_CHIP_SIZE);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(SPACE_1);
        let mut start = 0;
        while start < labels.len() {
            let mut end = start;
            let mut used = 0.0;
            while let Some(label) = labels.get(end) {
                let gap = if end > start { SPACE_1 } else { 0.0 };
                let next = gap + label_width(ui, label, &font) + padding;
                if end > start && used + next > width {
                    break;
                }
                used += next;
                end += 1;
            }
            ui.horizontal(|ui| {
                for (index, label) in labels.iter().enumerate().take(end).skip(start) {
                    chip(ui, index, label);
                }
            });
            start = end;
        }
    });
}

/// How wide `label` is set in `font`, on one line, measured glyph by glyph
/// so that nothing is laid out or allocated for it.
fn label_width(ui: &Ui, label: &str, font: &FontId) -> f32 {
    ui.fonts(|fonts| label.chars().map(|c| fonts.glyph_width(font, c)).sum())
}

/// A tick box that shows on the raised plane and on the canvas: its edge
/// reads at 3 to 1, its corners are a box's and not a pill's, and its tick
/// is white. Ticked or not, the box keeps one neutral fill, so a page of
/// ticked settings is not a page of blue.
pub fn checkbox(ui: &mut Ui, checked: &mut bool, label: &str) -> Response {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            state.corner_radius = CornerRadius::same(RADIUS_SMALL);
            state.bg_stroke = Stroke::new(1.0_f32, edge());
            state.fg_stroke = Stroke::new(2.0_f32, text());
        }
        widgets.hovered.bg_fill = panel_3();
        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, dim());
        widgets.active.bg_fill = surface_active();
        ui.checkbox(checked, RichText::new(label).color(text()))
    })
    .inner
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The one spinner of the app: small, dim, the same wherever work runs.
pub fn spinner(ui: &mut Ui) -> Response {
    ui.add(egui::Spinner::new().size(18.0).color(dim()))
}

/// A slider in the design's terms: a six-point rail that reads at 3 to 1,
/// the part up to the value in the accent, and a sixteen-point thumb with
/// an accent ring that brightens under the pointer. Call in the slider's
/// own scope.
pub fn slider_style(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    // The thumb's radius is the slider's height over 2.5.
    spacing.interact_size.y = 20.0;
    spacing.slider_rail_height = 6.0;
    let visuals = ui.visuals_mut();
    visuals.selection.bg_fill = accent();
    let widgets = &mut visuals.widgets;
    widgets.inactive.bg_fill = edge();
    widgets.hovered.bg_fill = text();
    widgets.active.bg_fill = dim();
    for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
        state.fg_stroke = Stroke::new(2.0_f32, accent());
        state.corner_radius = CornerRadius::same(RADIUS);
    }
}

/// The shared fills of a quiet row: a trace of white under the pointer, a
/// step more on the chosen one and while held.
pub fn paint_row_fill(painter: &egui::Painter, rect: Rect, response: &Response, selected: bool) {
    let alpha = if response.is_pointer_button_down_on() {
        Some(TINT_HELD)
    } else if selected {
        Some(TINT_SELECTED)
    } else if response.hovered() {
        Some(TINT_HOVER)
    } else {
        None
    };
    if let Some(alpha) = alpha {
        painter.rect_filled(rect, CornerRadius::same(RADIUS), tint(alpha));
    }
}

/// Sidebar navigation row: a trace of white under the pointer, a step more
/// while held, and a steady fill on the page that is shown.
pub fn nav_row(ui: &mut Ui, label: &str, active: bool) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());
    paint_row_fill(ui.painter(), rect, &response, active);
    ui.painter().text(
        egui::pos2(rect.left() + SPACE_3, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        medium(13.5),
        if active || response.hovered() { text() } else { dim() },
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A square icon button of the window's chrome (back, forward, the sidebar
/// toggle) painted on `rect`: a trace of white under the pointer, a step
/// more while held and the glyph a little smaller. `paint` draws the glyph
/// in the colour and the rect it is given. A disabled one is faint.
pub fn paint_chrome_button(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    enabled: bool,
    paint: impl FnOnce(&egui::Painter, Rect, Color32),
) {
    let held = enabled && response.is_pointer_button_down_on();
    if enabled {
        paint_row_fill(ui.painter(), rect, response, false);
    }
    let color = if !enabled {
        dim_2().gamma_multiply(0.6)
    } else if response.hovered() || held {
        text()
    } else {
        dim()
    };
    let glyph = if held { scaled(rect, PRESS_SCALE) } else { rect };
    paint(ui.painter(), glyph, color);
}

/// A small × that removes the row it ends: a chrome button with the
/// row's tooltip.
pub fn remove_button(ui: &mut Ui, hint: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    paint_chrome_button(ui, rect, &response, true, |painter, rect, color| {
        painter.text(rect.center(), Align2::CENTER_CENTER, "×", regular(14.0), color);
    });
    response.hint(hint).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// `rect` shrunk about its centre to `scale` of its size.
fn scaled(rect: Rect, scale: f32) -> Rect {
    Rect::from_center_size(rect.center(), rect.size() * scale)
}

/// A number that changes as it is watched, a time or a count, laid in a
/// slot as wide as the text would be with every digit a zero. Inter's
/// figures are proportional and egui cannot ask for its tabular ones, so
/// without the slot everything after a clock would shuffle as it ticks.
pub fn steady_text(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    let widest: String = text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
    let slot = ui.painter().layout_no_wrap(widest, font.clone(), color).size();
    let (rect, response) = ui.allocate_exact_size(slot, Sense::hover());
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, text, font, color);
    response
}

// ----------------------------------------------------------------- icon skins

/// The active skin lives in egui's temp data so `paint_icon` stays a free
/// function and every call site picks up a new skin automatically.
const SKIN_DATA_ID: &str = "unlistd.icon-skin";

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
        fn unlistd_render_sf_symbol(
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
            unlistd_render_sf_symbol(name.as_ptr(), size, with_check, pixels.as_mut_ptr())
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
    /// Shares the video's YouTube link.
    Share,
    /// Copies the video's YouTube link.
    Copy,
    /// Opens the list of devices to cast to.
    Cast,
    /// The same, while the video plays on a device.
    Casting,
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
            Icon::Share => "share",
            Icon::Copy => "copy",
            Icon::Cast => "cast",
            Icon::Casting => "casting",
        }
    }
}

/// Bright primary transport control: a solid disc that stays legible over
/// bright video frames. It brightens under the pointer and dims and draws
/// smaller while held, so the press shows before the release acts.
pub fn player_primary_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let held = response.is_pointer_button_down_on();
    let light = APPEARANCE.get() == Appearance::UnlistDLight;
    let (fill, scale) = if held {
        (if light { Color32::from_gray(180) } else { dim() }, PRESS_SCALE - 0.03)
    } else if response.hovered() {
        (ON_MEDIA, 1.0)
    } else {
        (if light { Color32::from_gray(245) } else { text() }, 1.0)
    };
    ui.painter().circle_filled(rect.center(), size * 0.5 * scale, fill);
    paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(24.0 * scale)), &icon, if light { Color32::BLACK } else { bg() });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Quiet utility control over the picture: a white glyph with a round trace
/// of white under the pointer, a step more and a smaller glyph while held.
/// A saved bookmark is the one glyph in the link colour.
pub fn player_icon_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let held = response.is_pointer_button_down_on();
    let color = if matches!(icon, Icon::BookmarkCheck | Icon::Casting) { accent_soft() } else { ON_MEDIA };
    let fill = if held {
        Some(TINT_HELD + 14)
    } else if response.hovered() {
        Some(TINT_HOVER + 14)
    } else {
        None
    };
    if let Some(alpha) = fill {
        ui.painter().circle_filled(rect.center(), size * 0.5, tint(alpha));
    }
    let glyph = if matches!(icon, Icon::SkipBack | Icon::SkipForward) { 28.0 } else { 24.0 };
    let glyph = if held { glyph * PRESS_SCALE } else { glyph };
    paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(glyph)), &icon, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Small chip used for the quality and speed choices in the playback menu.
pub fn choice_chip(ui: &mut Ui, selected: bool, label: &str) -> Response {
    chip(ui, selected, label, CHOICE_CHIP_SIZE, 26.0)
}

/// The type size of a choice chip's label.
const CHOICE_CHIP_SIZE: f32 = 12.0;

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
        Back | Forward | Sidebar | Share | Copy | Cast | Casting => None,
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
        Icon::Share => {
            // Three nodes joined by two lines, as Lucide's share-2.
            let stroke = Stroke::new(1.8_f32, color);
            let top = egui::pos2(c.x + s * 0.5, c.y - s * 0.62);
            let left = egui::pos2(c.x - s * 0.5, c.y);
            let bottom = egui::pos2(c.x + s * 0.5, c.y + s * 0.62);
            let radius = s * 0.22;
            painter.line_segment([left, top], stroke);
            painter.line_segment([left, bottom], stroke);
            for node in [top, left, bottom] {
                painter.circle_filled(node, radius + 1.0, color);
            }
        }
        Icon::Copy => {
            // Two overlapping sheets, as Lucide's copy: the back one stops
            // where the front one covers it.
            let stroke = Stroke::new(1.8_f32, color);
            let side = s * 1.05;
            let back = Rect::from_min_size(egui::pos2(c.x - s * 0.62, c.y - s * 0.62), Vec2::splat(side));
            let front = back.translate(Vec2::splat(s * 0.4));
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(front.left(), back.bottom()),
                    back.left_bottom(),
                    back.left_top(),
                    back.right_top(),
                    egui::pos2(back.right(), front.top()),
                ],
                stroke,
            ));
            painter.rect_stroke(front, CornerRadius::same((s * 0.15) as u8), stroke, egui::StrokeKind::Middle);
        }
        Icon::Cast | Icon::Casting => paint_cast(painter, rect, color, matches!(icon, Icon::Casting)),
        _ => unreachable!("player icons have bundled assets"),
    }
}

/// Lucide's cast: a screen whose lower left corner gives way to the waves of
/// a signal. While casting the screen is filled in, as on every Cast button.
fn paint_cast(painter: &egui::Painter, rect: Rect, color: Color32, connected: bool) {
    // Lucide draws on a 24-point grid; `at` places a point of it in `rect`.
    let side = rect.width().min(rect.height());
    let origin = rect.center() - Vec2::splat(side * 0.5);
    let at = |x: f32, y: f32| origin + Vec2::new(x, y) * (side / 24.0);
    let stroke = Stroke::new(1.8_f32, color);
    painter.add(egui::Shape::line(
        vec![at(2.0, 8.0), at(2.0, 4.0), at(22.0, 4.0), at(22.0, 20.0), at(14.0, 20.0)],
        stroke,
    ));
    // Quarter circles around the corner the signal leaves from.
    let corner = at(2.0, 20.0);
    for radius in [4.0, 8.0] {
        let points = (0..=8)
            .map(|step| {
                let angle = std::f32::consts::FRAC_PI_2 * step as f32 / 8.0;
                corner + Vec2::new(angle.sin(), -angle.cos()) * radius * (side / 24.0)
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    }
    painter.circle_filled(corner, side / 24.0 * 1.2, color);
    if connected {
        painter.rect_filled(Rect::from_min_max(at(6.0, 7.5), at(19.0, 16.5)), CornerRadius::same(1), color);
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
            // The back square peeks out of the front one's top-right, the way
            // the Windows restore glyph overlaps its two frames. Only the
            // segments that stay clear of the front square are drawn: the full
            // top and right edges, and the left edge just down to the front's
            // top edge — a full back frame would cut stray lines across the
            // front square.
            let q = s * 0.55;
            let d = s * 0.28;
            let front = Rect::from_center_size(
                egui::pos2(c.x - d, c.y + d),
                Vec2::splat(q * 2.0),
            );
            let back_lt = egui::pos2(c.x + d - q, c.y - d - q);
            let back_rt = egui::pos2(c.x + d + q, c.y - d - q);
            painter.line_segment([back_lt, back_rt], stroke);
            painter.line_segment(
                [back_rt, egui::pos2(c.x + d + q, c.y - d + q)],
                stroke,
            );
            painter.line_segment(
                [back_lt, egui::pos2(c.x + d - q, c.y + d - q)],
                stroke,
            );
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
    painter.rect_filled(rect, CornerRadius::same(RADIUS_CARD), panel_2());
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
    // The track is faint enough that the accent fill on it reads at 3 to 1.
    ui.painter().rect_filled(line, radius, tint(36));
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

/// The drawer curve, cubic-bezier(0.32, 0.72, 0, 1): it leaves at once
/// and settles slowly, never past its end. Panels, toasts and the mini
/// player arrive on it, so they answer on the first frame without a jolt.
pub fn ease_drawer(t: f32) -> f32 {
    const X1: f32 = 0.32;
    const Y1: f32 = 0.72;
    const X2: f32 = 0.0;
    const Y2: f32 = 1.0;
    // The ends are exact, not the bisection's nearest guess.
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let bezier = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    // Find the curve's parameter for this point in time by bisection: the
    // x of the curve rises with its parameter, and twenty halvings are
    // closer than a pixel of any panel.
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..20 {
        let mid = 0.5 * (low + high);
        if bezier(X1, X2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    bezier(Y1, Y2, 0.5 * (low + high)).clamp(0.0, 1.0)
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

    /// The WCAG contrast of two opaque colours.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |c: Color32| {
            let channel = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
        };
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// A premultiplied colour laid over an opaque one, as the painter blends.
    fn over(top: Color32, under: Color32) -> Color32 {
        let keep = 1.0 - f32::from(top.a()) / 255.0;
        let mix = |t: u8, u: u8| (f32::from(t) + f32::from(u) * keep).round() as u8;
        Color32::from_rgb(mix(top.r(), under.r()), mix(top.g(), under.g()), mix(top.b(), under.b()))
    }

    #[test]
    fn selected_text_is_on_an_accent_tint_it_stays_readable_on() {
        let before = APPEARANCE.get();
        for appearance in Appearance::ALL {
            APPEARANCE.set(appearance);
            assert_eq!(visuals().selection.bg_fill, text_selection());
            for surface in [bg(), panel_2()] {
                let band = over(text_selection(), surface);
                assert!(contrast(text(), band) >= 9.0, "text on the band");
                assert!(contrast(prose(), band) >= 6.7, "running text on the band");
                assert!(contrast(dim(), band) >= 4.5, "dim text on the band");
                assert!(contrast(band, surface) >= 1.4, "the band shows on its surface");
                // It is the accent's hue, not a grey.
                assert!(band != over(tint(TINT_HELD), surface));
            }
        }
        APPEARANCE.set(before);
    }

    #[test]
    fn the_popup_shadow_fits_a_one_line_tooltip() {
        // egui widens a shadow's corners by half its blur. Past half the
        // tooltip's height they cross, and the shadow streaks.
        let ctx = egui::Context::default();
        apply(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let body = ctx.style().text_styles[&TextStyle::Body].clone();
        let height = ctx.fonts(|fonts| fonts.row_height(&body)) + POPUP_MARGIN.sum().y;
        let before = APPEARANCE.get();
        for appearance in Appearance::ALL {
            APPEARANCE.set(appearance);
            let shadow = visuals().popup_shadow;
            assert!(
                f32::from(RADIUS_POPUP) + f32::from(shadow.blur) / 2.0 + f32::from(shadow.spread) <= height / 2.0,
                "a {height} point tooltip"
            );
        }
        APPEARANCE.set(before);
        // A tooltip and egui's small menus are drawn from these.
        let style = ctx.style();
        assert_eq!(style.spacing.menu_margin, POPUP_MARGIN);
        assert_eq!(style.spacing.tooltip_width, TOOLTIP_WIDTH);
        assert_eq!(style.visuals.menu_corner_radius, CornerRadius::same(RADIUS_POPUP));
    }

    /// Rests the pointer on what `add` draws in `place`, in an 800 by 600
    /// window, until egui shows its tooltips. Returns where it was drawn
    /// and where each tooltip shown was.
    fn hover(place: Rect, add: impl Fn(&mut Ui) -> Response) -> (Rect, Vec<Rect>) {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut target = Rect::NOTHING;
        for frame in 0..10 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
                time: Some(f64::from(frame) * 0.4),
                ..Default::default()
            };
            if frame == 2 {
                input.events.push(egui::Event::PointerMoved(target.center()));
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let layout = egui::Layout::top_down(egui::Align::Min);
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(place).layout(layout));
                    target = add(&mut child).rect;
                });
            });
        }
        let tooltips = ctx
            .memory(|mem| mem.areas().visible_layer_ids())
            .into_iter()
            .filter(|layer| layer.order == egui::Order::Tooltip)
            .filter_map(|layer| egui::containers::AreaState::load(&ctx, layer.id))
            .map(|area| area.rect())
            .collect();
        (target, tooltips)
    }

    const LONG_TITLE: &str = "Why Every Modern Programming Language Is Converging on the Same Ideas";

    fn centred_under(tooltip: Rect, target: Rect) -> bool {
        (tooltip.center().x - target.center().x).abs() <= 1.0
    }

    #[test]
    fn a_cut_label_shows_its_whole_text_once_centred_under_it() {
        let place = Rect::from_min_size(egui::pos2(300.0, 100.0), Vec2::new(160.0, 20.0));
        let (label, tooltips) = hover(place, |ui| cut_label(ui, LONG_TITLE));
        assert!(label.width() <= 160.0, "cut to its room");
        assert_eq!(tooltips.len(), 1, "one tooltip, without egui's own for a cut label: {tooltips:?}");
        let tooltip = tooltips[0];
        assert!(centred_under(tooltip, label), "{tooltip:?} under {label:?}");
        assert!(tooltip.top() >= label.bottom(), "below it");
        assert!(tooltip.width() <= TOOLTIP_WIDTH + POPUP_MARGIN.sum().x + 2.0, "wrapped at the tooltip width");
    }

    #[test]
    fn at_the_bottom_of_the_window_a_tooltip_goes_above() {
        let place = Rect::from_min_size(egui::pos2(300.0, 575.0), Vec2::new(160.0, 20.0));
        let (label, tooltips) = hover(place, |ui| cut_label(ui, LONG_TITLE));
        assert_eq!(tooltips.len(), 1);
        assert!(tooltips[0].bottom() <= label.top(), "{:?} over {label:?}", tooltips[0]);
        assert!(centred_under(tooltips[0], label));
    }

    #[test]
    fn a_label_with_room_for_its_text_has_no_tooltip() {
        let place = Rect::from_min_size(egui::pos2(300.0, 100.0), Vec2::new(400.0, 20.0));
        let (_, tooltips) = hover(place, |ui| cut_label(ui, "Short title"));
        assert!(tooltips.is_empty(), "{tooltips:?}");
    }

    #[test]
    fn a_hint_is_centred_under_its_control() {
        let place = Rect::from_min_size(egui::pos2(300.0, 100.0), Vec2::new(200.0, 40.0));
        let (button, tooltips) =
            hover(place, |ui| quiet_button(ui, "Delete tab").hint("Deletes the tab only. Your subscriptions stay."));
        assert_eq!(tooltips.len(), 1);
        assert!(centred_under(tooltips[0], button), "{:?} under {button:?}", tooltips[0]);
        assert!(tooltips[0].top() >= button.bottom());
    }

    #[test]
    fn every_tooltip_in_the_app_is_a_hint() {
        // egui's own calls hang a tooltip from the left edge of what it
        // explains, and a truncated label adds egui's own tooltip; `Hint`
        // and `cut_label` centre theirs. This keeps them from coming back.
        fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("the source folder").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    sources(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    found.push(path);
                }
            }
        }
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 10, "found the sources");
        for file in files {
            let text = std::fs::read_to_string(&file).expect("a source file");
            for (number, line) in text.lines().enumerate() {
                // Named without the call's dot, so this file does not match itself.
                for name in ["on_hover_text", "on_hover_ui", "on_disabled_hover_text", "on_disabled_hover_ui", "on_hover_text_at_pointer"] {
                    let call = format!(".{name}(");
                    assert!(!line.contains(&call), "{}:{}: give it a tooltip with `Hint`, not `{call}`", file.display(), number + 1);
                }
                let cut = format!(".{}()", "truncate");
                assert!(!line.contains(&cut), "{}:{}: a line cut short is a `cut_label`", file.display(), number + 1);
            }
        }
    }

    #[test]
    fn a_combo_boxs_chosen_entry_keeps_the_neutral_fill() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut fill = Color32::TRANSPARENT;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                neutral_choices(ui);
                fill = ui.visuals().selection.bg_fill;
            });
        });
        assert_eq!(fill, tint(TINT_HELD));
    }

    #[test]
    fn a_row_of_chips_wraps_whole_chips_inside_its_width() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let labels = ["Auto (1080p)", "2160p", "1440p", "1080p", "720p", "480p", "360p"];
        let mut rects = Vec::new();
        let mut row = Rect::NOTHING;
        // Twice: the fonts are ready from the second pass.
        for _ in 0..2 {
            rects.clear();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    // The playback menu's width.
                    let menu = egui::Layout::top_down(egui::Align::Min);
                    ui.allocate_ui_with_layout(Vec2::new(250.0, 400.0), menu, |ui| {
                        row = ui.max_rect();
                        choice_chip_rows(ui, &labels, |ui, _, label| {
                            rects.push(choice_chip(ui, false, label).rect);
                        });
                    });
                });
            });
        }
        assert_eq!(rects.len(), labels.len());
        let height = rects[0].height();
        for rect in &rects {
            assert!(rect.right() <= row.left() + 250.0 + 0.5, "{rect:?} runs past the menu");
            // One height for all: no label went onto a second line.
            assert_eq!(rect.height(), height, "{rects:?}");
        }
        let tops: Vec<f32> = rects.iter().map(|rect| rect.top()).collect();
        assert!(tops.iter().any(|top| *top > tops[0]), "the chips take more than one row: {rects:?}");
        // Rows are one chip and one gap apart.
        let mut rows: Vec<f32> = tops.clone();
        rows.dedup();
        for pair in rows.windows(2) {
            assert_eq!(pair[1] - pair[0], height + SPACE_1, "{rects:?}");
        }
    }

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
    fn the_drawer_curve_leaves_at_once_and_never_overshoots() {
        assert_eq!(ease_drawer(0.0), 0.0);
        assert!((ease_drawer(1.0) - 1.0).abs() < 1e-4);
        assert_eq!(ease_drawer(-1.0), 0.0);
        assert!((ease_drawer(2.0) - 1.0).abs() < 1e-4);
        let mut previous = 0.0;
        for step in 0..=100 {
            let value = ease_drawer(step as f32 / 100.0);
            assert!(value >= previous - 1e-6, "curve must not go backwards");
            assert!(value <= 1.0, "curve must not pass its end");
            previous = value;
        }
        // Decelerating: well on its way by a fifth of the time.
        assert!(ease_drawer(0.2) > 0.4);
    }

    #[test]
    fn a_button_drawn_smaller_while_held_still_takes_the_click() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let rect = std::cell::Cell::new(Rect::NOTHING);
        let clicks = std::cell::Cell::new(0);
        let frame = |events| {
            // Only what the frame does to the button is of interest here.
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = accent_button(ui, "Save settings");
                    rect.set(response.rect);
                    if response.clicked() {
                        clicks.set(clicks.get() + 1);
                    }
                });
            });
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        frame(vec![]);
        let at = rect.get().center();
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(at, true)]);
        // Held: this frame draws the button smaller, which must not move it.
        frame(vec![]);
        assert_eq!(rect.get().center(), at);
        frame(vec![button(at, false)]);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn choosing_a_chip_does_not_change_its_size() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut sizes = Vec::new();
        for selected in [false, true] {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    sizes.push(chip(ui, selected, "Interface", 13.0, CONTROL_HEIGHT).rect.size());
                });
            });
        }
        assert_eq!(sizes[0], sizes[1]);
        assert_eq!(sizes[0].y, CONTROL_HEIGHT);
    }

    #[test]
    fn a_clock_keeps_one_width_as_its_digits_change() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut widths = Vec::new();
        for clock in ["1:11", "8:08", "0:00"] {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    widths.push(steady_text(ui, clock, medium(12.0), text()).rect.width());
                });
            });
        }
        assert!(widths.windows(2).all(|pair| pair[0] == pair[1]), "{widths:?}");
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
        let root = std::env::temp_dir().join(format!("unlistd-skin-{}-{stamp}", std::process::id()));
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

