//! Casting from the app: the Cast button and its list of devices, the
//! session with the device a video plays on, and what the player turns into
//! meanwhile, a remote for the device.
//!
//! The protocol, the search for devices and the relay the device fetches
//! the video from live in `unlistd_cast`. Here they meet the player: while a
//! cast runs, `Backend` sends every play, pause, seek, volume and load to
//! the device instead of to mpv, and its snapshot is the device's status.

use super::*;
use unlistd_cast::control::{Ended, Failure, Phase, Status};
use unlistd_cast::discovery::{Browser, Device, Discovery};
use unlistd_cast::relay::Relay;
use unlistd_cast::session::{Command, Session, Video};

/// How long the search for devices goes on after the menu closed, so that
/// opening it again finds the list already there.
const SEARCH_LINGER: Duration = Duration::from_secs(30);
/// How long the menu says it is looking before it says nothing was found.
const SEARCH_PATIENCE: Duration = Duration::from_secs(6);
/// How long closing the app waits for the device to hear that the cast ends.
const FINISH_WAIT: Duration = Duration::from_millis(800);
/// How often a dragged volume slider is sent to the device.
const VOLUME_EVERY: Duration = Duration::from_millis(100);
/// How long the volume the app asked for is what it shows, while the
/// device's own word on it catches up.
const VOLUME_SHOWN: Duration = Duration::from_millis(1500);
/// How many times a video that broke off on the device is fetched again
/// and reloaded where it was.
const RECOVERIES: u32 = 2;

/// The app's casting apart from the session: the search for devices and the
/// relay every cast is served through.
#[derive(Default)]
pub(super) struct CastState {
    /// The mDNS responder, from the first search until the app closes.
    browser: Option<Browser>,
    /// Looking for devices, from when the menu opens.
    discovery: Option<Discovery>,
    /// When the search started, for the menu's "Looking…".
    search_started: Option<Instant>,
    /// When the menu was last open.
    menu_seen: Option<Instant>,
    /// Why the last search could not start.
    search_failed: Option<String>,
    /// The relay, from the first cast until the app closes.
    relay: Option<Arc<Relay>>,
    /// The cast menu was open in the last frame, so the controls over the
    /// picture stay up while it is.
    pub(super) menu_open: bool,
    /// The menu was drawn open in this frame.
    menu_drawn: bool,
}

/// The video on a cast device, as `Backend` keeps it.
pub(super) struct Remote {
    session: Session,
    /// The device's name, as its owner gave it.
    pub(super) device: String,
    pub(super) now: Option<crate::embed::NowPlaying>,
    /// The session's status, read once a frame once it takes in every
    /// command sent; until then what the last command made of it.
    status: Status,
    /// A video was begun and its stream is still being found. The status
    /// meanwhile is the video before's, which this one must not take for
    /// its own, ended or stopped; and the device still has the video
    /// before, so a pause or a seek waits for this one's load.
    awaiting_load: bool,
    /// Paused or playing, as the app last asked, until the device's status
    /// says so. The status comes a frame or more after a command, and a
    /// video still starting, or reloaded at another quality meanwhile, is to
    /// load as the app shows it.
    asked_paused: Option<bool>,
    /// The volume the app last asked for, and when.
    asked_volume: Option<(i32, Instant)>,
    /// A volume asked for and not sent yet, and when one was last sent.
    unsent_volume: Option<i32>,
    volume_sent: Option<Instant>,
    /// How many times the current video was reloaded after breaking off.
    recoveries: u32,
}

impl Remote {
    fn new(session: Session, device: String) -> Self {
        let status = session.status();
        Self {
            session,
            device,
            now: None,
            status,
            awaiting_load: false,
            asked_paused: None,
            asked_volume: None,
            unsent_volume: None,
            volume_sent: None,
            recoveries: 0,
        }
    }

    pub(super) fn snapshot(&self) -> crate::embed::Snapshot {
        let phase = &self.status.phase;
        crate::embed::Snapshot {
            position: self.status.position_at(Instant::now()),
            duration: self.status.duration.unwrap_or(0.0),
            paused: self.is_paused(),
            ended: *phase == Phase::Finished,
            started: matches!(phase, Phase::Buffering | Phase::Playing | Phase::Paused | Phase::Finished),
        }
    }

    /// Paused as the app last asked, or else as the device last said.
    fn is_paused(&self) -> bool {
        self.asked_paused.unwrap_or(self.status.phase == Phase::Paused)
    }

    /// The device's volume, in the player's percent: what the app just
    /// asked for, while the device catches up.
    pub(super) fn volume(&self) -> i32 {
        if let Some((volume, _)) = self.asked_volume.filter(|(_, at)| at.elapsed() < VOLUME_SHOWN) {
            return volume;
        }
        self.status.volume.map_or(100, |level| (level * 100.0).round() as i32)
    }

    pub(super) fn muted(&self) -> bool {
        self.status.muted
    }

    /// A new video, whose stream is still to be found. It plays once loaded,
    /// unless paused before.
    pub(super) fn begin(&mut self, now: crate::embed::NowPlaying) {
        self.status.duration = (now.duration_hint > 0).then_some(now.duration_hint as f64);
        self.now = Some(now);
        self.recoveries = 0;
        self.asked_paused = None;
        self.await_load(0.0);
    }

    /// Shows the video as starting from `position` until its load is sent.
    fn await_load(&mut self, position: f64) {
        self.awaiting_load = true;
        self.status.phase = Phase::Starting;
        self.status.position = position;
        self.status.at = Instant::now();
    }

    /// Takes the session's status, unless a command is still on its way or
    /// a video waits for its stream: the status before either can show a
    /// video the app has moved on from. An ended cast is taken at once.
    /// Sends a volume a dragged slider left behind.
    fn refresh(&mut self) {
        let status = self.session.status();
        if status.is_over() || (self.session.is_settled() && !self.awaiting_load) {
            self.status = status;
            // What was asked for holds until the device agrees, or has no
            // video to pause or play.
            let agrees = match self.status.phase {
                Phase::Paused => self.asked_paused == Some(true),
                Phase::Playing => self.asked_paused == Some(false),
                Phase::Connecting | Phase::Starting | Phase::Buffering => false,
                Phase::Idle | Phase::Finished | Phase::Failed(_) | Phase::Ended(_) => true,
            };
            if agrees {
                self.asked_paused = None;
            }
        }
        if self.volume_sent.is_none_or(|sent| sent.elapsed() >= VOLUME_EVERY) {
            if let Some(volume) = self.unsent_volume.take() {
                self.send_volume(volume);
            }
        }
    }

    /// Plays a resolved stream on the device from `start`, at `rate`.
    pub(super) fn load(&mut self, stream: &Resolved, start: f64, rate: f64) {
        let Some(video) = self.video(stream, start, rate) else {
            return;
        };
        self.awaiting_load = false;
        self.status.phase = Phase::Starting;
        self.status.position = start;
        self.status.at = Instant::now();
        self.status.duration = video.duration;
        self.session.send(Command::Load(Box::new(video)));
    }

    /// What the device is to load for the current video, from `start`, at
    /// `rate`: paused when the app shows it paused, as after a pause while
    /// it started, or before a reload at another quality.
    fn video(&self, stream: &Resolved, start: f64, rate: f64) -> Option<Video> {
        let now = self.now.as_ref()?;
        Some(Video {
            stream: unlistd_cast::session::Stream {
                video: stream.video.clone(),
                audio: stream.audio.clone(),
                variants: stream.cast_variants.clone(),
                live: stream.live,
            },
            title: now.title.clone(),
            channel: now.channel_name.clone(),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", now.video_id)),
            start,
            duration: (now.duration_hint > 0).then_some(now.duration_hint as f64),
            rate,
            paused: self.is_paused(),
        })
    }

    pub(super) fn toggle_pause(&mut self) {
        self.set_paused(!self.is_paused());
    }

    /// Pauses or plays. A video whose stream is still being found takes it
    /// with its load.
    pub(super) fn set_paused(&mut self, paused: bool) {
        self.asked_paused = Some(paused);
        if !self.awaiting_load {
            self.session.send(if paused { Command::Pause } else { Command::Play });
        }
    }

    /// Seeks. A video whose stream is still being found starts there
    /// instead: the app hands its load the place sought.
    pub(super) fn seek_to(&mut self, seconds: f64) {
        if self.awaiting_load {
            self.status.position = seconds.max(0.0);
            self.status.at = Instant::now();
            return;
        }
        self.session.send(Command::Seek(seconds));
    }

    /// The device's volume, in percent. A dragged slider asks every frame;
    /// the device is told ten times a second at most, the last value
    /// always.
    pub(super) fn set_volume(&mut self, volume: i32) {
        let volume = volume.clamp(0, 100);
        self.asked_volume = Some((volume, Instant::now()));
        if self.volume_sent.is_some_and(|sent| sent.elapsed() < VOLUME_EVERY) {
            self.unsent_volume = Some(volume);
            return;
        }
        self.send_volume(volume);
    }

    fn send_volume(&mut self, volume: i32) {
        self.volume_sent = Some(Instant::now());
        self.session.send(Command::Volume(f64::from(volume) / 100.0));
    }

    pub(super) fn set_muted(&self, muted: bool) {
        self.session.send(Command::Muted(muted));
    }

    pub(super) fn set_speed(&self, speed: f64) {
        self.session.send(Command::Rate(speed));
    }

    /// Stops the video. The cast goes on, and the next video the user
    /// opens plays on the device too.
    pub(super) fn stop(&mut self) {
        self.now = None;
        self.awaiting_load = false;
        self.asked_paused = None;
        self.status.phase = Phase::Idle;
        self.session.send(Command::StopVideo);
    }

    /// Ends the cast: the media player closes on the device.
    fn end(self) {
        self.session.send(Command::End);
    }

    /// Ends the cast as the app closes, waiting a moment for the device to
    /// hear it, since the relay it plays from closes with the app.
    pub(super) fn finish(self) {
        self.session.finish(FINISH_WAIT);
    }
}

/// What the user reads when a video did not play on the device.
fn failure_message(device: &str, failure: &Failure) -> String {
    match failure {
        Failure::Unreachable => format!(
            "{device} could not reach this computer for the video. Allow UnlistD through the firewall on private networks, then cast again."
        ),
        Failure::Declined(reason) => format!("{device} would not play the video: {reason}."),
        Failure::Refused(reason) => {
            format!("{device} could not play this video ({reason}). A lower quality may play.")
        }
        Failure::BrokeOff(reason) => format!("The video stopped on {device} ({reason})."),
    }
}

/// What the user reads when a cast ended without them stopping it.
fn ended_message(device: &str, why: Ended) -> Option<String> {
    match why {
        Ended::Stopped => None,
        Ended::Closed => Some(format!("Casting ended on {device}")),
        Ended::Lost => Some(format!("Lost the connection to {device}")),
    }
}

/// The line under "Casting to …" on the player.
fn phase_line(phase: &Phase) -> &'static str {
    match phase {
        Phase::Connecting => "Connecting…",
        Phase::Starting => "Starting on the device…",
        Phase::Buffering => "Loading…",
        Phase::Playing => "Playing",
        Phase::Paused => "Paused",
        Phase::Idle => "Stopped on the device",
        Phase::Finished => "Finished",
        Phase::Failed(_) => "Could not play",
        Phase::Ended(_) => "Ended",
    }
}

impl App {
    /// Once a frame: takes the cast's status, says what went wrong, ends a
    /// cast that is over, and stops looking for devices a while after the
    /// menu closed.
    pub(super) fn poll_cast(&mut self) {
        // A menu that was not drawn in the last frame is closed, wherever
        // the user went.
        self.cast.menu_open = std::mem::take(&mut self.cast.menu_drawn);
        if !self.cast.menu_open
            && self.cast.discovery.is_some()
            && self.cast.menu_seen.is_none_or(|seen| seen.elapsed() > SEARCH_LINGER)
        {
            self.cast.discovery = None;
        }

        let Some(remote) = &mut self.player.cast else {
            return;
        };
        remote.refresh();
        let device = remote.device.clone();
        let playing = remote.now.as_ref().map(|now| now.video_id.clone());
        let recoverable = remote.recoveries < RECOVERIES;
        let position = remote.status.position_at(Instant::now());
        match remote.status.phase.clone() {
            Phase::Ended(why) => {
                // The position the device last gave goes into history first.
                self.flush_watch();
                self.player.cast = None;
                self.attempted = None;
                self.pending_play = None;
                if let Some(message) = ended_message(&device, why) {
                    self.toast(message);
                }
            }
            // A video that played and broke off, its stream addresses run
            // out most likely: found again and reloaded where it was, as a
            // frozen picture is on this computer.
            Phase::Failed(Failure::BrokeOff(_))
                if recoverable && playing.as_deref().and_then(|id| self.find_card(id)).is_some() =>
            {
                // Where it broke off stays shown, and goes into history
                // should the video not be found again.
                if let Some(remote) = &mut self.player.cast {
                    remote.recoveries += 1;
                    remote.await_load(position);
                }
                self.recover_stall(position);
            }
            // A failure while no video is on, which the user stopped, is
            // about that video and says nothing more.
            Phase::Failed(failure) if playing.is_some() => {
                let message = failure_message(&device, &failure);
                self.stop_casting();
                self.toast(message);
            }
            // Stopped on the device, by its remote or from Google Home: the
            // video is let go, and Play loads it there again.
            Phase::Idle if playing.is_some() => {
                self.flush_watch();
                self.player.stop();
                self.attempted = None;
                self.pending_play = None;
            }
            // The clock runs on between the device's reports.
            Phase::Playing => self.ctx.request_repaint_after(Duration::from_millis(250)),
            _ => {}
        }
    }

    /// Plays on `device`: what plays here goes on there from where it is,
    /// and the player becomes the device's remote.
    fn cast_to(&mut self, device: Device) {
        let relay = match self.cast_relay() {
            Ok(relay) => relay,
            Err(err) => {
                self.toast(format!("Could not start casting: {err}"));
                return;
            }
        };
        if self.player.cast.is_some() {
            self.stop_casting();
        }
        // What to play there: the video playing here, or the one whose page
        // is open.
        let playing = self.player.now().map(|now| now.video_id.clone());
        let resume = self.player.snapshot();
        let video = playing.clone().or_else(|| match &self.route {
            Route::Watch(id) => Some(id.clone()),
            _ => None,
        });
        self.flush_watch();
        if self.fullscreen {
            let ctx = self.ctx.clone();
            self.toggle_fullscreen(&ctx);
        }
        self.player.stop_here();
        self.attempted = None;
        self.pending_play = None;

        let ctx = self.ctx.clone();
        let session = Session::start(self.rt.handle(), device.address, relay, move || ctx.request_repaint());
        self.toast(format!("Casting to {}", device.name));
        self.player.cast = Some(Remote::new(session, device.name));
        self.cast.discovery = None;

        let Some(card) = video.and_then(|id| self.find_card(&id)) else {
            return;
        };
        let at = playing.is_some().then_some(resume.position).filter(|position| *position > 0.0);
        // A video that moves from this computer goes on as the view it was,
        // paused if it was paused; one started from its page is a new one.
        self.start_playback_with(&card, at, playing.is_none(), playing.is_some() && resume.paused);
    }

    /// Ends the cast. The video stays on its page, ready to play here from
    /// where the device left it.
    pub(super) fn stop_casting(&mut self) {
        if self.player.cast.is_none() {
            return;
        }
        self.flush_watch();
        if let Some(remote) = self.player.cast.take() {
            remote.end();
        }
        self.attempted = None;
        self.pending_play = None;
    }

    /// The relay, started on the first cast.
    fn cast_relay(&mut self) -> std::io::Result<Arc<Relay>> {
        if let Some(relay) = &self.cast.relay {
            return Ok(relay.clone());
        }
        let relay = Arc::new(Relay::start(self.rt.handle(), stream::BROWSER_USER_AGENT)?);
        self.cast.relay = Some(relay.clone());
        Ok(relay)
    }

    /// The Cast button over the picture, with its menu.
    pub(super) fn cast_button(&mut self, ui: &mut Ui) {
        let icon = if self.player.is_casting() { t::Icon::Casting } else { t::Icon::Cast };
        let hint = match &self.player.cast {
            Some(remote) => format!("Casting to {}", remote.device),
            None => "Cast to a device".to_owned(),
        };
        let response = t::player_icon_button(ui, icon, 34.0).hint(hint);
        // Clear of the whole control bar, as the playback settings.
        self.cast_menu(&response, 34.0);
    }

    /// The Cast button under the title, for when the picture has no
    /// controls: the separate mpv window, or a cast still starting.
    pub(super) fn cast_page_button(&mut self, ui: &mut Ui) {
        let label = match &self.player.cast {
            Some(remote) => format!("On {}", remote.device),
            None => "Cast".to_owned(),
        };
        let response = t::quiet_button(ui, &label).hint("Play on a device on this network");
        self.cast_menu(&response, t::SPACE_2);
    }

    fn cast_menu(&mut self, anchor: &egui::Response, gap: f32) {
        let mut popup = egui::Popup::menu(anchor)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::TOP_END)
            .gap(gap)
            .frame(t::float_frame(t::RADIUS_FLOAT).inner_margin(Margin::same(12)));
        // `UNLISTD_SHOT_MENU=cast` opens it for a capture.
        if self.shot_menu("cast") {
            popup = popup.open(true);
        }
        let mut chosen = None;
        let mut stop = false;
        let mut again = false;
        let shown = popup.show(|ui| {
            ui.set_width(260.0);
            ui.spacing_mut().item_spacing.y = t::SPACE_1;
            if let Some(remote) = &self.player.cast {
                ui.label(RichText::new("Casting").font(t::semibold(14.0)).color(t::text()));
                ui.label(RichText::new(&remote.device).font(t::medium(13.0)).color(t::text()));
                ui.label(RichText::new(phase_line(&remote.status.phase)).size(12.0).color(t::dim()));
                ui.add_space(2.0);
                if t::menu_item(ui, "Stop casting").clicked() {
                    stop = true;
                    ui.close();
                }
                return;
            }
            ui.label(RichText::new("Cast to a device").font(t::semibold(14.0)).color(t::text()));
            let devices = self.cast.discovery.as_ref().map(Discovery::devices).unwrap_or_default();
            let mut shown = 0;
            for device in devices.into_iter().filter(|device| device.video) {
                shown += 1;
                let label = if device.model.is_empty() {
                    device.name.clone()
                } else {
                    format!("{}  ·  {}", device.name, device.model)
                };
                if t::menu_item(ui, &label).clicked() {
                    chosen = Some(device);
                    ui.close();
                }
            }
            if shown > 0 {
                return;
            }
            if let Some(err) = &self.cast.search_failed {
                ui.label(RichText::new(format!("Could not look for devices: {err}")).size(12.0).color(t::dim()));
                if t::menu_item(ui, "Try again").clicked() {
                    again = true;
                }
                return;
            }
            let looking = self.cast.search_started.is_some_and(|started| started.elapsed() < SEARCH_PATIENCE);
            if looking {
                ui.horizontal(|ui| {
                    t::spinner(ui);
                    ui.label(RichText::new("Looking for devices…").size(12.0).color(t::dim()));
                });
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            } else {
                ui.label(
                    RichText::new(
                        "No devices found. Chromecasts and TVs with Google Cast on this network show up here. If the system asks whether UnlistD may use the local network, allow it.",
                    )
                        .size(12.0)
                        .color(t::dim()),
                );
                if t::menu_item(ui, "Look again").clicked() {
                    again = true;
                }
            }
        });
        if shown.is_some() {
            self.cast.menu_drawn = true;
            self.cast.menu_seen = Some(Instant::now());
            // A search starts as the menu opens, unless one still runs from
            // a moment ago, and again when asked.
            let opened = !self.cast.menu_open && self.cast.discovery.is_none();
            if self.player.cast.is_none() && (opened || again) {
                self.start_search();
            }
        }
        if stop {
            self.stop_casting();
        }
        if let Some(device) = chosen {
            self.cast_to(device);
        }
    }

    /// Starts looking for devices, in place of a search that is running.
    fn start_search(&mut self) {
        self.cast.discovery = None;
        self.cast.search_started = Some(Instant::now());
        let ctx = self.ctx.clone();
        let search = match &self.cast.browser {
            Some(browser) => browser.search(move || ctx.request_repaint()),
            None => Browser::new().and_then(|browser| {
                let search = browser.search(move || ctx.request_repaint());
                self.cast.browser = Some(browser);
                search
            }),
        };
        match search {
            Ok(discovery) => {
                self.cast.discovery = Some(discovery);
                self.cast.search_failed = None;
            }
            Err(err) => self.cast.search_failed = Some(err.to_string()),
        }
    }

    /// The player while the video plays on a device: the still, dimmed, with
    /// where it plays and how it stands.
    pub(super) fn casting_poster(&self, ui: &mut Ui, poster: Rect, id: &str) {
        let Some(remote) = &self.player.cast else {
            return;
        };
        self.paint_poster(ui, poster, id);
        ui.painter().rect_filled(poster, CornerRadius::same(t::RADIUS_CARD), t::scrim(170));
        let center = poster.center();
        t::paint_icon(
            ui.painter(),
            Rect::from_center_size(egui::pos2(center.x, center.y - 30.0), Vec2::splat(36.0)),
            &t::Icon::Casting,
            t::ON_MEDIA,
        );
        ui.painter().text(
            egui::pos2(center.x, center.y + 8.0),
            Align2::CENTER_CENTER,
            format!("Casting to {}", remote.device),
            t::semibold(16.0),
            t::ON_MEDIA,
        );
        ui.painter().text(
            egui::pos2(center.x, center.y + 30.0),
            Align2::CENTER_CENTER,
            phase_line(&remote.status.phase),
            t::regular(12.0),
            t::ON_MEDIA.gamma_multiply(0.75),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_never_fetched_the_video_points_at_the_firewall() {
        let message = failure_message("Living Room TV", &Failure::Unreachable);

        assert!(message.contains("firewall"), "{message}");
    }

    #[test]
    fn a_cast_the_user_stopped_says_nothing() {
        assert_eq!(ended_message("Living Room TV", Ended::Stopped), None);
    }

    #[test]
    fn a_lost_cast_names_the_device() {
        assert_eq!(
            ended_message("Living Room TV", Ended::Lost),
            Some("Lost the connection to Living Room TV".to_owned())
        );
    }

    /// A remote whose session never runs: its runtime is never driven, so
    /// what the remote sends stays in the session's queue, unhandled.
    fn remote(runtime: &tokio::runtime::Runtime) -> Remote {
        let relay = Arc::new(Relay::start(runtime.handle(), "test").unwrap());
        let nowhere = std::net::SocketAddr::from(([127, 0, 0, 1], 9));
        Remote::new(Session::start(runtime.handle(), nowhere, relay, || {}), "Living Room TV".to_owned())
    }

    fn idle_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    fn zoo() -> crate::embed::NowPlaying {
        crate::embed::NowPlaying {
            video_id: "jNQXAC9IVRw".to_owned(),
            title: "Me at the zoo".to_owned(),
            channel_id: "UC4QobU6STFB0P71PMvOGN5A".to_owned(),
            channel_name: "jawed".to_owned(),
            duration_hint: 19,
        }
    }

    fn found() -> Resolved {
        Resolved {
            video: "https://manifest.googlevideo.com/api/manifest/hls_playlist/v/index.m3u8".to_owned(),
            audio: None,
            cast_variants: Vec::new(),
            live: false,
            at: Instant::now(),
        }
    }

    #[test]
    fn a_pause_while_the_stream_is_found_waits_for_the_videos_load() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());

        remote.set_paused(true);

        // Nothing reached the video the device still has.
        assert!(remote.session.is_settled());
        assert!(remote.snapshot().paused);
        assert!(remote.video(&found(), 0.0, 1.0).is_some_and(|video| video.paused));
    }

    #[test]
    fn play_while_the_stream_is_found_takes_the_pause_back() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());
        remote.toggle_pause();

        remote.toggle_pause();

        assert!(remote.video(&found(), 0.0, 1.0).is_some_and(|video| !video.paused));
    }

    #[test]
    fn the_next_video_plays_though_the_one_before_was_paused_while_starting() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());
        remote.set_paused(true);

        remote.begin(zoo());

        assert!(remote.video(&found(), 0.0, 1.0).is_some_and(|video| !video.paused));
    }

    #[test]
    fn a_seek_while_the_stream_is_found_shows_where_the_video_will_start() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());

        remote.seek_to(42.0);

        assert!(remote.session.is_settled());
        assert_eq!(remote.snapshot().position, 42.0);
    }

    #[test]
    fn a_video_paused_on_the_device_reloads_paused_at_another_quality() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());
        remote.load(&found(), 0.0, 1.0);
        // As the device reports it.
        remote.status.phase = Phase::Paused;

        assert!(remote.video(&found(), 30.0, 1.0).is_some_and(|video| video.paused));
    }

    #[test]
    fn a_play_on_a_paused_cast_carries_into_a_reload_before_the_device_says_so() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());
        remote.load(&found(), 0.0, 1.0);
        remote.status.phase = Phase::Paused;

        remote.set_paused(false);

        // The stream at the new quality, found before the next status.
        assert!(remote.video(&found(), 30.0, 1.0).is_some_and(|video| !video.paused));
        assert!(!remote.snapshot().paused);
    }

    #[test]
    fn a_pause_on_a_playing_cast_carries_into_a_reload_before_the_device_says_so() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());
        remote.load(&found(), 0.0, 1.0);
        remote.status.phase = Phase::Playing;

        remote.set_paused(true);

        assert!(remote.video(&found(), 30.0, 1.0).is_some_and(|video| video.paused));
        assert!(remote.snapshot().paused);
    }

    #[test]
    fn a_pause_while_the_device_loads_shows_at_once() {
        let runtime = idle_runtime();
        let mut remote = remote(&runtime);
        remote.begin(zoo());
        remote.load(&found(), 0.0, 1.0);

        remote.set_paused(true);

        assert!(remote.snapshot().paused);
    }
}
