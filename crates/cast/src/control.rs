//! What a sender does, message by message, with no input or output of its
//! own: the session hands it what the device sends and what the app asks
//! for, and writes the messages it returns.
//!
//! A cast goes like this. The sender connects to the device (`receiver-0`)
//! and asks for its status. To play, it launches the Default Media Receiver;
//! the device's next status names the running application and its transport
//! id, the sender connects to that as well, and sends LOAD there. From then
//! on the media namespace carries PLAY, PAUSE and SEEK one way and
//! MEDIA_STATUS the other, and the receiver namespace the device's volume.

use crate::protocol::{
    self, CONNECTION, DEFAULT_MEDIA_RECEIVER, HEARTBEAT, IdleReason, Incoming, MEDIA, MediaInfo, MediaStatus,
    PlayerState, RECEIVER, RECEIVER_ID, ReceiverStatus, SENDER_ID,
};
use crate::wire::{CastMessage, Payload};
use serde_json::Value;
use std::time::{Duration, Instant};

/// The speeds the media player accepts. It refuses a load or a change of
/// speed outside them, while the app goes from 0.25 to 4.
const RATES: (f64, f64) = (0.5, 2.0);
/// How long a launch or a load may take before it counts as failed, as
/// Chrome's own sender allows.
const LOAD_TIME: Duration = Duration::from_secs(60);
/// How long the device's word on its volume is set aside after the app set
/// it: its answers to the steps of a dragged slider arrive one by one, each
/// older than the slider.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);

/// Where a cast stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// The device has not answered yet.
    Connecting,
    /// The media player is starting on the device, or loading the video.
    Starting,
    Buffering,
    Playing,
    Paused,
    /// The device's media player has nothing loaded, or was stopped from
    /// elsewhere.
    Idle,
    /// The video played to its end.
    Finished,
    /// The device could not play the video. The cast goes on, and another
    /// video can be loaded.
    Failed(Failure),
    /// The cast is over.
    Ended(Ended),
}

/// Why a video did not play on the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The device never asked this computer for the video: something
    /// between them, a firewall most often, keeps it out.
    Unreachable,
    /// The device would not take the request: it would not start its media
    /// player, or refused the load as it was asked for.
    Declined(String),
    /// The device could not play the video, in its words.
    Refused(String),
    /// The video played for a while and then broke off, as it does when its
    /// stream addresses run out.
    BrokeOff(String),
}

/// Why a cast ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// This app stopped it.
    Stopped,
    /// The media player closed on the device, or plays something else now:
    /// another app or another sender took the device, its remote went home,
    /// or it closed by itself after five idle minutes or twenty paused.
    Closed,
    /// The device stopped answering or closed the connection.
    Lost,
}

/// What the app shows of a cast.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub phase: Phase,
    /// Where the video was when the device last said, at `at`.
    pub position: f64,
    pub at: Instant,
    pub rate: f64,
    pub duration: Option<f64>,
    /// The device's volume, from 0 to 1, once it has said.
    pub volume: Option<f64>,
    pub muted: bool,
}

impl Status {
    fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Connecting,
            position: 0.0,
            at: now,
            rate: 1.0,
            duration: None,
            volume: None,
            muted: false,
        }
    }

    /// Where the video is now: the device reports a few times a minute, and
    /// while it plays the time goes on in between.
    pub fn position_at(&self, now: Instant) -> f64 {
        if self.phase != Phase::Playing {
            return self.position;
        }
        let played = now.saturating_duration_since(self.at).as_secs_f64() * self.rate;
        let position = self.position + played;
        self.duration.map_or(position, |duration| position.min(duration))
    }

    pub fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Ended(_))
    }
}

struct App {
    session_id: String,
    transport_id: String,
}

pub struct Control {
    status: Status,
    next_request: u32,
    /// The Default Media Receiver, once the device says it runs.
    app: Option<App>,
    /// The transport this sender has a virtual connection to.
    joined: Option<String>,
    launching: bool,
    /// The device's status was heard since the channel opened. Nothing is
    /// launched before: the media player may be running already.
    heard: bool,
    /// A load waiting for the media player to start.
    waiting: Option<(MediaInfo, f64)>,
    /// When the load in flight, or the launch before it, was asked for:
    /// kept until the video starts or the load ends, since a device can say
    /// it is loading for as long as it likes.
    load_asked: Option<Instant>,
    /// The video of the current load has played, so a failure now is it
    /// breaking off rather than not starting.
    played: bool,
    /// When the app last set the device's volume or mute.
    volume_set: Option<Instant>,
    media_session: Option<i64>,
    /// The media session the last load replaced. The device reports it
    /// ending, interrupted, around the time the new one starts.
    replaced: Option<i64>,
    /// A load was sent and the device has yet to load it far enough to take
    /// commands. The device's answer to the LOAD names its media session,
    /// and may come while the device still loads it.
    loading: bool,
    /// The `requestId` of the LOAD in flight, which the device's answer to
    /// it carries. Only that answer names the load's media session: the
    /// device reports by itself on the media it replaces, and on loads sent
    /// before it.
    load_request: Option<u32>,
    /// What the app asked for while the device was still loading: paused or
    /// playing, where to seek and at what speed, carried out once the device
    /// has loaded the video.
    paused_on_arrival: Option<bool>,
    seek_on_arrival: Option<f64>,
    rate_on_arrival: Option<f64>,
    /// The video was stopped before its load arrived.
    stop_on_arrival: bool,
    /// Pings sent, so the media status is asked for every other one.
    pings: u64,
}

impl Control {
    pub fn new(now: Instant) -> Self {
        Self {
            status: Status::new(now),
            next_request: 1,
            app: None,
            joined: None,
            launching: false,
            heard: false,
            waiting: None,
            load_asked: None,
            played: false,
            volume_set: None,
            media_session: None,
            replaced: None,
            loading: false,
            load_request: None,
            paused_on_arrival: None,
            seek_on_arrival: None,
            rate_on_arrival: None,
            stop_on_arrival: false,
            pings: 0,
        }
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The first messages on a new channel: a virtual connection to the
    /// device, and a request for its status.
    pub fn open(&mut self) -> Vec<CastMessage> {
        let request = self.request();
        vec![
            message(RECEIVER_ID, CONNECTION, &protocol::connect()),
            message(RECEIVER_ID, RECEIVER, &protocol::get_status(request)),
        ]
    }

    /// The heartbeat, every five seconds. Every other one also asks the
    /// media player where the video is: it reports only when something
    /// changes, and the position shown runs on the computer's clock between.
    /// A launch or load that has taken over a minute is given up.
    pub fn heartbeat(&mut self, now: Instant) -> Vec<CastMessage> {
        if self.load_asked.is_some_and(|asked| now.saturating_duration_since(asked) > LOAD_TIME) {
            self.loading = false;
            self.launching = false;
            self.waiting = None;
            self.load_asked = None;
            self.status.phase = Phase::Failed(Failure::Refused("the device did not start the video".to_owned()));
        }
        self.pings += 1;
        let mut messages = vec![message(RECEIVER_ID, HEARTBEAT, &protocol::ping())];
        if self.pings.is_multiple_of(2) {
            messages.extend(self.media_command("GET_STATUS"));
        }
        messages
    }

    /// Plays `media` from `start`, launching the media player first when it
    /// does not run yet.
    pub fn load(&mut self, mut media: MediaInfo, start: f64, now: Instant) -> Vec<CastMessage> {
        media.rate = media.rate.clamp(RATES.0, RATES.1);
        self.status.phase = Phase::Starting;
        self.status.position = start;
        self.status.at = now;
        self.status.duration = media.duration;
        self.status.rate = media.rate;
        if let Some(session) = self.media_session.take() {
            self.replaced = Some(session);
        }
        self.loading = true;
        self.load_request = None;
        self.played = false;
        self.load_asked = Some(now);
        // A media player may start a load asked for paused all the same.
        self.paused_on_arrival = (!media.autoplay).then_some(true);
        self.seek_on_arrival = None;
        self.rate_on_arrival = None;
        self.stop_on_arrival = false;
        if let Some(transport) = self.app.as_ref().map(|app| app.transport_id.clone()) {
            let mut messages = self.join(&transport);
            messages.push(self.load_message(&transport, &media, start));
            return messages;
        }
        self.waiting = Some((media, start));
        self.launch_for_waiting()
    }

    /// The LOAD itself, whose request id its answer will carry.
    fn load_message(&mut self, transport: &str, media: &MediaInfo, start: f64) -> CastMessage {
        let request = self.request();
        self.load_request = Some(request);
        message(transport, MEDIA, &protocol::load(request, media, start))
    }

    /// Whether a message from the device answers the load in flight.
    fn answers_load(&self, request_id: Option<i64>) -> bool {
        self.loading && self.load_request.is_some_and(|load| request_id == Some(i64::from(load)))
    }

    /// A load the app asked for that could not be put to the device, for
    /// `failure`: the app hears it as it would a load the device refused.
    pub fn refuse(&mut self, failure: Failure) -> Vec<CastMessage> {
        self.waiting = None;
        self.loading = false;
        self.load_asked = None;
        self.status.phase = Phase::Failed(failure);
        Vec::new()
    }

    /// Launches the media player for a load that waits for it, once the
    /// device has said it does not run.
    fn launch_for_waiting(&mut self) -> Vec<CastMessage> {
        if self.waiting.is_none() || self.launching || !self.heard {
            return Vec::new();
        }
        self.launching = true;
        let request = self.request();
        vec![message(RECEIVER_ID, RECEIVER, &protocol::launch(request, DEFAULT_MEDIA_RECEIVER))]
    }

    pub fn play(&mut self, now: Instant) -> Vec<CastMessage> {
        if self.loading {
            self.paused_on_arrival = Some(false);
            return Vec::new();
        }
        if self.status.phase == Phase::Paused {
            self.status.at = now;
            self.status.phase = Phase::Playing;
        }
        self.media_command("PLAY")
    }

    pub fn pause(&mut self, now: Instant) -> Vec<CastMessage> {
        if self.loading {
            self.paused_on_arrival = Some(true);
            return Vec::new();
        }
        if self.status.phase == Phase::Playing {
            self.status.position = self.status.position_at(now);
            self.status.at = now;
            self.status.phase = Phase::Paused;
        }
        self.media_command("PAUSE")
    }

    /// Seeks, and moves the shown position at once rather than when the
    /// device next reports, so the seek bar does not jump back meanwhile.
    pub fn seek(&mut self, seconds: f64, now: Instant) -> Vec<CastMessage> {
        let seconds = seconds.max(0.0);
        self.status.position = seconds;
        self.status.at = now;
        if self.loading {
            self.seek_on_arrival = Some(seconds);
            return Vec::new();
        }
        let (Some(transport), Some(session)) = (self.joined.clone(), self.media_session) else {
            return Vec::new();
        };
        let request = self.request();
        vec![message(&transport, MEDIA, &protocol::seek(request, session, seconds))]
    }

    /// Plays at `rate`, as near as the media player goes.
    pub fn set_rate(&mut self, rate: f64) -> Vec<CastMessage> {
        let rate = rate.clamp(RATES.0, RATES.1);
        if self.loading {
            self.rate_on_arrival = Some(rate);
            return Vec::new();
        }
        let (Some(transport), Some(session)) = (self.joined.clone(), self.media_session) else {
            return Vec::new();
        };
        let request = self.request();
        vec![message(&transport, MEDIA, &protocol::set_playback_rate(request, session, rate))]
    }

    /// The device's own volume, from 0 to 1.
    pub fn set_volume(&mut self, level: f64, now: Instant) -> Vec<CastMessage> {
        self.status.volume = Some(level.clamp(0.0, 1.0));
        self.volume_set = Some(now);
        let request = self.request();
        vec![message(RECEIVER_ID, RECEIVER, &protocol::set_volume_level(request, level))]
    }

    pub fn set_muted(&mut self, muted: bool, now: Instant) -> Vec<CastMessage> {
        self.status.muted = muted;
        self.volume_set = Some(now);
        let request = self.request();
        vec![message(RECEIVER_ID, RECEIVER, &protocol::set_muted(request, muted))]
    }

    /// Stops the video. The media player stays on the device, ready for the
    /// next one, and the cast goes on.
    pub fn stop_video(&mut self) -> Vec<CastMessage> {
        self.paused_on_arrival = None;
        self.seek_on_arrival = None;
        self.rate_on_arrival = None;
        self.load_asked = None;
        self.status.phase = Phase::Idle;
        if self.waiting.take().is_some() {
            // The load waited for the media player and never left.
            self.loading = false;
            return Vec::new();
        }
        if self.loading {
            // Its media session is not known yet: stopped when it is.
            self.stop_on_arrival = true;
            return Vec::new();
        }
        self.media_command("STOP")
    }

    /// Ends the cast: the media player closes on the device, which goes
    /// back to what it showed before. A media player this app never loaded
    /// anything on is left running: it was found running, for another
    /// sender perhaps.
    pub fn end_cast(&mut self) -> Vec<CastMessage> {
        let mut messages = Vec::new();
        let session_id = self.app.as_ref().map(|app| app.session_id.clone());
        if let (Some(transport), Some(session_id)) = (self.joined.clone(), session_id) {
            let request = self.request();
            messages.push(message(&transport, CONNECTION, &protocol::close()));
            messages.push(message(RECEIVER_ID, RECEIVER, &protocol::stop_app(request, &session_id)));
        }
        messages.push(message(RECEIVER_ID, CONNECTION, &protocol::close()));
        self.end(Ended::Stopped);
        messages
    }

    /// The device stopped answering, or the connection broke.
    pub fn lost(&mut self) {
        self.end(Ended::Lost);
    }

    /// Takes in a message from the device and returns the answers it needs.
    pub fn receive(&mut self, incoming: &CastMessage, now: Instant) -> Vec<CastMessage> {
        if self.status.is_over() {
            return Vec::new();
        }
        let Payload::Text(text) = &incoming.payload else {
            return Vec::new();
        };
        let Ok(parsed) = serde_json::from_str::<Incoming>(text) else {
            return Vec::new();
        };
        if self.status.phase == Phase::Connecting {
            self.status.phase = Phase::Idle;
        }
        match (incoming.namespace.as_str(), parsed) {
            (HEARTBEAT, Incoming::Ping) => vec![message(&incoming.source, HEARTBEAT, &protocol::pong())],
            (CONNECTION, Incoming::Close) => {
                // The device ended the channel, or the media player ended
                // the connection to it, which it does when it closes.
                if incoming.source == RECEIVER_ID {
                    self.end(Ended::Lost);
                } else if self.joined.as_deref() == Some(incoming.source.as_str()) {
                    self.end(Ended::Closed);
                }
                Vec::new()
            }
            (RECEIVER, Incoming::ReceiverStatus { status }) => self.receiver_status(status, now),
            (RECEIVER, Incoming::LaunchError { reason }) => {
                self.launching = false;
                self.waiting = None;
                self.loading = false;
                self.load_asked = None;
                self.status.phase = Phase::Failed(Failure::Declined(format!(
                    "its media player did not start: {}",
                    reason.as_deref().unwrap_or("no reason given")
                )));
                Vec::new()
            }
            (MEDIA, Incoming::MediaStatus { request_id, status }) => self.media_status(request_id, status, now),
            // Only the load in flight can fail. The answer to one sent before
            // it, which it replaced, is passed over at the end.
            //
            // The load itself was refused as asked for. Nothing else comes
            // of it, so it is not left loading.
            (MEDIA, Incoming::InvalidRequest { request_id, reason }) if self.answers_load(request_id) => {
                self.fail_load(Failure::Declined(format!(
                    "it refused the request: {}",
                    reason.as_deref().unwrap_or("no reason given")
                )));
                Vec::new()
            }
            (MEDIA, Incoming::LoadFailed { request_id, detailed_error_code }) if self.answers_load(request_id) => {
                self.fail_load(Failure::Refused(match detailed_error_code {
                    Some(code) => format!("the device could not load the video (error {code})"),
                    None => "the device could not load the video".to_owned(),
                }));
                Vec::new()
            }
            (MEDIA, Incoming::Error { request_id, detailed_error_code, reason }) if self.answers_load(request_id) => {
                self.fail_load(Failure::Refused(format!(
                    "the device could not play the video ({})",
                    reason.or(detailed_error_code.map(|code| code.to_string())).unwrap_or_default()
                )));
                Vec::new()
            }
            // A load from elsewhere took the media player before this one
            // was done: another sender's, since this app's own replace the
            // ones before them and never the one in flight.
            (MEDIA, Incoming::LoadCancelled { request_id }) if self.answers_load(request_id) => {
                self.end(Ended::Closed);
                Vec::new()
            }
            // A command sent while nothing could take it, as a PAUSE
            // during a load: the next status tells how things stand.
            _ => Vec::new(),
        }
    }

    fn receiver_status(&mut self, status: ReceiverStatus, now: Instant) -> Vec<CastMessage> {
        self.heard = true;
        let settled = self.volume_set.is_none_or(|set| now.saturating_duration_since(set) > VOLUME_SETTLE);
        if let Some(volume) = status.volume.filter(|_| settled) {
            if let Some(level) = volume.level {
                self.status.volume = Some(level);
            }
            if let Some(muted) = volume.muted {
                self.status.muted = muted;
            }
        }
        let ours = status.applications.into_iter().find(|app| app.app_id == DEFAULT_MEDIA_RECEIVER);
        let Some(ours) = ours else {
            // The media player ran and does not anymore: something else was
            // started on the device, or its remote went home.
            if self.app.is_some() && !self.launching {
                self.end(Ended::Closed);
                return Vec::new();
            }
            // It does not run: a load that waits for it launches it.
            return self.launch_for_waiting();
        };
        let started_again = self
            .app
            .as_ref()
            .is_some_and(|app| app.session_id != ours.session_id);
        if started_again && self.waiting.is_none() {
            // Another sender launched the media player anew: what played
            // here is gone.
            self.end(Ended::Closed);
            return Vec::new();
        }
        self.launching = false;
        let transport = ours.transport_id.clone();
        self.app = Some(App { session_id: ours.session_id, transport_id: ours.transport_id });
        // A media player that was already running, for another sender
        // perhaps, is only joined when this app has something to play.
        let Some((media, start)) = self.waiting.take() else {
            return Vec::new();
        };
        let mut messages = self.join(&transport);
        messages.push(self.load_message(&transport, &media, start));
        messages
    }

    /// A virtual connection to the media player, unless there is one.
    fn join(&mut self, transport: &str) -> Vec<CastMessage> {
        if self.joined.as_deref() == Some(transport) {
            return Vec::new();
        }
        self.joined = Some(transport.to_owned());
        vec![message(transport, CONNECTION, &protocol::connect())]
    }

    /// The load in flight failed, for `failure`. One the app stopped while
    /// it loaded stays stopped, as asked: its failure says nothing more, and
    /// nor does what the device says of it afterwards.
    fn fail_load(&mut self, failure: Failure) {
        self.loading = false;
        self.load_asked = None;
        if std::mem::take(&mut self.stop_on_arrival) {
            if let Some(session) = self.media_session.take() {
                self.replaced = Some(session);
            }
            return;
        }
        self.status.phase = Phase::Failed(failure);
    }

    /// Takes in a media status. Each carries only what changed since the
    /// one before, so what it leaves out stands.
    fn media_status(&mut self, request_id: Option<i64>, statuses: Vec<MediaStatus>, now: Instant) -> Vec<CastMessage> {
        // While a load is on its way, its answer is taken, and once that has
        // named the load's media session, what the device says of that
        // session. What it reports meanwhile of other media, the media the
        // load replaces or a load sent before it, could be taken for the
        // load's.
        let answer = self.answers_load(request_id);
        let (loading, ours) = (self.loading, self.media_session);
        let taken = |status: &MediaStatus| answer || Some(status.media_session_id) == ours;
        if loading && !statuses.iter().any(taken) {
            return Vec::new();
        }
        // A failed load stays failed until the next load, whatever the
        // device says afterwards: a status that still calls it loading, or
        // one about the video before it, must not hide the failure from the
        // app. Another media session that plays is another sender's,
        // though, which ends the cast as it would at any other time, so that
        // ending it does not stop theirs.
        if matches!(self.status.phase, Phase::Failed(_)) {
            // A late answer to this app's own LOAD, after its deadline or a
            // refusal of the video meant to replace it, names that load's
            // media session: not another sender's.
            if self.load_request.is_some_and(|load| request_id == Some(i64::from(load))) {
                let replaced = self.replaced;
                if let Some(status) = statuses.iter().find(|status| Some(status.media_session_id) != replaced) {
                    self.media_session = Some(status.media_session_id);
                }
                return Vec::new();
            }
            let known = [self.media_session, self.replaced];
            let theirs = statuses.iter().any(|status| {
                !known.contains(&Some(status.media_session_id)) && has_media(status)
            });
            if theirs {
                self.end(Ended::Closed);
            }
            return Vec::new();
        }
        if statuses.is_empty() {
            // No media session: nothing is loaded.
            self.media_session = None;
            if !self.loading && !matches!(self.status.phase, Phase::Failed(_)) {
                self.status.phase = Phase::Idle;
            }
            return Vec::new();
        }
        // The media a load replaced reports its end, interrupted: the last
        // one this app loaded, or another sender's.
        let replaced = self.replaced;
        let Some(status) = statuses
            .into_iter()
            .find(|status| if loading { taken(status) } else { Some(status.media_session_id) != replaced })
        else {
            return Vec::new();
        };
        if !self.loading && self.media_session.is_none_or(|session| session != status.media_session_id) {
            // Another media session that is idle is the end of something
            // else. One that plays or loads is another sender's load in its
            // place, and so is any while the cast has no media of its own on
            // the device, as after a load that failed unanswered.
            if has_media(&status) {
                self.end(Ended::Closed);
            }
            return Vec::new();
        }
        self.media_session = Some(status.media_session_id);
        // The load has arrived once the device is past loading it: from then
        // on it takes commands.
        let arrived = self.loading && loaded(&status);
        if arrived {
            self.loading = false;
        }
        // A seek made during the load counts, not where the device says the
        // video is before it has carried the seek out.
        if let Some(position) = status.current_time.filter(|_| self.seek_on_arrival.is_none()) {
            self.status.position = position;
            self.status.at = now;
        }
        if let Some(rate) = status.playback_rate.filter(|rate| *rate > 0.0) {
            self.status.rate = rate;
        }
        if let Some(duration) = status.media.as_ref().and_then(|media| media.duration).filter(|duration| *duration > 0.0) {
            self.status.duration = Some(duration);
        }
        let phase = match (status.player_state, status.idle_reason) {
            (Some(PlayerState::Playing), _) => Phase::Playing,
            (Some(PlayerState::Paused), _) => Phase::Paused,
            (Some(PlayerState::Buffering | PlayerState::Loading), _) => Phase::Buffering,
            (Some(PlayerState::Idle), Some(IdleReason::Finished)) => Phase::Finished,
            (Some(PlayerState::Idle), Some(IdleReason::Error)) if self.played => {
                Phase::Failed(Failure::BrokeOff("the device stopped playing with an error".to_owned()))
            }
            (Some(PlayerState::Idle), Some(IdleReason::Error)) => {
                Phase::Failed(Failure::Refused("the device could not play the video".to_owned()))
            }
            // Replaced by the next load, whose own status follows; or still
            // loading, which the extended status says.
            (Some(PlayerState::Idle), Some(IdleReason::Interrupted)) => Phase::Starting,
            (Some(PlayerState::Idle), _) if still_loading(&status) => Phase::Starting,
            (Some(PlayerState::Idle), _) => Phase::Idle,
            (Some(PlayerState::Unknown) | None, _) => self.status.phase.clone(),
        };
        // A video stopped while it loads shows stopped, whatever the device
        // says of the load until the stop reaches it.
        if !self.stop_on_arrival {
            self.status.phase = phase;
        }
        if matches!(self.status.phase, Phase::Playing | Phase::Paused) {
            self.played = true;
        }
        // The load is over once the video plays, or ends one way or
        // another; until then its deadline stands.
        if !matches!(self.status.phase, Phase::Starting | Phase::Buffering) {
            self.load_asked = None;
        }
        if !arrived {
            return Vec::new();
        }
        if std::mem::take(&mut self.stop_on_arrival) {
            return self.stop_video();
        }
        // What was asked for while the device loaded.
        let mut messages = Vec::new();
        if let Some(seconds) = self.seek_on_arrival.take() {
            messages.extend(self.seek(seconds, now));
        }
        if let Some(rate) = self.rate_on_arrival.take() {
            messages.extend(self.set_rate(rate));
        }
        // Buffering says nothing of play or pause: a player starts by
        // buffering a video loaded paused too.
        match self.paused_on_arrival.take() {
            Some(true) if matches!(self.status.phase, Phase::Playing | Phase::Buffering) => messages.extend(self.pause(now)),
            Some(false) if matches!(self.status.phase, Phase::Paused | Phase::Buffering) => messages.extend(self.play(now)),
            _ => {}
        }
        messages
    }

    fn media_command(&mut self, kind: &str) -> Vec<CastMessage> {
        let (Some(transport), Some(session)) = (self.joined.clone(), self.media_session) else {
            return Vec::new();
        };
        let request = self.request();
        vec![message(&transport, MEDIA, &protocol::media_command(kind, request, session))]
    }

    fn end(&mut self, why: Ended) {
        self.status.position = self.status.position_at(Instant::now());
        self.status.phase = Phase::Ended(why);
        self.waiting = None;
        self.media_session = None;
        self.loading = false;
        self.load_asked = None;
    }

    fn request(&mut self) -> u32 {
        let request = self.next_request;
        // 0 is what the device puts on messages nobody asked for.
        self.next_request = self.next_request.checked_add(1).unwrap_or(1);
        request
    }
}

fn message(destination: &str, namespace: &str, json: &Value) -> CastMessage {
    CastMessage::text(SENDER_ID, destination, namespace, json.to_string())
}

/// The device says it is still loading the media: idle, with LOADING for
/// its extended state.
fn still_loading(status: &MediaStatus) -> bool {
    status.player_state == Some(PlayerState::Idle)
        && status
            .extended_status
            .is_some_and(|extended| extended.player_state == Some(PlayerState::Loading))
}

/// The media session has media: playing, paused, buffering or still
/// loading, not done with.
fn has_media(status: &MediaStatus) -> bool {
    status.player_state != Some(PlayerState::Idle) || still_loading(status)
}

/// The device has loaded the media far enough to take commands: it plays
/// it, holds it paused or buffers it, or is done with it one way or
/// another.
fn loaded(status: &MediaStatus) -> bool {
    match status.player_state {
        Some(PlayerState::Playing | PlayerState::Paused | PlayerState::Buffering) => true,
        Some(PlayerState::Idle) => !still_loading(status),
        Some(PlayerState::Loading | PlayerState::Unknown) | None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::StreamType;
    use serde_json::json;
    use std::time::Duration;

    fn media() -> MediaInfo {
        MediaInfo {
            url: "http://192.168.1.20:41000/t/index.m3u8".to_owned(),
            content_type: "application/x-mpegurl".to_owned(),
            stream_type: StreamType::Buffered,
            title: "Me at the zoo".to_owned(),
            subtitle: "jawed".to_owned(),
            image: None,
            duration: Some(19.0),
            rate: 1.0,
            autoplay: true,
            hls_segments: None,
        }
    }

    fn from_device(source: &str, namespace: &str, json: Value) -> CastMessage {
        CastMessage::text(source, SENDER_ID, namespace, json.to_string())
    }

    fn receiver_status(session: &str, transport: &str) -> CastMessage {
        from_device(
            RECEIVER_ID,
            RECEIVER,
            json!({
                "type": "RECEIVER_STATUS",
                "requestId": 0,
                "status": {
                    "applications": [{
                        "appId": DEFAULT_MEDIA_RECEIVER,
                        "displayName": "Default Media Receiver",
                        "sessionId": session,
                        "transportId": transport,
                    }],
                    "volume": { "level": 0.4, "muted": false },
                },
            }),
        )
    }

    /// The device's status when no application runs on it.
    fn nothing_running() -> CastMessage {
        from_device(
            RECEIVER_ID,
            RECEIVER,
            json!({ "type": "RECEIVER_STATUS", "requestId": 1, "status": { "applications": [], "volume": { "level": 0.4 } } }),
        )
    }

    /// What the device reports by itself about media session 3.
    fn media_status(state: &str, time: f64) -> CastMessage {
        from_device(
            "web-5",
            MEDIA,
            json!({
                "type": "MEDIA_STATUS",
                "requestId": 0,
                "status": [{ "mediaSessionId": 3, "playerState": state, "currentTime": time, "playbackRate": 1 }],
            }),
        )
    }

    /// The `requestId` of the LOAD among `sent`.
    fn load_request(sent: &[CastMessage]) -> Value {
        let load = sent.iter().find_map(|message| {
            let Payload::Text(text) = &message.payload else { return None };
            let value: Value = serde_json::from_str(text).unwrap();
            (value["type"] == "LOAD").then(|| value["requestId"].clone())
        });
        load.expect("a LOAD among the messages sent")
    }

    /// The device's answer to the LOAD among `sent`, with `status`.
    fn answer_with(sent: &[CastMessage], status: Value) -> CastMessage {
        from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "requestId": load_request(sent), "status": [status] }),
        )
    }

    /// The device's answer to the LOAD among `sent`: its media session, 3,
    /// in `state` at `time`.
    fn answer(sent: &[CastMessage], state: &str, time: f64) -> CastMessage {
        answer_with(sent, json!({ "mediaSessionId": 3, "playerState": state, "currentTime": time, "playbackRate": 1 }))
    }

    /// An answer of `kind` to the LOAD among `sent`, as LOAD_FAILED.
    fn answer_of(sent: &[CastMessage], kind: &str) -> CastMessage {
        from_device("web-5", MEDIA, json!({ "type": kind, "requestId": load_request(sent) }))
    }

    fn types(messages: &[CastMessage]) -> Vec<(String, String)> {
        messages
            .iter()
            .map(|message| {
                let Payload::Text(text) = &message.payload else {
                    return (message.destination.clone(), String::new());
                };
                let value: Value = serde_json::from_str(text).unwrap();
                (message.destination.clone(), value["type"].as_str().unwrap_or_default().to_owned())
            })
            .collect()
    }

    /// A control that has launched the media player and loaded a video,
    /// which the device now plays.
    fn playing(now: Instant) -> Control {
        let mut control = Control::new(now);
        control.open();
        control.load(media(), 0.0, now);
        let sent = control.receive(&receiver_status("s-1", "web-5"), now);
        control.receive(&answer(&sent, "PLAYING", 1.0), now);
        control
    }

    /// A control whose media player runs, with a video loading on it that
    /// was asked for paused.
    fn loading_paused(now: Instant) -> (Control, Vec<CastMessage>) {
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(MediaInfo { autoplay: false, ..media() }, 0.0, now);
        (control, sent)
    }

    #[test]
    fn opening_connects_to_the_device_and_asks_how_it_is() {
        let mut control = Control::new(Instant::now());

        let messages = control.open();

        assert_eq!(
            types(&messages),
            [("receiver-0".to_owned(), "CONNECT".to_owned()), ("receiver-0".to_owned(), "GET_STATUS".to_owned())]
        );
    }

    #[test]
    fn a_load_launches_the_default_media_receiver_once_the_device_says_it_does_not_run() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.open();
        control.load(media(), 0.0, now);

        let messages = control.receive(&nothing_running(), now);

        let Payload::Text(text) = &messages[0].payload else { panic!("binary launch") };
        let launch: Value = serde_json::from_str(text).unwrap();
        assert_eq!(launch["appId"], json!(DEFAULT_MEDIA_RECEIVER));
    }

    #[test]
    fn a_load_launches_nothing_before_the_device_has_said_what_runs() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.open();

        let messages = control.load(media(), 0.0, now);

        assert!(messages.is_empty(), "{:?}", types(&messages));
    }

    #[test]
    fn the_load_goes_to_the_media_player_once_it_runs() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);

        let messages = control.receive(&receiver_status("s-1", "web-5"), now);

        assert_eq!(
            types(&messages),
            [("web-5".to_owned(), "CONNECT".to_owned()), ("web-5".to_owned(), "LOAD".to_owned())]
        );
    }

    #[test]
    fn the_end_of_the_video_a_load_replaced_is_not_taken_for_its_status() {
        let now = Instant::now();
        let mut control = playing(now);
        let sent = control.load(media(), 0.0, now);
        let interrupted = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 3, "playerState": "IDLE", "idleReason": "INTERRUPTED" }] }),
        );

        control.receive(&interrupted, now);
        control.receive(&answer_with(&sent, json!({ "mediaSessionId": 4, "playerState": "PLAYING", "currentTime": 0.5 })), now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn the_replaced_video_ending_after_the_next_one_started_is_passed_over() {
        let now = Instant::now();
        let mut control = playing(now);
        let sent = control.load(media(), 0.0, now);
        control.receive(&answer_with(&sent, json!({ "mediaSessionId": 4, "playerState": "PLAYING", "currentTime": 0.5 })), now);

        control.receive(&media_status("IDLE", 0.0), now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn of_two_loads_in_flight_the_second_is_the_one_playing() {
        let now = Instant::now();
        let mut control = playing(now);
        let first = control.load(media(), 0.0, now);
        let second = control.load(media(), 0.0, now);
        let first_interrupted = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 4, "playerState": "IDLE", "idleReason": "INTERRUPTED" }] }),
        );

        control.receive(&answer_with(&first, json!({ "mediaSessionId": 4, "playerState": "PLAYING" })), now);
        control.receive(&first_interrupted, now);
        control.receive(&answer_with(&second, json!({ "mediaSessionId": 5, "playerState": "PLAYING" })), now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn after_two_loads_in_flight_a_pause_goes_to_the_seconds_media_session() {
        let now = Instant::now();
        let mut control = playing(now);
        let first = control.load(media(), 0.0, now);
        let second = control.load(media(), 0.0, now);
        control.receive(&answer_with(&first, json!({ "mediaSessionId": 4, "playerState": "PLAYING" })), now);
        control.receive(&answer_with(&second, json!({ "mediaSessionId": 5, "playerState": "PLAYING" })), now);

        let messages = control.pause(now);

        let Payload::Text(text) = &messages[0].payload else { panic!("binary pause") };
        assert_eq!(serde_json::from_str::<Value>(text).unwrap()["mediaSessionId"], json!(5));
    }

    #[test]
    fn an_earlier_load_failing_does_not_fail_the_one_in_flight() {
        let now = Instant::now();
        let mut control = playing(now);
        let first = control.load(media(), 0.0, now);
        control.load(media(), 0.0, now);

        control.receive(&answer_of(&first, "LOAD_FAILED"), now);

        assert_eq!(control.status().phase, Phase::Starting);
    }

    #[test]
    fn an_earlier_load_cancelled_by_the_next_is_passed_over() {
        let now = Instant::now();
        let mut control = playing(now);
        let first = control.load(media(), 0.0, now);
        control.load(media(), 0.0, now);

        control.receive(&answer_of(&first, "LOAD_CANCELLED"), now);

        assert_eq!(control.status().phase, Phase::Starting);
    }

    #[test]
    fn a_load_cancelled_by_someone_elses_ends_the_cast() {
        let now = Instant::now();
        let mut control = playing(now);
        let sent = control.load(media(), 0.0, now);

        control.receive(&answer_of(&sent, "LOAD_CANCELLED"), now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn a_load_asked_for_paused_tells_the_device_not_to_start() {
        let now = Instant::now();

        let (_, sent) = loading_paused(now);

        let Payload::Text(text) = &sent[1].payload else { panic!("binary load") };
        assert_eq!(serde_json::from_str::<Value>(text).unwrap()["autoplay"], json!(false));
    }

    #[test]
    fn a_load_asked_for_paused_that_arrives_paused_is_left_so() {
        let now = Instant::now();
        let (mut control, sent) = loading_paused(now);

        let messages = control.receive(&answer(&sent, "PAUSED", 0.0), now);

        assert_eq!((types(&messages), control.status().phase.clone()), (Vec::new(), Phase::Paused));
    }

    #[test]
    fn a_load_asked_for_paused_that_the_device_starts_anyway_is_paused() {
        let now = Instant::now();
        let (mut control, sent) = loading_paused(now);

        let messages = control.receive(&answer(&sent, "BUFFERING", 0.0), now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "PAUSE".to_owned())]);
    }

    /// The device's answer to the LOAD among `sent` while it still loads it,
    /// in media session 3.
    fn still_loading_answer(sent: &[CastMessage]) -> CastMessage {
        answer_with(
            sent,
            json!({ "mediaSessionId": 3, "playerState": "IDLE", "extendedStatus": { "playerState": "LOADING", "mediaSessionId": 3 } }),
        )
    }

    #[test]
    fn a_play_during_a_paused_load_outlasts_an_answer_that_it_still_loads() {
        let now = Instant::now();
        let (mut control, sent) = loading_paused(now);
        control.play(now);
        control.receive(&still_loading_answer(&sent), now);

        let messages = control.receive(&media_status("PAUSED", 0.0), now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "PLAY".to_owned())]);
    }

    #[test]
    fn a_play_during_a_paused_load_outlasts_the_device_buffering_it() {
        let now = Instant::now();
        let (mut control, sent) = loading_paused(now);
        control.play(now);
        control.receive(&still_loading_answer(&sent), now);

        let mut messages = control.receive(&media_status("BUFFERING", 0.0), now);
        messages.extend(control.receive(&media_status("PAUSED", 0.0), now));

        assert_eq!(types(&messages), [("web-5".to_owned(), "PLAY".to_owned())]);
    }

    #[test]
    fn a_load_that_fails_after_an_answer_that_it_still_loads_is_failed() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.receive(&still_loading_answer(&sent), now);

        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        assert_eq!(
            control.status().phase,
            Phase::Failed(Failure::Refused("the device could not load the video".to_owned()))
        );
    }

    #[test]
    fn a_video_stopped_while_it_loads_stays_stopped_when_its_load_fails() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.receive(&still_loading_answer(&sent), now);
        control.stop_video();

        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        assert_eq!(control.status().phase, Phase::Idle);
    }

    #[test]
    fn a_video_stopped_after_its_load_left_shows_stopped_through_the_rest_of_the_load() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.stop_video();

        control.receive(&still_loading_answer(&sent), now);
        let while_loading = control.status().phase.clone();
        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        assert_eq!((while_loading, control.status().phase.clone()), (Phase::Idle, Phase::Idle));
    }

    #[test]
    fn the_failed_load_of_a_stopped_video_says_nothing_more_afterwards() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.receive(&still_loading_answer(&sent), now);
        control.stop_video();
        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        control.receive(&from_device("web-5", MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 3, "playerState": "IDLE", "idleReason": "ERROR" }] })), now);

        assert_eq!(control.status().phase, Phase::Idle);
    }

    #[test]
    fn another_senders_video_after_a_stopped_load_failed_unanswered_ends_the_cast() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.stop_video();
        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        control.receive(&from_device("web-5", MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 9, "playerState": "PLAYING" }] })), now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn another_senders_video_still_loading_after_a_stopped_load_failed_ends_the_cast() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.stop_video();
        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);
        let theirs = json!({ "mediaSessionId": 9, "playerState": "IDLE", "extendedStatus": { "playerState": "LOADING" } });

        control.receive(&from_device("web-5", MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [theirs] })), now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn while_the_device_still_loads_only_the_loads_own_media_session_counts() {
        let now = Instant::now();
        let mut control = playing(now);
        let first = control.load(media(), 0.0, now);
        let second = control.load(media(), 0.0, now);
        let reported = |session: i64| {
            from_device("web-5", MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": session, "playerState": "PLAYING" }] }))
        };
        control.receive(&answer_with(&first, json!({ "mediaSessionId": 4, "playerState": "PLAYING" })), now);
        control.receive(&answer_with(&second, json!({ "mediaSessionId": 5, "playerState": "IDLE", "extendedStatus": { "playerState": "LOADING" } })), now);
        control.receive(&reported(4), now);
        assert_eq!(control.status().phase, Phase::Starting);

        control.receive(&reported(5), now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn a_play_during_a_load_asked_for_paused_plays_once_it_arrives() {
        let now = Instant::now();
        let (mut control, sent) = loading_paused(now);
        control.play(now);

        let messages = control.receive(&answer(&sent, "PAUSED", 0.0), now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "PLAY".to_owned())]);
    }

    #[test]
    fn another_senders_video_in_the_media_player_ends_the_cast() {
        let now = Instant::now();
        let mut control = playing(now);
        let theirs = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 9, "playerState": "PLAYING" }] }),
        );

        control.receive(&theirs, now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn a_pause_during_the_load_is_sent_once_the_video_arrives() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        let sent = control.receive(&receiver_status("s-1", "web-5"), now);
        control.pause(now);

        let messages = control.receive(&answer(&sent, "BUFFERING", 0.0), now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "PAUSE".to_owned())]);
    }

    #[test]
    fn a_seek_during_the_load_is_sent_once_the_video_arrives() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        let sent = control.receive(&receiver_status("s-1", "web-5"), now);
        control.seek(42.0, now);

        let messages = control.receive(&answer(&sent, "BUFFERING", 0.0), now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "SEEK".to_owned())]);
    }

    #[test]
    fn a_speed_set_during_the_load_is_sent_once_the_video_arrives() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        let sent = control.receive(&receiver_status("s-1", "web-5"), now);
        control.set_rate(1.5);

        let messages = control.receive(&answer(&sent, "BUFFERING", 0.0), now);

        let Payload::Text(text) = &messages[0].payload else { panic!("binary speed") };
        let value: Value = serde_json::from_str(text).unwrap();
        assert_eq!((&value["type"], &value["playbackRate"]), (&json!("SET_PLAYBACK_RATE"), &json!(1.5)));
    }

    #[test]
    fn a_seek_during_the_load_shows_where_it_goes_and_not_the_start() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        let sent = control.receive(&receiver_status("s-1", "web-5"), now);
        control.seek(42.0, now);

        control.receive(&answer(&sent, "BUFFERING", 0.0), now);

        assert_eq!(control.status().position_at(now), 42.0);
    }

    #[test]
    fn a_status_that_only_moves_the_clock_keeps_the_state() {
        let now = Instant::now();
        let mut control = playing(now);
        let partial = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 3, "currentTime": 9.0 }] }),
        );

        control.receive(&partial, now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn a_load_still_under_way_is_starting_not_idle() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let loading = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 3, "playerState": "IDLE", "extendedStatus": { "playerState": "LOADING", "mediaSessionId": 3 } }] }),
        );

        control.receive(&loading, now);

        assert_eq!(control.status().phase, Phase::Starting);
    }

    #[test]
    fn every_other_heartbeat_asks_where_the_video_is() {
        let now = Instant::now();
        let mut control = playing(now);
        control.heartbeat(now);

        let messages = control.heartbeat(now);

        assert_eq!(
            types(&messages),
            [("receiver-0".to_owned(), "PING".to_owned()), ("web-5".to_owned(), "GET_STATUS".to_owned())]
        );
    }

    #[test]
    fn a_video_stopped_during_its_load_is_stopped_once_it_arrives() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        let sent = control.receive(&receiver_status("s-1", "web-5"), now);
        control.stop_video();

        let messages = control.receive(&answer(&sent, "BUFFERING", 0.0), now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "STOP".to_owned())]);
    }

    #[test]
    fn a_video_stopped_before_the_media_player_started_is_never_loaded() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.load(media(), 0.0, now);
        control.stop_video();

        let messages = control.receive(&receiver_status("s-1", "web-5"), now);

        assert!(messages.is_empty(), "{:?}", types(&messages));
    }

    #[test]
    fn a_stopped_video_leaves_the_cast_going() {
        let now = Instant::now();
        let mut control = playing(now);

        let messages = control.stop_video();

        assert_eq!((types(&messages), control.status().phase.clone()), (vec![("web-5".to_owned(), "STOP".to_owned())], Phase::Idle));
    }

    #[test]
    fn a_media_player_already_running_is_not_joined_before_a_load() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.open();

        let messages = control.receive(&receiver_status("s-1", "web-5"), now);

        assert!(messages.is_empty(), "{:?}", types(&messages));
    }

    #[test]
    fn a_load_joins_a_media_player_that_was_already_running() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.open();
        control.receive(&receiver_status("s-1", "web-5"), now);

        let messages = control.load(media(), 0.0, now);

        assert_eq!(
            types(&messages),
            [("web-5".to_owned(), "CONNECT".to_owned()), ("web-5".to_owned(), "LOAD".to_owned())]
        );
    }

    #[test]
    fn a_second_load_while_launching_does_not_launch_twice() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&nothing_running(), now);
        control.load(media(), 0.0, now);

        let messages = control.load(media(), 5.0, now);

        assert!(messages.is_empty(), "{:?}", types(&messages));
    }

    #[test]
    fn a_load_while_the_media_player_runs_goes_straight_to_it() {
        let now = Instant::now();
        let mut control = playing(now);

        let messages = control.load(media(), 0.0, now);

        assert_eq!(types(&messages), [("web-5".to_owned(), "LOAD".to_owned())]);
    }

    #[test]
    fn the_device_reports_playing() {
        let now = Instant::now();

        let control = playing(now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn the_position_runs_on_between_reports_while_playing() {
        let now = Instant::now();
        let control = playing(now);

        let later = control.status().position_at(now + Duration::from_secs(3));

        assert!((later - 4.0).abs() < 1e-9, "{later}");
    }

    #[test]
    fn the_position_stands_still_while_paused() {
        let now = Instant::now();
        let mut control = playing(now);
        control.receive(&media_status("PAUSED", 7.0), now);

        let later = control.status().position_at(now + Duration::from_secs(3));

        assert_eq!(later, 7.0);
    }

    #[test]
    fn the_position_never_runs_past_the_end() {
        let now = Instant::now();
        let control = playing(now);

        let later = control.status().position_at(now + Duration::from_secs(60));

        assert_eq!(later, 19.0);
    }

    #[test]
    fn a_pause_names_the_media_session() {
        let now = Instant::now();
        let mut control = playing(now);

        let messages = control.pause(now);

        let Payload::Text(text) = &messages[0].payload else { panic!("binary pause") };
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap(),
            json!({ "type": "PAUSE", "requestId": 3, "mediaSessionId": 3 })
        );
    }

    #[test]
    fn a_pause_shows_at_once() {
        let now = Instant::now();
        let mut control = playing(now);

        control.pause(now);

        assert_eq!(control.status().phase, Phase::Paused);
    }

    #[test]
    fn a_seek_moves_the_position_before_the_device_answers() {
        let now = Instant::now();
        let mut control = playing(now);

        control.seek(12.0, now);

        assert_eq!(control.status().position_at(now), 12.0);
    }

    #[test]
    fn nothing_is_sent_to_a_media_session_that_does_not_exist() {
        let now = Instant::now();
        let mut control = Control::new(now);

        let messages = control.pause(now);

        assert!(messages.is_empty());
    }

    #[test]
    fn a_ping_from_the_device_is_answered() {
        let now = Instant::now();
        let mut control = Control::new(now);

        let messages = control.receive(&from_device(RECEIVER_ID, HEARTBEAT, json!({ "type": "PING" })), now);

        assert_eq!(types(&messages), [("receiver-0".to_owned(), "PONG".to_owned())]);
    }

    #[test]
    fn the_device_volume_is_read_from_its_status() {
        let now = Instant::now();

        let control = playing(now);

        assert_eq!(control.status().volume, Some(0.4));
    }

    #[test]
    fn a_video_played_to_its_end_is_finished() {
        let now = Instant::now();
        let mut control = playing(now);
        let finished = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 3, "playerState": "IDLE", "idleReason": "FINISHED" }] }),
        );

        control.receive(&finished, now);

        assert_eq!(control.status().phase, Phase::Finished);
    }

    #[test]
    fn a_failed_load_is_reported_and_the_cast_goes_on() {
        let now = Instant::now();
        let mut control = playing(now);
        let sent = control.load(media(), 0.0, now);

        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        assert_eq!(
            control.status().phase,
            Phase::Failed(Failure::Refused("the device could not load the video".to_owned()))
        );
    }

    #[test]
    fn another_app_on_the_device_ends_the_cast() {
        let now = Instant::now();
        let mut control = playing(now);
        let youtube = from_device(
            RECEIVER_ID,
            RECEIVER,
            json!({ "type": "RECEIVER_STATUS", "status": { "applications": [{ "appId": "233637DE", "sessionId": "y", "transportId": "web-9" }] } }),
        );

        control.receive(&youtube, now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn the_media_player_started_anew_by_someone_else_ends_the_cast() {
        let now = Instant::now();
        let mut control = playing(now);

        control.receive(&receiver_status("s-2", "web-7"), now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn the_device_closing_the_channel_ends_the_cast_as_lost() {
        let now = Instant::now();
        let mut control = playing(now);

        control.receive(&from_device(RECEIVER_ID, CONNECTION, json!({ "type": "CLOSE" })), now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Lost));
    }

    #[test]
    fn stopping_closes_the_media_player_on_the_device() {
        let now = Instant::now();
        let mut control = playing(now);

        let messages = control.end_cast();

        assert_eq!(
            types(&messages),
            [
                ("web-5".to_owned(), "CLOSE".to_owned()),
                ("receiver-0".to_owned(), "STOP".to_owned()),
                ("receiver-0".to_owned(), "CLOSE".to_owned()),
            ]
        );
    }

    #[test]
    fn stopping_before_anything_loaded_leaves_a_running_media_player_alone() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.open();
        control.receive(&receiver_status("s-1", "web-5"), now);

        let messages = control.end_cast();

        assert_eq!(types(&messages), [("receiver-0".to_owned(), "CLOSE".to_owned())]);
    }

    #[test]
    fn a_launch_the_device_refuses_is_declined() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&nothing_running(), now);
        control.load(media(), 0.0, now);
        let refused = from_device(RECEIVER_ID, RECEIVER, json!({ "type": "LAUNCH_ERROR", "reason": "NOT_FOUND" }));

        control.receive(&refused, now);

        assert_eq!(
            control.status().phase,
            Phase::Failed(Failure::Declined("its media player did not start: NOT_FOUND".to_owned()))
        );
    }

    #[test]
    fn a_load_asks_for_no_speed_the_media_player_refuses() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);

        let messages = control.load(MediaInfo { rate: 3.0, ..media() }, 0.0, now);

        let Payload::Text(text) = &messages[1].payload else { panic!("binary load") };
        assert_eq!(serde_json::from_str::<Value>(text).unwrap()["playbackRate"], json!(2.0));
    }

    #[test]
    fn a_refused_load_request_fails_rather_than_loading_for_ever() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        let refused = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "INVALID_REQUEST", "requestId": load_request(&sent), "reason": "INVALID_PARAMS" }),
        );

        control.receive(&refused, now);

        assert_eq!(control.status().phase, Phase::Failed(Failure::Declined("it refused the request: INVALID_PARAMS".to_owned())));
    }

    #[test]
    fn a_load_that_takes_over_a_minute_fails() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        control.load(media(), 0.0, now);

        control.heartbeat(now + Duration::from_secs(61));

        assert_eq!(control.status().phase, Phase::Failed(Failure::Refused("the device did not start the video".to_owned())));
    }

    #[test]
    fn a_device_that_keeps_saying_it_is_loading_fails_after_a_minute() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        let still_loading = answer_with(
            &sent,
            json!({ "mediaSessionId": 3, "playerState": "IDLE", "extendedStatus": { "playerState": "LOADING", "mediaSessionId": 3 } }),
        );
        control.receive(&still_loading, now);

        control.heartbeat(now + Duration::from_secs(61));

        assert_eq!(control.status().phase, Phase::Failed(Failure::Refused("the device did not start the video".to_owned())));
    }

    #[test]
    fn a_load_past_its_deadline_stays_failed_when_the_device_still_says_it_loads() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        let loading = json!({ "mediaSessionId": 3, "playerState": "IDLE", "extendedStatus": { "playerState": "LOADING", "mediaSessionId": 3 } });
        control.receive(&answer_with(&sent, loading.clone()), now);
        let later = now + Duration::from_secs(61);
        control.heartbeat(later);

        // The answer to the heartbeat's GET_STATUS.
        control.receive(&from_device("web-5", MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 9, "status": [loading] })), later);

        assert_eq!(control.status().phase, Phase::Failed(Failure::Refused("the device did not start the video".to_owned())));
    }

    #[test]
    fn a_video_refused_before_loading_is_not_hidden_by_the_one_before_it() {
        let now = Instant::now();
        let mut control = playing(now);
        control.refuse(Failure::Declined("its picture and sound come as two files".to_owned()));

        control.receive(&media_status("PLAYING", 5.0), now);

        assert!(matches!(control.status().phase, Phase::Failed(Failure::Declined(_))), "{:?}", control.status().phase);
    }

    #[test]
    fn a_late_answer_to_a_load_past_its_deadline_keeps_the_failure() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        let later = now + Duration::from_secs(61);
        control.heartbeat(later);
        let reported = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 4, "playerState": "PLAYING" }] }),
        );

        control.receive(&answer_with(&sent, json!({ "mediaSessionId": 4, "playerState": "BUFFERING" })), later);
        control.receive(&reported, later);

        assert_eq!(control.status().phase, Phase::Failed(Failure::Refused("the device did not start the video".to_owned())));
    }

    #[test]
    fn the_answer_to_the_load_before_a_refused_video_keeps_the_refusal() {
        let now = Instant::now();
        let mut control = playing(now);
        let sent = control.load(media(), 0.0, now);
        control.refuse(Failure::Declined("its picture and sound come as two files".to_owned()));

        control.receive(&answer_with(&sent, json!({ "mediaSessionId": 4, "playerState": "PLAYING" })), now);

        assert!(matches!(control.status().phase, Phase::Failed(Failure::Declined(_))), "{:?}", control.status().phase);
    }

    #[test]
    fn another_senders_video_after_a_failed_load_ends_the_cast() {
        let now = Instant::now();
        let mut control = playing(now);
        control.refuse(Failure::Declined("its picture and sound come as two files".to_owned()));
        let theirs = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 9, "playerState": "PLAYING" }] }),
        );

        control.receive(&theirs, now);

        assert_eq!(control.status().phase, Phase::Ended(Ended::Closed));
    }

    #[test]
    fn a_video_that_started_is_not_failed_by_its_load_deadline() {
        let now = Instant::now();
        let mut control = playing(now);

        control.heartbeat(now + Duration::from_secs(61));

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn a_failed_load_keeps_its_own_reason_past_the_deadline() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        control.receive(&answer_of(&sent, "LOAD_FAILED"), now);

        control.heartbeat(now + Duration::from_secs(61));

        assert_eq!(
            control.status().phase,
            Phase::Failed(Failure::Refused("the device could not load the video".to_owned()))
        );
    }

    #[test]
    fn the_interrupted_end_of_another_senders_video_is_not_taken_for_the_load() {
        let now = Instant::now();
        let mut control = Control::new(now);
        control.receive(&receiver_status("s-1", "web-5"), now);
        let sent = control.load(media(), 0.0, now);
        let theirs_ending = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "INTERRUPTED" }] }),
        );
        control.receive(&theirs_ending, now);

        control.receive(&answer(&sent, "PLAYING", 0.0), now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn an_idle_report_of_another_media_session_leaves_the_cast_alone() {
        let now = Instant::now();
        let mut control = playing(now);
        let other_idle = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "CANCELLED" }] }),
        );

        control.receive(&other_idle, now);

        assert_eq!(control.status().phase, Phase::Playing);
    }

    #[test]
    fn an_error_after_the_video_played_is_it_breaking_off() {
        let now = Instant::now();
        let mut control = playing(now);
        let broke = from_device(
            "web-5",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 3, "playerState": "IDLE", "idleReason": "ERROR" }] }),
        );

        control.receive(&broke, now);

        assert!(matches!(control.status().phase, Phase::Failed(Failure::BrokeOff(_))), "{:?}", control.status().phase);
    }

    #[test]
    fn the_volume_just_set_is_not_undone_by_an_older_report() {
        let now = Instant::now();
        let mut control = playing(now);
        control.set_volume(0.8, now);

        control.receive(&receiver_status("s-1", "web-5"), now + Duration::from_millis(200));

        assert_eq!(control.status().volume, Some(0.8));
    }

    #[test]
    fn the_devices_volume_counts_again_a_moment_later() {
        let now = Instant::now();
        let mut control = playing(now);
        control.set_volume(0.8, now);

        control.receive(&receiver_status("s-1", "web-5"), now + Duration::from_secs(3));

        assert_eq!(control.status().volume, Some(0.4));
    }
}
