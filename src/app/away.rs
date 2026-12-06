//! The playing video away from its page: the mini player over other pages,
//! the pop-out window, the Now playing bar of the sidebar and the setting
//! that chooses between them. The decisions live in `crate::pip`; this draws
//! them and wires their buttons to the player.

use super::*;
use crate::pip::{self, AwayPicture, Detached, Picture};

/// The pop-out window's viewport.
fn popout_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("unlistd-popout")
}

/// How far below its place the mini player starts as it arrives, in points.
const MINI_RISE: f32 = 12.0;
/// How long the mini player takes to leave at Normal speed: a touch quicker
/// than its arrival, as a release is.
const MINI_LEAVE_SECONDS: f32 = 0.2;
/// The pop-out window's size the first time it opens.
const POPOUT_SIZE: Vec2 = Vec2::new(480.0, 270.0);
/// How long the controls stay up after the pointer last moved.
const CONTROLS_LINGER: Duration = Duration::from_millis(2200);
/// The Now playing bar's height in the sidebar.
pub(super) const NOW_PLAYING_HEIGHT: f32 = 52.0;

/// Everything about the playing video while the user browses away from it.
pub(super) struct AwayState {
    /// The Settings choice for the picture away from the video's page.
    picture: AwayPicture,
    /// The pop-out window stays above every other window.
    on_top: bool,
    /// The pop-out window has no system title bar or frame.
    borderless: bool,
    pub(super) detached: Detached,
    /// Where the mini player sits, from the window's bottom-right corner.
    mini_offset: Vec2,
    mini_width: Option<f32>,
    /// The mini player's rect this frame, so cards under it start no preview.
    /// None while it leaves: it no longer stands in the way.
    mini_rect: Option<Rect>,
    /// How far the mini player is in its place: 0 gone, 1 in place. One
    /// value both ways, so leaving retraces the arrival and either can turn
    /// back from wherever it is.
    mini_travel: f32,
    /// Where the mini player last stood and what it showed, so it can leave
    /// after the video has stopped or gone to another surface.
    mini_last: Option<MiniLast>,
    popout: PopOutWindow,
    pub(super) aids: AwayAids,
}

struct MiniLast {
    rect: Rect,
    video_id: String,
}

#[derive(Default)]
struct PopOutWindow {
    /// It was shown in the last frame.
    shown: bool,
    audio_controls: Option<(i32, bool)>,
    /// Where it opens: where it was when it last closed. It does not change
    /// while the window is open, because egui moves a window back to a
    /// builder position that changed.
    opens_at: Option<Rect>,
    view_state: Arc<Mutex<PopOutViewState>>,
    /// The main window's icon, decoded once.
    icon: Option<Arc<egui::IconData>>,
    /// The capture aid's frame, read back from the window's own drawing,
    /// since eframe takes screenshots of the main window only.
    capture: Option<Arc<Mutex<Option<egui::ColorImage>>>>,
}

#[derive(Default)]
struct PopOutViewState {
    seen: Option<Rect>,
    pointer_moved: Option<Instant>,
    resize_width: Option<f32>,
}

struct PopOutView {
    video_id: Arc<str>,
    title: String,
    poster: Option<egui::TextureHandle>,
    surface: Option<crate::embed::Surface>,
    volume: i32,
    muted: bool,
    live: bool,
    pinned: bool,
    borderless: bool,
    force_controls: bool,
    state: Arc<Mutex<PopOutViewState>>,
    tx: Sender<Msg>,
    capture: Option<Arc<Mutex<Option<egui::ColorImage>>>>,
}

/// Which control a capture draws as if the pointer were on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoverAid {
    Mini,
    PopOut,
    NowPlaying,
}

/// Capture aids for the states that otherwise need a click. Each acts once,
/// after the playing video has shown its first frame.
#[derive(Default)]
pub(super) struct AwayAids {
    /// UNLISTD_AWAY=<page, as UNLISTD_START names it>: open that page.
    away: Option<String>,
    /// UNLISTD_POPOUT=1: pop the picture out.
    pop_out: bool,
    /// UNLISTD_PAUSE=1: pause.
    pause: bool,
    /// UNLISTD_RETURN_MS=<ms>: that long after UNLISTD_AWAY, open the
    /// video's page again.
    return_after: Option<Duration>,
    went_away: Option<Instant>,
    /// UNLISTD_HOVER=mini|popout|nowplaying.
    pub(super) hover: Option<HoverAid>,
    /// UNLISTD_SHOT_WINDOW=popout: UNLISTD_SHOT captures the pop-out window.
    pub(super) shot_popout: bool,
    /// UNLISTD_AWAY_LOG=1: print the position and the page every second,
    /// and every stream load, for a timed run.
    pub(super) log: bool,
    logged: Option<Instant>,
    /// UNLISTD_MINI_HOLD=<0 to 1>: a leaving mini player stops that far in
    /// its place, so a capture can show it on its way out.
    mini_hold: Option<f32>,
}

impl AwayAids {
    fn from_env() -> Self {
        let flag = |name: &str| std::env::var(name).is_ok_and(|value| value.trim() == "1");
        Self {
            away: std::env::var("UNLISTD_AWAY").ok().filter(|value| !value.trim().is_empty()),
            pop_out: flag("UNLISTD_POPOUT"),
            pause: flag("UNLISTD_PAUSE"),
            return_after: std::env::var("UNLISTD_RETURN_MS")
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(Duration::from_millis),
            went_away: None,
            hover: std::env::var("UNLISTD_HOVER").ok().and_then(|value| hover_aid(&value)),
            shot_popout: std::env::var("UNLISTD_SHOT_WINDOW").is_ok_and(|value| value.trim() == "popout"),
            log: flag("UNLISTD_AWAY_LOG"),
            logged: None,
            mini_hold: std::env::var("UNLISTD_MINI_HOLD")
                .ok()
                .and_then(|value| value.trim().parse::<f32>().ok())
                .map(|value| value.clamp(0.0, 1.0)),
        }
    }
}

/// The control `UNLISTD_HOVER` names.
fn hover_aid(value: &str) -> Option<HoverAid> {
    match value.trim() {
        "mini" => Some(HoverAid::Mini),
        "popout" => Some(HoverAid::PopOut),
        "nowplaying" => Some(HoverAid::NowPlaying),
        _ => None,
    }
}

impl AwayState {
    pub(super) fn load(conn: &Connection) -> Self {
        let on = |key: &str| db::get_setting(conn, key).is_some_and(|value| value == "1");
        Self {
            picture: AwayPicture::from_setting(&db::get_setting(conn, "away_picture").unwrap_or_default()),
            on_top: on("popout_on_top"),
            borderless: on("popout_borderless"),
            detached: Detached::Follow,
            mini_offset: Vec2::splat(pip::MINI_MARGIN),
            mini_width: None,
            mini_rect: None,
            mini_travel: 0.0,
            mini_last: None,
            popout: PopOutWindow::default(),
            aids: AwayAids::from_env(),
        }
    }
}

/// What a click on one of the away surfaces asks for. Collected while the
/// surface is drawn and done after, when the player can be borrowed again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Action {
    TogglePause,
    SeekTo(f64),
    SeekBy(f64),
    ToggleMute,
    Volume(i32),
    OpenPage,
    PopOut,
    BringBack { focus_app: bool },
    Stop,
    TogglePin,
    MoveMini(Vec2),
    ResizeMini(f32),
}

impl App {
    /// The visible watch route belongs to the active video.
    pub(super) fn on_playing_page(&self) -> bool {
        self.player.now().is_some_and(|now| {
            matches!(&self.route, Route::Watch(id) if *id == now.video_id)
        })
    }

    /// The playing video's route or its transition owns the picture.
    pub(super) fn page_shown(&self) -> bool {
        self.on_playing_page() || self.player.now().is_some_and(|now| {
            self.opening.as_ref().is_some_and(|open| open.card.id == now.video_id)
                || self.closing.as_ref().is_some_and(|close| close.id == now.video_id)
        })
    }

    /// Where the playing video's picture goes in this frame.
    pub(super) fn picture(&self) -> Picture {
        pip::place(pip::Situation {
            playing: self.player.is_active(),
            external: self.player.is_external() || self.player.is_casting(),
            page_shown: self.page_shown(),
            detached: self.away.detached,
            away: self.away.picture,
        })
    }

    /// The mini player or the pop-out window shows a video other than `id`:
    /// that one has to be closed before another starts, or the two would
    /// stand side by side with one of them silent. Says so when it refuses.
    pub(super) fn away_refuses(&mut self, id: &str) -> bool {
        let shown = match self.picture() {
            Picture::MiniPlayer => "mini player",
            Picture::PopOut => "pop-out window",
            Picture::Nowhere | Picture::WatchPage | Picture::SoundOnly => return false,
        };
        if self.player.now().is_none_or(|now| now.video_id == id) {
            return false;
        }
        self.toast(format!("Close the {shown} to play another video"));
        true
    }

    /// Ends playback for good, from a Close or Stop the user pressed: the
    /// position is saved first, as when the app closes.
    pub(super) fn stop_playback(&mut self) {
        self.flush_watch();
        self.player.stop();
        self.attempted = None;
        self.pending_play = None;
    }

    pub(super) fn pop_out(&mut self) {
        if self.fullscreen {
            let ctx = self.ctx.clone();
            self.toggle_fullscreen(&ctx);
        }
        self.away.detached = Detached::PopOut;
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// "Back to the app", or the pop-out window closed any way at all. It
    /// never stops playback.
    fn bring_back(&mut self, focus_app: bool) {
        self.away.detached = pip::bring_back(self.on_playing_page());
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        if focus_app {
            self.ctx
                .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
        }
    }

    /// Leaving a watch page: the setting decides again where the picture goes.
    pub(super) fn left_watch_page(&mut self) {
        self.away.detached = pip::after_leaving_page(self.away.detached);
    }

    pub(super) fn act(&mut self, action: Action) {
        match action {
            Action::TogglePause => self.player.toggle_pause(),
            Action::SeekTo(seconds) => self.player.seek_to(seconds),
            Action::SeekBy(delta) => self.seek_by(delta),
            Action::ToggleMute => self.set_muted(!self.player.is_muted()),
            Action::Volume(volume) => self.set_volume(volume),
            Action::OpenPage => {
                if let Some(id) = self.player.now().map(|now| now.video_id.clone()) {
                    self.navigate(Route::Watch(id));
                }
            }
            Action::PopOut => self.pop_out(),
            Action::BringBack { focus_app } => self.bring_back(focus_app),
            Action::Stop => self.stop_playback(),
            Action::TogglePin => {
                let on = !self.away.on_top;
                if self.store_away_flag("popout_on_top", on) {
                    self.away.on_top = on;
                }
            }
            Action::MoveMini(offset) => self.away.mini_offset = offset,
            Action::ResizeMini(width) => self.away.mini_width = Some(width),
        }
    }

    fn store_away_flag(&mut self, key: &str, on: bool) -> bool {
        let stored = self.with_db(|conn| db::set_setting(conn, key, if on { "1" } else { "0" }).is_ok());
        if stored != Some(true) {
            self.toast("Could not save that setting");
            return false;
        }
        true
    }

    /// Draw the picture wherever it goes this frame, outside the watch page.
    /// Called once a frame after the page, so it floats over it.
    pub(super) fn show_away_picture(&mut self, ctx: &egui::Context, watch_picture_before: bool) {
        if !self.player.is_active() {
            // Nothing plays: the next video starts by following the setting.
            self.away.detached = Detached::Follow;
        }
        self.run_away_aids();
        self.away.mini_rect = None;
        let picture = self.picture();
        self.player.embedded.set_video_viewport(if picture == Picture::PopOut {
            popout_id()
        } else {
            egui::ViewportId::ROOT
        });
        if watch_picture_before && matches!(picture, Picture::MiniPlayer | Picture::PopOut) {
            // A control on the watch page can change the destination after it
            // queued its paint callback. The next pass owns the new surface.
            ctx.request_repaint();
            return;
        }
        let wanted = picture == Picture::MiniPlayer;
        let dt = ctx.input(|input| input.stable_dt).min(MAX_MINI_STEP);
        let travel = mini_step(self.away.mini_travel, wanted, dt, self.anim_scale());
        self.away.mini_travel = match self.away.aids.mini_hold {
            Some(hold) if !wanted => travel.max(hold.min(self.away.mini_travel)),
            _ => travel,
        };
        if self.away.mini_travel > 0.0 && self.away.mini_travel < 1.0 {
            ctx.request_repaint();
        }
        match picture {
            Picture::MiniPlayer => self.mini_player(ctx),
            Picture::PopOut => self.pop_out_window(ctx),
            Picture::Nowhere | Picture::WatchPage | Picture::SoundOnly => {}
        }
        if matches!(picture, Picture::WatchPage | Picture::PopOut | Picture::SoundOnly) {
            // A transfer has one surface, even during the mini player's exit.
            self.away.mini_travel = 0.0;
            self.away.mini_last = None;
        } else if !wanted {
            if self.away.mini_travel > 0.0 {
                self.mini_leaving(ctx);
            } else {
                self.away.mini_last = None;
            }
        }
        if picture != Picture::PopOut && self.away.popout.shown {
            self.away.popout.shown = false;
            self.away.popout.opens_at = self.away.popout.view_state.lock().ok().and_then(|state| state.seen);
        }
        // The mini player floats over cards; the one under it must not start
        // a preview.
        if let (Some(rect), Some(pointer)) = (self.away.mini_rect, ctx.pointer_hover_pos()) {
            if rect.contains(pointer) {
                self.hover_now = None;
            }
        }
    }

    fn run_away_aids(&mut self) {
        if self.away.aids.log {
            self.log_away();
        }
        if !self.player.snapshot().started {
            return;
        }
        if std::mem::take(&mut self.away.aids.pause) {
            self.player.set_paused(true);
        }
        if std::mem::take(&mut self.away.aids.pop_out) {
            self.pop_out();
        }
        if let Some(spec) = self.away.aids.away.take() {
            if let Some(route) = start_route(&spec) {
                self.navigate(route);
                self.away.aids.went_away = Some(Instant::now());
            }
        }
        let back = match (self.away.aids.return_after, self.away.aids.went_away) {
            (Some(delay), Some(since)) => since.elapsed() >= delay,
            _ => false,
        };
        if back {
            self.away.aids.return_after = None;
            self.act(Action::OpenPage);
        }
        if self.away.aids.return_after.is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn log_away(&mut self) {
        if self.away.aids.logged.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.away.aids.logged = Some(Instant::now());
        let snapshot = self.player.snapshot();
        eprintln!(
            "[away] position {:.2} paused {} page {} picture {:?}",
            snapshot.position,
            snapshot.paused,
            if matches!(self.route, Route::Watch(_)) { "watch" } else { self.route.nav_key() },
            self.picture()
        );
        self.ctx.request_repaint_after(Duration::from_secs(1));
    }

    // ------------------------------------------------------------ mini player

    fn mini_player(&mut self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        let rect = match self.away.mini_width {
            Some(width) => pip::mini_rect_with_width(screen, t::TOP_BAR_HEIGHT, self.away.mini_offset, width),
            None => pip::mini_rect(screen, t::TOP_BAR_HEIGHT, self.away.mini_offset),
        };
        self.away.mini_rect = Some(rect);
        if let Some(now) = self.player.now() {
            // The id is copied only when another video comes to the mini
            // player, not on every frame.
            match &mut self.away.mini_last {
                Some(last) if last.video_id == now.video_id => last.rect = rect,
                slot => *slot = Some(MiniLast { rect, video_id: now.video_id.clone() }),
            }
        }
        let snapshot = self.player.snapshot();
        let forced = self.away.aids.hover == Some(HoverAid::Mini);
        let shown = t::ease_drawer(self.away.mini_travel);
        let mut action = None;
        // Keep the playback overlay above regular windows as focus moves.
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("mini-player"));
        egui::Area::new(layer.id)
            .order(layer.order)
            .fixed_pos(rect.min + Vec2::new(0.0, MINI_RISE * (1.0 - shown)))
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_opacity(shown);
                action = self.mini_player_ui(ui, rect, screen, snapshot, forced);
            });
        // egui raises an area to the top of its order when it appears or
        // takes a press, so the sidebar drawer, the search suggestions or
        // any other floating layer that came later covered the player until
        // it was clicked. It goes back on top every frame. Only an open menu
        // stays above it, while it is open, so it is never cut off.
        if !egui::Popup::is_any_open(ctx) {
            ctx.move_to_top(layer);
        }
        if let Some(action) = action {
            self.act(action);
        }
    }

    /// The mini player on its way out, back down the path it came up and
    /// drawn as it arrived, without its controls. It takes no clicks and
    /// does not keep the cards under it from starting a preview, since it is
    /// going. Whatever sent it away has already happened: a Close has
    /// stopped playback, a pop-out shows the picture in its window.
    fn mini_leaving(&self, ctx: &egui::Context) {
        let Some(last) = self.away.mini_last.as_ref() else {
            return;
        };
        let shown = t::ease_drawer(self.away.mini_travel);
        egui::Area::new(egui::Id::new("mini-player-leaving"))
            .order(egui::Order::Middle)
            .interactable(false)
            .fixed_pos(last.rect.min + Vec2::new(0.0, MINI_RISE * (1.0 - shown)))
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_opacity(shown);
                let (rect, _) = ui.allocate_exact_size(last.rect.size(), Sense::hover());
                let radius = CornerRadius::same(t::RADIUS_FLOAT);
                ui.painter().add(t::float_shadow().as_shape(rect, radius));
                ui.painter().rect_filled(rect, radius, t::scrim(255));
                self.paint_poster(ui, rect, &last.video_id);
                ui.painter().rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.0_f32, t::media_line()),
                    egui::StrokeKind::Outside,
                );
            });
    }

    fn mini_player_ui(
        &self,
        ui: &mut Ui,
        rect: Rect,
        screen: Rect,
        snapshot: crate::embed::Snapshot,
        forced: bool,
    ) -> Option<Action> {
        let (rect, surface) = ui.allocate_exact_size(rect.size(), Sense::click_and_drag());
        let id = self.player.now().map(|now| now.video_id.as_str()).unwrap_or_default();
        let radius = CornerRadius::same(t::RADIUS_FLOAT);
        ui.painter().add(t::float_shadow().as_shape(rect, radius));
        ui.painter().rect_filled(rect, radius, t::scrim(255));
        self.paint_poster(ui, rect, id);
        if snapshot.started {
            self.player.paint_surface(ui, rect, f32::from(t::RADIUS_FLOAT), is_resizing(ui));
        }
        // A letterboxed picture is black at its sides, like the page under it;
        // the edge keeps the player's outline.
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, t::media_line()),
            egui::StrokeKind::Outside,
        );

        let mut action = None;
        if surface.dragged() {
            let moved = pip::mini_rect_with_width(
                screen,
                t::TOP_BAR_HEIGHT,
                pip::mini_offset(screen, rect.translate(surface.drag_delta())),
                rect.width(),
            );
            action = Some(Action::MoveMini(pip::mini_offset(screen, moved)));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if surface.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let hovered = forced || ui.rect_contains_pointer(rect);
        let show = hovered || snapshot.paused || surface.dragged();
        let alpha = ui
            .ctx()
            .animate_bool_with_time(egui::Id::new("mini-player-controls"), show, 0.15);
        let grip = Rect::from_min_size(rect.min, Vec2::splat(8.0));
        if let Some(delta) = resize_corner(ui, grip, egui::CursorIcon::ResizeNorthWest) {
            return Some(Action::ResizeMini(rect.width() - delta));
        }
        if alpha <= 0.004 {
            if surface.clicked() {
                action = Some(Action::OpenPage);
            }
            return action;
        }
        ui.painter()
            .rect_filled(rect, radius, t::scrim((90.0 * alpha) as u8));
        let mut controls = ui.new_child(egui::UiBuilder::new().id_salt("mini-controls").max_rect(rect));
        controls.set_opacity(alpha);

        let corner = 30.0;
        let inset = 8.0;
        let expand = Rect::from_min_size(rect.min + Vec2::splat(inset), Vec2::splat(corner));
        let close = Rect::from_min_size(
            egui::pos2(rect.right() - inset - corner, rect.top() + inset),
            Vec2::splat(corner),
        );
        let pop = close.translate(Vec2::new(-(corner + 6.0), 0.0));
        let mut pressed = false;
        // A labelled button where it fits, so the way back to the video's
        // page is plain to see; a narrow player keeps the round one.
        let open = open_page_place(&controls, expand, pop.left() - 6.0);
        if open_page_button(&controls, open, "mini-expand").clicked() {
            action = Some(Action::OpenPage);
            pressed = true;
        }
        if overlay_button(&controls, pop, "mini-pop", t::Icon::PopOut, "Pop out").clicked() {
            action = Some(Action::PopOut);
            pressed = true;
        }
        if overlay_button(&controls, close, "mini-close", t::Icon::Close, "Close").clicked() {
            action = Some(Action::Stop);
            pressed = true;
        }
        let play = Rect::from_center_size(rect.center(), Vec2::splat(44.0));
        let mut center = controls.new_child(egui::UiBuilder::new().max_rect(play));
        let (icon, hint) = transport_icon(snapshot.paused);
        if t::player_primary_button(&mut center, icon, 44.0).on_hover_text(hint).clicked() {
            action = Some(Action::TogglePause);
            pressed = true;
        }
        let duration = snapshot.duration.max(0.0);
        if duration > 0.0 {
            let track = Rect::from_min_size(
                egui::pos2(rect.left() + 10.0, rect.bottom() - 8.0),
                Vec2::new(rect.width() - 20.0, 3.0),
            );
            let fraction = (snapshot.position / duration).clamp(0.0, 1.0) as f32;
            let painter = controls.painter();
            painter.rect_filled(track, CornerRadius::same(2), t::media_line());
            painter.rect_filled(
                Rect::from_min_size(track.min, Vec2::new(track.width() * fraction, track.height())),
                CornerRadius::same(2),
                t::accent(),
            );
        }
        if !pressed && surface.clicked() {
            action = Some(Action::OpenPage);
        }
        action
    }

    // ------------------------------------------------------------- pop-out

    fn pop_out_window(&mut self, ctx: &egui::Context) {
        if !self.away.popout.shown {
            self.away.popout.shown = true;
            let fallback = ctx
                .input(|input| input.viewport().outer_rect)
                .map(|main| {
                    Rect::from_min_size(
                        egui::pos2(main.right() - POPOUT_SIZE.x - 32.0, main.bottom() - POPOUT_SIZE.y - 32.0),
                        POPOUT_SIZE,
                    )
                });
            self.away.popout.opens_at = self.away.popout.view_state.lock().ok().and_then(|state| state.seen).or(fallback);
        }
        let icon = self
            .away
            .popout
            .icon
            .get_or_insert_with(|| Arc::new(crate::window_icon()))
            .clone();
        let place = self.away.popout.opens_at;
        // egui compares the builder with the last frame's and applies what
        // changed, so the pin and the border switch take effect at once.
        let mut builder = egui::ViewportBuilder::default()
            .with_title(self.player.now().map(|now| now.title.as_str()).unwrap_or("UnlistD"))
            .with_app_id("unlistd")
            .with_icon(icon)
            .with_min_inner_size([240.0, 135.0])
            .with_resizable(false)
            .with_decorations(!self.away.borderless)
            .with_window_level(if self.away.on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            });
        builder = match place {
            Some(place) => builder.with_position(place.min).with_inner_size(place.size()),
            None => builder.with_inner_size(POPOUT_SIZE),
        };
        let Some(now) = self.player.now() else { return };
        let snapshot = self.player.snapshot();
        let poster = (!snapshot.started).then(|| {
            self.thumbs.get(ctx, &format!("{}-maxres", now.video_id),
                format!("https://i.ytimg.com/vi/{}/maxresdefault.jpg", now.video_id))
                .or_else(|| self.thumbs.get(ctx, &format!("{}-mq", now.video_id),
                    format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", now.video_id)))
        }).flatten();
        self.finish_pop_out_capture(ctx);
        let Some(now) = self.player.now() else { return };
        let view = PopOutView {
            video_id: Arc::from(now.video_id.as_str()),
            title: now.title.clone(),
            poster,
            surface: self.player.embedded.surface(),
            volume: self.player.volume(),
            muted: self.player.muted,
            live: self.is_live(&now.video_id),
            pinned: self.away.on_top,
            borderless: self.away.borderless,
            force_controls: self.away.aids.hover == Some(HoverAid::PopOut),
            state: Arc::clone(&self.away.popout.view_state),
            tx: self.tx.clone(),
            capture: self.away.popout.capture.clone(),
        };
        let audio_controls = (view.volume, view.muted);
        ctx.show_viewport_deferred(popout_id(), builder, move |ctx, _| view.show(ctx));
        if self.away.popout.audio_controls.replace(audio_controls) != Some(audio_controls) {
            ctx.request_repaint_of(popout_id());
        }
    }

    /// UNLISTD_SHOT for the pop-out window: read its picture back from its
    /// own drawing, then close the app the way the main capture does.
    fn finish_pop_out_capture(&mut self, ctx: &egui::Context) {
        let Some(slot) = self.away.popout.capture.clone() else {
            return;
        };
        let image = slot.lock().ok().and_then(|mut slot| slot.take());
        if let (Some(image), Some(path)) = (image, self.shot_path.as_ref()) {
            let [width, height] = image.size;
            let bytes: Vec<u8> = image.pixels.iter().flat_map(|pixel| pixel.to_array()).collect();
            if let Some(buffer) = image::RgbaImage::from_raw(width as u32, height as u32, bytes) {
                if let Err(err) = buffer.save(path) {
                    eprintln!("could not save {}: {err}", path.display());
                }
            }
            eprintln!("saved pop-out screenshot to {}", path.display());
            self.away.popout.capture = None;
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
        }
    }

    /// Ask for a capture of the pop-out window once it is open. Returns
    /// whether it was asked.
    pub(super) fn ask_pop_out_capture(&mut self) -> bool {
        if !self.away.popout.shown || self.away.popout.capture.is_some() {
            return false;
        }
        self.away.popout.capture = Some(Arc::new(Mutex::new(None)));
        true
    }

    // ----------------------------------------------------------- keyboard

    /// Space or K, J, L, the arrows and M, as on the watch page. The pop-out
    /// window takes them too, with its own keyboard input.
    pub(super) fn transport_keys(&mut self, ctx: &egui::Context) {
        for action in transport_actions(ctx, self.player.volume()) {
            self.act(action);
        }
    }

    // ------------------------------------------------------- watch page

    /// The watch page's player while the picture is in the pop-out window:
    /// the poster, saying so, with a way to bring it back.
    pub(super) fn popped_out_poster(&mut self, ui: &mut Ui, poster: Rect, id: &str) {
        self.paint_poster(ui, poster, id);
        ui.painter()
            .rect_filled(poster, CornerRadius::same(t::RADIUS_CARD), t::scrim(165));
        let center = poster.center();
        t::paint_icon(
            ui.painter(),
            Rect::from_center_size(egui::pos2(center.x, center.y - 44.0), Vec2::splat(30.0)),
            &t::Icon::PopOut,
            t::dim(),
        );
        ui.painter().text(
            egui::pos2(center.x, center.y - 10.0),
            Align2::CENTER_CENTER,
            "Playing in the pop-out window",
            t::semibold(16.0),
            t::text(),
        );
        let button = Rect::from_center_size(egui::pos2(center.x, center.y + 30.0), Vec2::new(132.0, 32.0));
        // A child, so the button does not move the page's own layout.
        let clicked = t::button_at(ui, button, t::Kind::Accent, "Bring it back", 13.0).clicked();
        if clicked {
            self.bring_back(false);
        }
    }

    // ------------------------------------------------------- now playing

    /// The sidebar's Now playing bar, while there is a playing video: what
    /// plays, a play/pause button under the pointer, and Stop.
    pub(super) fn now_playing(&mut self, ui: &mut Ui) {
        let Some(now) = self.player.now() else {
            return;
        };
        let snapshot = self.player.snapshot();
        let width = ui.available_width();
        let (rect, bar) = ui.allocate_exact_size(Vec2::new(width, NOW_PLAYING_HEIGHT), Sense::click());
        let forced = self.away.aids.hover == Some(HoverAid::NowPlaying);
        let hovered = forced || ui.rect_contains_pointer(rect);
        let painter = ui.painter();
        let radius = CornerRadius::same(t::RADIUS);
        if hovered {
            painter.rect_filled(rect, radius, t::tint(t::TINT_HOVER));
        }
        painter.rect_stroke(rect, radius, Stroke::new(1.0_f32, t::line()), egui::StrokeKind::Inside);
        if snapshot.duration > 0.0 {
            let fraction = (snapshot.position / snapshot.duration).clamp(0.0, 1.0) as f32;
            let foot = Rect::from_min_size(
                egui::pos2(rect.left() + t::SPACE_3, rect.bottom() - 3.0),
                Vec2::new((rect.width() - 2.0 * t::SPACE_3) * fraction, 2.0),
            );
            painter.rect_filled(foot, CornerRadius::same(1), t::accent());
        }

        let icon_rect = Rect::from_center_size(egui::pos2(rect.left() + 26.0, rect.center().y), Vec2::splat(32.0));
        let toggle = ui
            .interact(icon_rect, ui.id().with("now-playing-toggle"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let held = toggle.is_pointer_button_down_on();
        let (glyph, color, fill) = if hovered {
            let (glyph, _) = transport_icon(snapshot.paused);
            let fill = if held {
                t::TINT_HELD + 10
            } else if toggle.hovered() {
                t::TINT_HELD
            } else {
                t::TINT_HOVER
            };
            (glyph, t::text(), fill)
        } else if snapshot.paused {
            (t::Icon::Pause, t::dim(), t::TINT_HOVER)
        } else {
            (t::Icon::Volume, t::text(), t::TINT_SELECTED)
        };
        painter.circle_filled(icon_rect.center(), 16.0, t::tint(fill));
        let glyph_size = if held { 16.0 } else { 17.0 };
        t::paint_icon(painter, Rect::from_center_size(icon_rect.center(), Vec2::splat(glyph_size)), &glyph, color);

        let stop_rect = Rect::from_center_size(egui::pos2(rect.right() - 18.0, rect.center().y), Vec2::splat(24.0));
        let text_left = icon_rect.right() + 10.0;
        let text_right = if hovered { stop_rect.left() - 6.0 } else { rect.right() - 12.0 };
        let text_width = (text_right - text_left).max(0.0);
        let title_color = if snapshot.paused && !hovered { t::dim() } else { t::text() };
        let title = elided(painter, &now.title, t::medium(13.0), title_color, text_width);
        // While casting, the line under the title says where it plays.
        let line = match &self.player.cast {
            Some(remote) => format!("On {}", remote.device.name),
            None => now.channel_name.clone(),
        };
        let channel = elided(painter, &line, t::regular(11.0), t::dim_2(), text_width);
        let gap = 3.0;
        let block = title.size().y + gap + channel.size().y;
        let top = rect.center().y - block * 0.5;
        let channel_top = top + title.size().y + gap;
        painter.galley(egui::pos2(text_left, top), title, title_color);
        painter.galley(egui::pos2(text_left, channel_top), channel, t::dim_2());

        let mut stop = None;
        if hovered {
            let response = ui
                .interact(stop_rect, ui.id().with("now-playing-stop"), Sense::click())
                .on_hover_text("Stop")
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            t::paint_chrome_button(ui, stop_rect, &response, true, |painter, rect, color| {
                t::paint_icon(painter, Rect::from_center_size(rect.center(), rect.size() * 0.58), &t::Icon::Close, color);
            });
            stop = Some(response);
        }
        let toggle_hint = if snapshot.paused { "Play" } else { "Pause" };
        let toggle = toggle.on_hover_text(toggle_hint);
        let bar = bar.on_hover_cursor(egui::CursorIcon::PointingHand);
        if toggle.clicked() {
            self.act(Action::TogglePause);
        } else if stop.is_some_and(|stop| stop.clicked()) {
            self.act(Action::Stop);
        } else if bar.clicked() {
            self.act(Action::OpenPage);
        }
    }

    // ------------------------------------------------------------ setting

    /// "When you browse away from a playing video", in the Playback card. It
    /// belongs to this device and applies at once.
    pub(super) fn away_picture_setting(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("When you browse away from a playing video").size(12.0).color(t::dim()));
        if self.settings.playback == "mpv" {
            ui.label(
                RichText::new(
                    "The separate mpv window keeps the picture. The sound plays on while you browse, and Now playing in the sidebar controls it.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            return;
        }
        let mut choice = self.away.picture;
        ui.horizontal_wrapped(|ui| {
            for option in AwayPicture::ALL {
                ui.radio_value(&mut choice, option, option.label());
            }
        });
        if choice != self.away.picture {
            let stored = self.with_db(|conn| db::set_setting(conn, "away_picture", choice.setting()).is_ok());
            if stored == Some(true) {
                self.away.picture = choice;
            } else {
                self.toast("Could not save that setting");
            }
        }
        let mut on_top = self.away.on_top;
        if t::checkbox(ui, &mut on_top, "Keep the pop-out window on top").changed() && self.store_away_flag("popout_on_top", on_top) {
            self.away.on_top = on_top;
        }
        let mut borderless = self.away.borderless;
        if t::checkbox(ui, &mut borderless, "Pop-out window without a border").changed()
            && self.store_away_flag("popout_borderless", borderless)
        {
            self.away.borderless = borderless;
        }
        ui.label(
            RichText::new(
                "A video keeps playing when you open another page. Pop out from the player puts it in its own window at any time. This applies at once.",
            )
            .size(11.0)
            .color(t::dim_2()),
        );
    }
}

/// Whether the next video in the queue opens its page when one ends: only
/// when the ended video's page is the one shown. On any other page it plays
/// where the last one did, and the user stays where they are.
pub(super) fn next_opens_its_page(route: &Route, ended: Option<&str>) -> bool {
    ended.is_some_and(|id| matches!(route, Route::Watch(shown) if shown == id))
}

/// The longest frame the mini player's motion counts, in seconds: after an
/// idle stretch the first frame would otherwise carry the whole pause and
/// jump to the end.
const MAX_MINI_STEP: f32 = 0.05;

/// The mini player's travel after a frame of `dt` seconds: toward 1 while it
/// is `wanted`, toward 0 while it is not, at the pace of its arrival or its
/// leaving times the app's animation speed `scale`. Where it is drawn is a
/// function of this value alone, so leaving retraces the arrival and a turn
/// mid-way continues from where it is. With the speed Off it is in place or
/// gone at once.
fn mini_step(travel: f32, wanted: bool, dt: f32, scale: f32) -> f32 {
    let target = if wanted { 1.0 } else { 0.0 };
    let seconds = if wanted { t::PANEL_SECONDS } else { MINI_LEAVE_SECONDS } * scale;
    if seconds <= 0.0 {
        return target;
    }
    let step = dt.max(0.0) / seconds;
    if wanted {
        (travel + step).min(target)
    } else {
        (travel - step).max(target)
    }
}

/// The play or pause glyph for a state, with its hint.
fn transport_icon(paused: bool) -> (t::Icon, &'static str) {
    if paused {
        (t::Icon::Play, "Play (Space)")
    } else {
        (t::Icon::Pause, "Pause (Space)")
    }
}

/// A round button over the picture: a dark disc keeps the glyph legible over
/// bright and dark video alike.
fn overlay_button(ui: &Ui, rect: Rect, id: &str, icon: t::Icon, hint: &str) -> egui::Response {
    toggle_button(ui, rect, id, icon, false, hint)
}

/// `overlay_button` for a switch. While it is on the disc is white with a
/// dark glyph, the way a chosen chip is a neutral fill: the accent is kept
/// for the action and the focus.
fn toggle_button(ui: &Ui, rect: Rect, id: &str, icon: t::Icon, on: bool, hint: &str) -> egui::Response {
    let response = ui
        .interact(rect, ui.id().with(id), Sense::click())
        .on_hover_text(hint)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let held = response.is_pointer_button_down_on();
    let fill = match (on, held, response.hovered()) {
        (true, true, _) => t::dim(),
        (true, false, true) => t::ON_MEDIA,
        (true, false, false) => t::text(),
        (false, true, _) => t::scrim(250),
        (false, false, true) => t::scrim(220),
        (false, false, false) => t::scrim(150),
    };
    let color = if on { t::bg() } else { t::ON_MEDIA };
    ui.painter().circle_filled(rect.center(), rect.width() * 0.5, fill);
    let glyph = rect.width() * if held { 0.52 } else { 0.56 };
    t::paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(glyph)), &icon, color);
    response
}

/// The label of the button that opens the playing video's page.
const OPEN_PAGE_LABEL: &str = "Open player";

/// Where the open-page button goes: a pill from `round`'s top-left corner
/// when its label fits before `right`, else the round button itself.
fn open_page_place(ui: &Ui, round: Rect, right: f32) -> Rect {
    let label = ui.painter().layout_no_wrap(OPEN_PAGE_LABEL.to_owned(), t::semibold(12.0), t::ON_MEDIA);
    let width = round.height() * 0.95 + label.size().x + 12.0;
    if round.left() + width <= right {
        Rect::from_min_size(round.min, Vec2::new(width, round.height()))
    } else {
        round
    }
}

/// The button over the picture that opens the playing video's page: a pill
/// with the label in `rect` when it is wider than tall, else a round one.
fn open_page_button(ui: &Ui, rect: Rect, id: &str) -> egui::Response {
    let hint = "Back to the video's page";
    if rect.width() <= rect.height() {
        return overlay_button(ui, rect, id, t::Icon::Expand, hint);
    }
    let response = ui
        .interact(rect, ui.id().with(id), Sense::click())
        .on_hover_text(hint)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let held = response.is_pointer_button_down_on();
    let fill = match (held, response.hovered()) {
        (true, _) => t::scrim(250),
        (false, true) => t::scrim(220),
        (false, false) => t::scrim(170),
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same((rect.height() * 0.5) as u8), fill);
    let glyph = rect.height() * if held { 0.46 } else { 0.5 };
    let icon = Rect::from_center_size(egui::pos2(rect.left() + rect.height() * 0.5, rect.center().y), Vec2::splat(glyph));
    t::paint_icon(painter, icon, &t::Icon::Expand, t::ON_MEDIA);
    painter.text(
        egui::pos2(rect.left() + rect.height() * 0.9, rect.center().y),
        Align2::LEFT_CENTER,
        OPEN_PAGE_LABEL,
        t::semibold(12.0),
        t::ON_MEDIA,
    );
    response
}

/// One line of text cut with an ellipsis to `width`.
fn elided(painter: &egui::Painter, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    painter.layout_job(job)
}

/// A shade that fades out from one edge of `rect`, so controls read over a
/// bright picture without darkening all of it.
fn scrim(painter: &egui::Painter, rect: Rect, from_top: bool, alpha: u8) {
    let dark = t::scrim(alpha);
    let (top, bottom) = if from_top {
        (dark, Color32::TRANSPARENT)
    } else {
        (Color32::TRANSPARENT, dark)
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

fn resize_id(ui: &Ui) -> egui::Id {
    ui.id().with("video-resize-corner")
}

fn is_resizing(ui: &Ui) -> bool {
    ui.ctx().is_being_dragged(resize_id(ui))
}

/// Project a pointer move onto the 16:9 diagonal so both axes resize together.
fn resize_corner(ui: &Ui, rect: Rect, cursor: egui::CursorIcon) -> Option<f32> {
    let grip = ui.interact(rect, resize_id(ui), Sense::drag())
        .on_hover_cursor(cursor);
    let color = if grip.hovered() || grip.dragged() { t::ON_MEDIA } else { t::media_line() };
    let center = rect.center();
    ui.painter().line_segment([center + Vec2::new(-2.0, 2.0), center + Vec2::new(2.0, -2.0)], Stroke::new(1.5_f32, color));
    let slope = 9.0 / 16.0;
    let delta = grip.drag_delta();
    grip.dragged().then_some((delta.x + slope * delta.y) / (1.0 + slope * slope))
}

impl PopOutView {
    fn show(&self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.send(ctx, Action::BringBack { focus_app: false });
            return;
        }
        let (outer, inner, fullscreen, monitor, moved) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.outer_rect, viewport.inner_rect, viewport.fullscreen.unwrap_or(false),
                viewport.monitor_size, input.pointer.delta() != Vec2::ZERO)
        });
        if fullscreen && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        let recent = if let Ok(mut state) = self.state.lock() {
            if let (false, Some(outer), Some(inner)) = (fullscreen, outer, inner) {
                state.seen = Some(Rect::from_min_size(outer.min, inner.size()));
            }
            if moved {
                state.pointer_moved = Some(Instant::now());
            }
            state.pointer_moved.is_some_and(|at| at.elapsed() < CONTROLS_LINGER)
        } else {
            false
        };
        let snapshot = self.surface.as_ref().map_or_else(Default::default, crate::embed::Surface::snapshot);
        let mut actions = if ctx.wants_keyboard_input() {
            Vec::new()
        } else {
            transport_actions(ctx, self.volume)
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(t::scrim(255)))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let surface = ui.interact(rect, egui::Id::new("popout-surface"), Sense::click_and_drag());
                if snapshot.started {
                    if let Some(video) = &self.surface {
                        video.paint(ui, rect, 0.0, is_resizing(ui));
                    }
                } else {
                    let width = rect.width().min(rect.height() * 16.0 / 9.0);
                    let poster = Rect::from_center_size(rect.center(), Vec2::new(width, width * 9.0 / 16.0));
                    if let Some(texture) = &self.poster {
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
                            .corner_radius(CornerRadius::same(t::RADIUS_CARD))
                            .paint_at(ui, poster);
                    } else {
                        t::placeholder_thumbnail(ui.painter(), poster);
                    }
                }
                if self.borderless && surface.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if surface.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
                }
                self.pop_out_controls(ui, rect, snapshot, &mut actions, recent);
                if !fullscreen {
                    let grip = Rect::from_min_max(rect.max - Vec2::splat(16.0), rect.max);
                    let delta = resize_corner(ui, grip, egui::CursorIcon::ResizeSouthEast);
                    let width = self.state.lock().ok().and_then(|mut state| {
                        state.resize_width = delta.map(|delta| {
                            let limit = monitor.map_or(1920.0, |size| size.x.min(size.y * 16.0 / 9.0)).max(240.0);
                            (state.resize_width.unwrap_or(rect.width()) + delta).clamp(240.0, limit)
                        });
                        state.resize_width
                    });
                    if let Some(width) = width {
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(width, width * 9.0 / 16.0)));
                    }
                }
            });
        for action in actions {
            self.send(ctx, action);
        }
        if recent {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if let Some(slot) = &self.capture {
            let slot = Arc::clone(slot);
            let repaint = ctx.clone();
            let callback = egui_glow::CallbackFn::new(move |info, painter| {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(painter.read_screen_rgba(info.screen_size_px));
                }
                repaint.request_repaint_of(egui::ViewportId::ROOT);
            });
            ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::new("popout-capture")))
                .add(egui::PaintCallback { rect: ctx.screen_rect(), callback: Arc::new(callback) });
        }
    }

    fn send(&self, ctx: &egui::Context, action: Action) {
        if self.tx.send(Msg::PopOutAction(Arc::clone(&self.video_id), action)).is_ok() {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    fn pop_out_controls(
        &self,
        ui: &mut Ui,
        rect: Rect,
        snapshot: crate::embed::Snapshot,
        actions: &mut Vec<Action>,
        recent: bool,
    ) {
        let pointer_in = ui.rect_contains_pointer(rect);
        let show = self.force_controls
            || snapshot.paused
            || !snapshot.started
            || (pointer_in && recent);
        let alpha = ui
            .ctx()
            .animate_bool_with_time(egui::Id::new("popout-controls"), show, 0.15);
        if alpha <= 0.004 {
            return;
        }
        let top_band = Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + 64.0));
        let bottom_band = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 84.0), rect.max);
        scrim(ui.painter(), top_band, true, (170.0 * alpha) as u8);
        scrim(ui.painter(), bottom_band, false, (190.0 * alpha) as u8);
        let mut controls = ui.new_child(egui::UiBuilder::new().id_salt("popout-controls").max_rect(rect));
        controls.set_opacity(alpha);

        // Top right: pin, back to the app, close.
        let size = 30.0;
        let inset = 10.0;
        let close = Rect::from_min_size(
            egui::pos2(rect.right() - inset - size, rect.top() + inset),
            Vec2::splat(size),
        );
        let back = close.translate(Vec2::new(-(size + 6.0), 0.0));
        let pin = back.translate(Vec2::new(-(size + 6.0), 0.0));
        if overlay_button(&controls, close, "popout-close", t::Icon::Close, "Close the pop-out window").clicked() {
            actions.push(Action::BringBack { focus_app: false });
        }
        if overlay_button(&controls, back, "popout-back", t::Icon::PopIn, "Back to the app").clicked() {
            actions.push(Action::BringBack { focus_app: true });
        }
        let pin_hint = if self.pinned { "Kept on top. Click to stop" } else { "Keep on top" };
        if toggle_button(&controls, pin, "popout-pin", t::Icon::Pin, self.pinned, pin_hint).clicked() {
            actions.push(Action::TogglePin);
        }

        // Top left: back to the video's page in the app, then the title up
        // to the buttons.
        let open = open_page_place(
            &controls,
            Rect::from_min_size(rect.min + Vec2::splat(inset), Vec2::splat(size)),
            pin.left() - 6.0,
        );
        if open_page_button(&controls, open, "popout-open-page").clicked() {
            actions.push(Action::OpenPage);
            actions.push(Action::BringBack { focus_app: true });
        }
        {
            let left = open.right() + 10.0;
            let width = (pin.left() - left - inset).max(0.0);
            if width > 40.0 {
                let galley = elided(controls.painter(), &self.title, t::semibold(13.0), t::ON_MEDIA, width);
                let top = rect.top() + inset + (size - galley.size().y) * 0.5;
                controls.painter().galley(egui::pos2(left, top), galley, t::ON_MEDIA);
            }
        }

        // Middle: play and pause.
        if rect.height() >= 150.0 {
            let play = Rect::from_center_size(rect.center(), Vec2::splat(48.0));
            let mut center = controls.new_child(egui::UiBuilder::new().max_rect(play));
            let (icon, hint) = transport_icon(snapshot.paused);
            if t::player_primary_button(&mut center, icon, 48.0).on_hover_text(hint).clicked() {
                actions.push(Action::TogglePause);
            }
        }

        // Bottom: the seek bar, then the time and the volume.
        let duration = if self.live {
            0.0
        } else {
            snapshot.duration.max(0.0)
        };
        let bar = Rect::from_min_max(
            egui::pos2(rect.left() + 14.0, rect.bottom() - 66.0),
            egui::pos2(rect.right() - 14.0, rect.bottom() - 42.0),
        );
        let mut seek = controls.new_child(egui::UiBuilder::new().max_rect(bar));
        let fraction = if duration > 0.0 { (snapshot.position / duration) as f32 } else { 0.0 };
        let (_, _, target) = t::progress(&mut seek, bar.width(), fraction, 4.0, t::accent());
        if let (Some(target), true) = (target, duration > 0.0) {
            actions.push(Action::SeekTo(target as f64 * duration));
        }

        let row = Rect::from_min_max(
            egui::pos2(rect.left() + 10.0, rect.bottom() - 44.0),
            egui::pos2(rect.right() - 10.0, rect.bottom() - 8.0),
        );
        let mut bottom = controls.new_child(
            egui::UiBuilder::new()
                .max_rect(row)
                .layout(Layout::left_to_right(Align::Center)),
        );
        bottom.spacing_mut().item_spacing.x = 4.0;
        let (icon, hint) = transport_icon(snapshot.paused);
        if rect.height() < 150.0 && t::player_icon_button(&mut bottom, icon, 32.0).on_hover_text(hint).clicked() {
            actions.push(Action::TogglePause);
        }
        bottom.add_space(4.0);
        let clock = if duration > 0.0 {
            format!("{} / {}", t::format_clock(snapshot.position), t::format_clock(duration))
        } else {
            t::format_clock(snapshot.position)
        };
        t::steady_text(&mut bottom, &clock, t::medium(12.0), t::ON_MEDIA);
        bottom.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let volume = self.volume;
            let muted = self.muted;
            if rect.width() >= 320.0 {
                let shown = if muted { 0.0 } else { volume as f32 / 130.0 };
                let (slider, _, target) = t::progress(ui, 72.0, shown, 3.0, t::ON_MEDIA);
                slider.on_hover_text(format!("Volume {volume}% (Up / Down)"));
                if let Some(target) = target {
                    actions.push(Action::Volume((target * 130.0).round() as i32));
                }
            }
            let (icon, hint) = if muted {
                (t::Icon::VolumeMuted, "Unmute (M)")
            } else {
                (t::Icon::Volume, "Mute (M)")
            };
            if t::player_icon_button(ui, icon, 32.0).on_hover_text(hint).clicked() {
                actions.push(Action::ToggleMute);
            }
        });
    }

}

fn transport_actions(ctx: &egui::Context, volume: i32) -> Vec<Action> {
    ctx.input(|input| {
        let mut actions = Vec::new();
        if input.key_pressed(egui::Key::Space) || input.key_pressed(egui::Key::K) {
            actions.push(Action::TogglePause);
        }
        for (key, change) in [
            (egui::Key::J, -10.0), (egui::Key::L, 10.0),
            (egui::Key::ArrowLeft, -5.0), (egui::Key::ArrowRight, 5.0),
        ] {
            if input.key_pressed(key) {
                actions.push(Action::SeekBy(change));
            }
        }
        if input.key_pressed(egui::Key::ArrowUp) {
            actions.push(Action::Volume(volume + 5));
        }
        if input.key_pressed(egui::Key::ArrowDown) {
            actions.push(Action::Volume(volume - 5));
        }
        if input.key_pressed(egui::Key::M) {
            actions.push(Action::ToggleMute);
        }
        actions
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hover_aid_names_each_control() {
        assert_eq!(hover_aid("mini"), Some(HoverAid::Mini));
        assert_eq!(hover_aid(" popout "), Some(HoverAid::PopOut));
        assert_eq!(hover_aid("nowplaying"), Some(HoverAid::NowPlaying));
        assert_eq!(hover_aid("sidebar"), None);
    }

    #[test]
    fn the_next_video_opens_its_page_only_from_the_ended_videos_page() {
        let watching = Route::Watch("jNQXAC9IVRw".to_string());
        assert!(next_opens_its_page(&watching, Some("jNQXAC9IVRw")));
        assert!(!next_opens_its_page(&Route::Subscriptions, Some("jNQXAC9IVRw")));
        assert!(!next_opens_its_page(&Route::Watch("dQw4w9WgXcQ".to_string()), Some("jNQXAC9IVRw")));
        assert!(!next_opens_its_page(&watching, None));
    }

    /// Runs the mini player's motion for `seconds` in 60 Hz frames.
    fn run_mini(mut travel: f32, wanted: bool, seconds: f32, scale: f32) -> f32 {
        let frames = (seconds * 60.0).round() as usize;
        for _ in 0..frames {
            travel = mini_step(travel, wanted, 1.0 / 60.0, scale);
        }
        travel
    }

    #[test]
    fn the_mini_player_leaves_within_a_fifth_of_a_second() {
        assert_eq!(run_mini(0.0, true, t::PANEL_SECONDS + 0.02, 1.0), 1.0);
        assert!(run_mini(1.0, false, 0.1, 1.0) > 0.0, "it is still on its way at 0.1 s");
        assert_eq!(run_mini(1.0, false, MINI_LEAVE_SECONDS + 0.02, 1.0), 0.0);
        // Slow speed stretches the leaving, as it does the arrival.
        assert!(run_mini(1.0, false, MINI_LEAVE_SECONDS + 0.02, 1.65) > 0.0);
    }

    #[test]
    fn a_leaving_mini_player_needed_again_turns_back_from_where_it_is() {
        let half_out = run_mini(1.0, false, 0.1, 1.0);
        assert!(half_out > 0.3 && half_out < 0.7, "{half_out}");
        // One frame later it is a frame's step further in, not back at the
        // start of an arrival or at its end.
        let turned = mini_step(half_out, true, 1.0 / 60.0, 1.0);
        assert!(turned > half_out && turned - half_out < 0.1, "{half_out} -> {turned}");
        // Its place is a function of the travel alone, so the turn is
        // continuous on screen too.
        assert!((t::ease_drawer(turned) - t::ease_drawer(half_out)).abs() < 0.1);
    }

    #[test]
    fn with_the_speed_off_the_mini_player_comes_and_goes_at_once() {
        assert_eq!(mini_step(0.0, true, 1.0 / 60.0, 0.0), 1.0);
        assert_eq!(mini_step(1.0, false, 1.0 / 60.0, 0.0), 0.0);
        assert_eq!(mini_step(0.4, false, 0.0, 0.0), 0.0);
    }

    #[test]
    fn the_mini_player_stays_where_it_is_once_there() {
        assert_eq!(mini_step(1.0, true, 1.0 / 60.0, 1.0), 1.0);
        assert_eq!(mini_step(0.0, false, 1.0 / 60.0, 1.0), 0.0);
    }

    #[test]
    fn the_transport_glyph_offers_what_a_click_does() {
        assert_eq!(transport_icon(true).0.key(), "play");
        assert_eq!(transport_icon(false).0.key(), "pause");
    }
}
