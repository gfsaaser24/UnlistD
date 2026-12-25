//! Stream resolution: direct InnerTube first, yt-dlp fallback, cached in memory.
//!
//! Two transports are possible, and only one of them gives both quality and
//! speed:
//!
//! * **HLS (used).** The visionOS InnerTube response (or yt-dlp when that is
//!   refused) exposes a master playlist, and the variant playlist
//!   inside it names one resolution. mpv plays that playlist through ffmpeg, so
//!   the media is fetched by ffmpeg rather than mpv's libcurl stack. Cold direct
//!   loads render their first frame in roughly 1.2-1.6s at 1080p, with
//!   everything up to 2160p available.
//! * **DASH (avoided).** Direct googlevideo `videoplayback` URLs from the usual
//!   clients answer 403 to any client that does not carry a PO token, which is
//!   why mpv's own yt-dlp hook used to take ~7s retrying before falling back.
//!
//! A direct URL from the Android client is kept as a fallback for videos without
//! an HLS manifest; it is fetched fine but only exists as a 360p muxed stream.
//!
//! A live stream the user opens is first handed to Streamlink, when it is
//! installed and the setting allows it. Streamlink only prints a URL; anything
//! else it does or fails to do leads to the steps above.
//!
//! Every step above asks as nobody. YouTube sometimes refuses that for a whole
//! network until the viewer signs in ("Sign in to confirm you're not a bot").
//! No anonymous step gets past it, so none is tried: the lookup stops with
//! [`NoStream::BotCheck`], and the app may ask once more as the signed-in
//! user through [`resolve_signed`], for a video that user opened. Nothing
//! else here ever carries the account.

use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// googlevideo URLs carry their own expiry a few hours out; stay well inside it.
const TTL: Duration = Duration::from_secs(45 * 60);

/// Default ceiling for the variant picked out of the master playlist.
pub const DEFAULT_MAX_HEIGHT: u32 = 1080;

/// How long Streamlink gets to print a URL before the built-in path takes
/// over.
const STREAMLINK_LIMIT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug)]
pub struct Resolved {
    pub video: String,
    pub audio: Option<String>,
    /// When `video` was picked from a master playlist, the variants of it a
    /// cast device chooses from, best first: see `cast_variants`.
    pub cast_variants: Vec<unlistd_cast::hls::Variant>,
    /// The video is on air right now. The player response says so; without
    /// one, this is what the caller knew. Cards from history, the saved list
    /// and the queue cannot say, so the app learns it here.
    pub live: bool,
    pub at: Instant,
}

/// What a resolution is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Ahead of a click: a hovered card, the first card of a grid.
    Prefetch,
    /// The user opened the video.
    Play,
}

/// Everything a resolution is asked for besides the video. One value, so that
/// a new preference is a new field here and not a new argument at every call.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Ceiling for the variant picked out of the master playlist.
    pub max_height: u32,
    pub intent: Intent,
    /// The card or the watch page already said the video is live.
    pub known_live: bool,
    /// The user's setting: resolve live streams through Streamlink when it is
    /// installed.
    pub streamlink: bool,
}

/// A height alone is a complete request: a prefetch of a video nothing is
/// known about, for which no helper program is started.
impl From<u32> for Options {
    fn from(max_height: u32) -> Self {
        Options {
            max_height,
            intent: Intent::Prefetch,
            known_live: false,
            streamlink: false,
        }
    }
}

/// Why a video has no stream.
#[derive(Clone, Debug, PartialEq)]
pub enum NoStream {
    /// A scheduled stream or premiere that has not started. Nothing failed,
    /// and nothing was tried beyond the one player request.
    Upcoming,
    /// YouTube refuses this network's anonymous requests until the viewer
    /// signs in. Asking again as nobody would be refused the same way.
    BotCheck,
    /// Anything else, as a message for the user.
    Failed(String),
}


/// Shared cache plus in-flight reservations, so one video is never resolved twice.
#[derive(Clone, Default)]
pub struct Streams {
    cache: Arc<Mutex<HashMap<(String, u32), Resolved>>>,
    in_flight: Arc<Mutex<HashSet<(String, u32)>>>,
}

impl Streams {
    pub fn get(&self, id: &str, height: u32) -> Option<Resolved> {
        let cache = self.cache.lock().ok()?;
        cache
            .get(&(id.to_string(), height))
            .filter(|resolved| resolved.at.elapsed() < TTL)
            .cloned()
    }

    /// Reserve a video for resolution. False when it is cached or already running.
    pub fn claim(&self, id: &str, height: u32) -> bool {
        if self.get(id, height).is_some() {
            return false;
        }
        self.in_flight
            .lock()
            .map(|mut set| set.insert((id.to_string(), height)))
            .unwrap_or(false)
    }

    pub fn store(&self, id: &str, height: u32, resolved: Resolved) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&(id.to_string(), height));
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert((id.to_string(), height), resolved);
        }
    }

    pub fn release(&self, id: &str, height: u32) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&(id.to_string(), height));
        }
    }

    /// Drop every resolved quality for one video, used when a live quality
    /// change forces a fresh resolution.
    pub fn clear_cache(&self, id: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.retain(|(cached_id, _), _| cached_id != id);
        }
    }
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(BROWSER_USER_AGENT)
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_default()
    })
}

pub(crate) const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

/// YouTube's player API now treats a missing visitor context as a bot. The
/// value is public per-session data, not a credential; fetching it once and
/// reusing it is the difference between a 0.1s player response and a
/// `LOGIN_REQUIRED` refusal that costs several seconds in yt-dlp.
async fn visitor_data() -> Option<String> {
    static VISITOR: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    let slot = VISITOR.get_or_init(|| Mutex::new(None));
    if let Ok(cached) = slot.lock() {
        if let Some(value) = cached.as_ref() {
            return Some(value.clone());
        }
    }

    let started = Instant::now();
    let html = client()
        .get("https://www.youtube.com/")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    let value = parse_visitor_data(&html);
    log_timing("visitor data", started);
    if let Ok(mut cached) = slot.lock() {
        *cached = value.clone();
    }
    value
}

/// Warm the visitor cache while the app is loading its first screen. This is
/// deliberately best-effort: a failed fetch just means the player request
/// falls back to its previous behavior.
pub async fn warm_visitor_data() {
    let _ = visitor_data().await;
}

fn parse_visitor_data(html: &str) -> Option<String> {
    let marker = "\"visitorData\":\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let value = rest[..end].trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn watch_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

pub fn timing_enabled() -> bool {
    std::env::var_os("UNLISTD_TIMING").is_some()
}

fn log_timing(label: &str, started: Instant) {
    if timing_enabled() {
        eprintln!(
            "[unlistd timing] {label}: {:.2}s",
            started.elapsed().as_secs_f64()
        );
    }
}

/// Resolve a playable URL: an HLS variant playlist when possible, else a direct
/// stream. Async because the playlist is fetched over HTTP; yt-dlp and
/// Streamlink run on a blocking thread.
pub async fn resolve(id: &str, options: Options) -> Result<Resolved, NoStream> {
    let force_ytdlp = std::env::var_os("UNLISTD_DISABLE_INNERTUBE").is_some();
    resolve_with(id, options, force_ytdlp).await
}

async fn resolve_with(
    id: &str,
    options: Options,
    force_ytdlp: bool,
) -> Result<Resolved, NoStream> {
    let started = Instant::now();
    let max_height = options.max_height.max(1);
    let request = id.to_string();
    // Streamlink first, where it may run. Whatever goes wrong with it, the
    // steps below are what would have run without it.
    let streamlink = if streamlink_may_run(&options) {
        let request = request.clone();
        tokio::task::spawn_blocking(move || {
            let program = streamlink_program(&options, || crate::tools::locate("streamlink"))?;
            streamlink_url(&program, &request, max_height, STREAMLINK_LIMIT)
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    if let Some(video) = streamlink {
        log_timing("stream resolution total", started);
        return Ok(Resolved {
            video,
            audio: None,
            cast_variants: Vec::new(),
            // Streamlink was asked only because the video is live.
            live: true,
            at: Instant::now(),
        });
    }

    let manifest_started = Instant::now();
    let answer = if force_ytdlp {
        None
    } else {
        innertube_player(&request).await
    };
    // yt-dlp would only spend seconds finding out the same thing.
    if answer.as_ref().is_some_and(|answer| answer.upcoming) {
        return Err(NoStream::Upcoming);
    }
    // yt-dlp asks as nobody too, and three more refused requests only keep
    // the network flagged for longer.
    if answer.as_ref().is_some_and(|answer| answer.bot_check) {
        return Err(NoStream::BotCheck);
    }
    let live = answer
        .as_ref()
        .map(|answer| answer.live)
        .unwrap_or(options.known_live);
    let manifest = match answer.and_then(|answer| answer.manifest) {
        Some(manifest) => Some(manifest),
        None => {
            let request = request.clone();
            let legacy = std::env::var_os("UNLISTD_LEGACY_YTDLP").is_some();
            tokio::task::spawn_blocking(move || manifest_blocking(&request, legacy))
                .await
                .ok()
                .and_then(Result::ok)
        }
    };
    if manifest.is_some() {
        log_timing("manifest extraction total", manifest_started);
    }

    if let Some(master) = manifest {
        let playlist_started = Instant::now();
        if let Ok(playlist) = http_text(&master).await {
            log_timing("playlist fetch", playlist_started);
            log_timing("stream resolution total", started);
            return Ok(Resolved {
                live,
                ..resolved_from_playlist(&master, &playlist, max_height)
            });
        }
    }

    let request = id.to_string();
    let result = tokio::task::spawn_blocking(move || direct_blocking(&request, max_height))
        .await
        .unwrap_or_else(|err| Err(format!("Stream resolution failed: {err}")));
    log_timing("stream resolution total", started);
    result.map(|resolved| Resolved { live, ..resolved }).map_err(no_stream)
}

/// Why a helper's lookup failed: the bot check when its message says so,
/// since the player request is not the only place YouTube raises it.
fn no_stream(message: String) -> NoStream {
    if says_bot_check(&message) { NoStream::BotCheck } else { NoStream::Failed(message) }
}

/// Whether a refusal is YouTube's "Sign in to confirm you're not a bot". The
/// apostrophe comes straight or curly, so the words after it are matched.
fn says_bot_check(text: &str) -> bool {
    text.to_ascii_lowercase().contains("not a bot")
}

/// What every copy of the session made for a signed lookup is called, so
/// that one a crash left behind can be told from the session's own files.
const COPY_PREFIX: &str = "helper-";
const COPY_SUFFIX: &str = ".txt";

/// A name for a new copy of the session, unlike any other.
pub fn session_copy_name() -> String {
    format!("{COPY_PREFIX}{}{COPY_SUFFIX}", uuid::Uuid::new_v4())
}

/// Deletes the copies of the session that an earlier run left in `folder`:
/// one is deleted when its lookup ends, but not when the app is ended in the
/// middle of one. Called at launch, before any lookup.
pub fn forget_session_copies(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(COPY_PREFIX) && name.ends_with(COPY_SUFFIX) {
            if let Err(err) = std::fs::remove_file(entry.path()) {
                eprintln!("[stream] a copy of the session could not be deleted: {err}");
            }
        }
    }
}

/// The private copy of the session's cookies that one signed lookup hands to
/// yt-dlp. It is deleted when it is dropped: by the blocking task that runs
/// yt-dlp once both runs have ended, or with the lookup if that is dropped
/// before it starts. yt-dlp writes its cookie jar back to this file as it
/// exits, so it must never be deleted while yt-dlp may still be running.
pub struct CookieCopy(PathBuf);

impl CookieCopy {
    /// Takes charge of the copy written at `path`.
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for CookieCopy {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_file(&self.0) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[stream] a copy of the session could not be deleted: {err}");
            }
        }
    }
}

/// Resolves a video as the signed-in user, after YouTube refused the
/// anonymous lookup. `cookies` is a private copy of the session's cookies
/// (see `YouTube::write_session_cookies`); yt-dlp reads it, and it is deleted
/// once the last yt-dlp has exited, even when this lookup is dropped first.
///
/// Only a video the user opened is resolved this way: never a hover, a
/// prefetch or a download. It never answers [`NoStream::BotCheck`], so the
/// caller cannot be sent round again.
pub async fn resolve_signed(id: &str, max_height: u32, known_live: bool, cookies: CookieCopy) -> Result<Resolved, NoStream> {
    let started = Instant::now();
    let max_height = max_height.max(1);
    let request = id.to_string();
    // One blocking task for both yt-dlp runs, and it owns the copy: if this
    // lookup is dropped midway the task still runs to its end, so the copy is
    // never deleted under a running yt-dlp that would write it back. The
    // playlist first, and a single-file stream for a video that has none; a
    // refusal with the bot check is not asked a second time.
    let found = tokio::task::spawn_blocking(move || {
        let copy = cookies;
        match signed_manifest(&request, &copy.0) {
            Ok(master) => Ok(Signed::Playlist(master)),
            Err(err) if says_bot_check(&err) => Err(err),
            Err(_) => signed_direct(&request, max_height, &copy.0).map(Signed::Direct),
        }
    })
    .await
    .unwrap_or_else(|err| Err(format!("Stream resolution failed: {err}")));
    log_timing("signed stream resolution", started);
    let resolved = match found.map_err(signed_failure)? {
        Signed::Playlist(master) => {
            let playlist = http_text(&master).await.map_err(NoStream::Failed)?;
            resolved_from_playlist(&master, &playlist, max_height)
        }
        Signed::Direct(direct) => direct,
    };
    Ok(Resolved { live: known_live, ..resolved })
}

/// What the user reads when YouTube refused even the signed lookup with the
/// bot check. yt-dlp's own text says to pass cookies, which was done.
pub const SIGNED_BOT_CHECK: &str = "YouTube refused this video even with your account. Try again later.";

/// Why a signed lookup failed, in words the user can act on.
fn signed_failure(message: String) -> NoStream {
    if says_bot_check(&message) {
        NoStream::Failed(SIGNED_BOT_CHECK.to_string())
    } else {
        NoStream::Failed(message)
    }
}

/// What a signed lookup found.
enum Signed {
    /// The HLS master playlist.
    Playlist(String),
    Direct(Resolved),
}

/// The HLS master playlist of a video, asked for as the signed-in user.
fn signed_manifest(id: &str, cookies: &Path) -> Result<String, String> {
    let stdout = run_ytdlp_as(Some(cookies), &MANIFEST_ARGS, &watch_url(id))?;
    manifest_line(&stdout).ok_or_else(|| "This video has no adaptive stream.".to_string())
}

/// A single-file stream of a video, asked for as the signed-in user, for a
/// video without an HLS playlist.
fn signed_direct(id: &str, max_height: u32, cookies: &Path) -> Result<Resolved, String> {
    let format = format!("b[height<=?{max_height}]/b");
    let args = ["--no-warnings", "--no-playlist", "--no-progress", "-g", "-f", &format];
    parse_output(&String::from_utf8_lossy(&run_ytdlp_as(Some(cookies), &args, &watch_url(id))?))
}

/// Whether Streamlink may run at all: only for a play, only of a video
/// already known to be live, and only while the user's setting allows it. A
/// hover never starts it.
fn streamlink_may_run(options: &Options) -> bool {
    options.intent == Intent::Play && options.known_live && options.streamlink
}

/// The Streamlink to resolve with. It is looked for only once everything
/// else allows it.
fn streamlink_program(
    options: &Options,
    locate: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if streamlink_may_run(options) { locate() } else { None }
}

/// Streamlink's arguments. `--no-config` comes first: the user's own
/// Streamlink configuration can hold cookies and headers, and streams are
/// always asked for anonymously. `None` for anything that is not a
/// video id, which reaches the app from the sync file and library imports too
/// and ends up on this command line.
fn streamlink_args(id: &str, max_height: u32) -> Option<Vec<String>> {
    if !unlistd_youtube::is_video_id(id) {
        return None;
    }
    Some(vec![
        "--no-config".to_string(),
        "--stream-url".to_string(),
        format!("--stream-sorting-excludes=>{max_height}p"),
        watch_url(id),
        "best".to_string(),
    ])
}

/// The URL in what Streamlink printed for `--stream-url`: its one line, and
/// only when that is an https address. An error message, a second line or any
/// other kind of address is no answer.
fn streamlink_output(stdout: &str) -> Option<String> {
    let mut lines = stdout.lines().map(str::trim).filter(|line| !line.is_empty());
    let line = lines.next()?;
    (lines.next().is_none() && line.starts_with("https://")).then(|| line.to_string())
}

/// Ask the Streamlink at `program` for a live stream's URL. `None` unless it
/// ends well, within `limit`, having printed one: a program that cannot be
/// started, an error exit, no URL and a hang all end here, and the caller then
/// resolves the built-in way, so none of them is shown to the user.
///
/// It runs in a job because `streamlink.exe` is a launcher that starts Python:
/// ending the launcher alone would leave Python running.
fn streamlink_url(program: &Path, id: &str, max_height: u32, limit: Duration) -> Option<String> {
    use std::io::Read;

    let args = streamlink_args(id, max_height)?;
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut job = crate::tools::Job::spawn(&mut command).ok()?;
    let stdout = job.child_mut().stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        stdout.take(64 * 1024).read_to_string(&mut text).map(|_| text)
    });
    let status = crate::tools::wait_until(job.child_mut(), started + limit);
    // Whatever the child started holds the pipe open, and the read below ends
    // only when nothing does.
    let _ = job.kill();
    let text = reader.join().ok()?.ok()?;
    log_timing("streamlink", started);
    if !status?.success() {
        return None;
    }
    streamlink_output(&text)
}

/// Turn an HLS master and its variants into the stream shape consumed by the
/// player. Kept separate from the HTTP fetch so the exact quality/audio pairing
/// can be tested against a captured playlist without network access.
fn resolved_from_playlist(master: &str, playlist: &str, max_height: u32) -> Resolved {
    let picked = pick_variant(master, playlist, max_height);
    // HLS variants are video-only: the soundtrack is a separate
    // `#EXT-X-MEDIA:TYPE=AUDIO` rendition in the same master playlist, which
    // mpv has to be handed as an external audio track.
    let audio = picked
        .as_ref()
        .and_then(|variant| pick_audio(master, playlist, variant.audio_group.as_deref()));
    let cast_variants = picked
        .as_ref()
        .map(|picked| cast_variants(master, playlist, picked, max_height))
        .unwrap_or_default();
    Resolved {
        video: picked.map_or_else(|| master.to_string(), |picked| picked.url),
        audio,
        cast_variants,
        live: false,
        at: Instant::now(),
    }
}

/// What one player response says about a video.
struct PlayerAnswer {
    /// The HLS master playlist, when the video can be played.
    manifest: Option<String>,
    /// On air right now.
    live: bool,
    /// A scheduled stream or premiere that has not started.
    upcoming: bool,
    /// YouTube wants a sign-in before it answers this network at all.
    bot_check: bool,
}

/// One lightweight player API request is enough to get the HLS master. The
/// visionOS client needs the visitor context above, but no player-JS challenge,
/// and measured ~0.1s here versus ~2.5s for a yt-dlp extraction. Any
/// non-playable response falls through to yt-dlp, which remains the
/// compatibility path for restricted or unusual videos.
async fn innertube_player(id: &str) -> Option<PlayerAnswer> {
    let started = Instant::now();
    let visitor = visitor_data().await;
    let mut context = json!({
        "clientName": "VISIONOS",
        "clientVersion": "1.02",
        "deviceMake": "Apple",
        "deviceModel": "RealityDevice17,1",
        "userAgent": BROWSER_USER_AGENT,
        "osName": "visionOS",
        "osVersion": "26.5.23O471",
        "hl": "en",
        "timeZone": "UTC",
        "utcOffsetMinutes": 0
    });
    if let Some(visitor) = visitor.as_deref() {
        context["visitorData"] = json!(visitor);
    }
    let body = json!({
        "context": {"client": context},
        "videoId": id,
        "contentCheckOk": true,
        "racyCheckOk": true
    });
    let mut request = client()
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("Content-Type", "application/json")
        .header("Origin", "https://www.youtube.com")
        .header("X-YouTube-Client-Name", "101")
        .header("X-YouTube-Client-Version", "1.02")
        .header("User-Agent", BROWSER_USER_AGENT);
    if let Some(visitor) = visitor {
        request = request.header("X-Goog-Visitor-Id", visitor);
    }
    let response = request.json(&body).send().await.ok()?;
    let value: serde_json::Value = response.json().await.ok()?;
    let answer = parse_player(&value);
    log_timing("innertube manifest", started);
    Some(answer)
}

/// `isLive` is there only while a stream is on air and `isUpcoming` only
/// before it starts. `isLiveContent` says neither: it is true before, during
/// and on the recording afterwards.
fn parse_player(value: &serde_json::Value) -> PlayerAnswer {
    let says = |flag: &str| value["videoDetails"][flag] == true;
    PlayerAnswer {
        manifest: parse_innertube_manifest(value),
        live: says("isLive"),
        upcoming: says("isUpcoming"),
        bot_check: is_bot_check(value),
    }
}

/// A refusal that asks for a sign-in to show the viewer is not a bot. A video
/// that asks for a sign-in for its own reasons, an age limit for one, is not
/// this: a helper program can still play some of those anonymously.
fn is_bot_check(value: &serde_json::Value) -> bool {
    let status = &value["playabilityStatus"];
    status["status"] == "LOGIN_REQUIRED" && says_bot_check(&status.to_string())
}

/// Accept only a playable player response with a non-empty HLS manifest. Any
/// refusal, error response, or missing manifest routes to the yt-dlp fallback.
fn parse_innertube_manifest(value: &serde_json::Value) -> Option<String> {
    let status = value
        .pointer("/playabilityStatus/status")
        .and_then(|status| status.as_str())
        .unwrap_or("OK");
    if status != "OK" {
        return None;
    }
    value
        .pointer("/streamingData/hlsManifestUrl")
        .and_then(|url| url.as_str())
        .filter(|url| !url.trim().is_empty())
        .map(str::to_string)
}

/// Every HLS format in a video points at the same master playlist, so one
/// `--print` line replaces the megabyte of JSON `-j` produced: measured 2.0s
/// against 3.2s, which is the difference between a click feeling late and
/// feeling immediate.
fn manifest_blocking(id: &str, legacy: bool) -> Result<String, String> {
    // yt-dlp normally negotiates several player clients in one extraction. The
    // visionOS client alone still exposes the HLS manifest, but it needs the
    // webpage's visitor context; skipping the webpage makes it answer
    // `LOGIN_REQUIRED`. Keep the full extraction as the fallback for videos the
    // shorter path cannot resolve.
    let fast_client = if legacy {
        "youtube:player_skip=webpage"
    } else {
        "youtube:player_client=visionos"
    };
    let fast_label = if legacy {
        "yt-dlp legacy fast path"
    } else {
        "yt-dlp visionos fast path"
    };
    for (label, extractor) in [(fast_label, Some(fast_client)), ("yt-dlp full extraction", None)] {
        let started = Instant::now();
        let result = manifest_once(id, extractor);
        log_timing(label, started);
        if let Ok(url) = result {
            return Ok(url);
        }
    }
    Err("This video has no adaptive stream.".to_string())
}

/// What makes yt-dlp print a video's HLS master playlist and nothing else.
const MANIFEST_ARGS: [&str; 7] = [
    "--no-warnings",
    "--no-playlist",
    "--no-progress",
    "-f",
    "bv*[protocol^=m3u8]/ba[protocol^=m3u8]/b[protocol^=m3u8]",
    "--print",
    "%(manifest_url)s",
];

fn manifest_once(id: &str, extractor: Option<&str>) -> Result<String, String> {
    let mut args = MANIFEST_ARGS.to_vec();
    if let Some(rule) = extractor {
        args.push("--extractor-args");
        args.push(rule);
    }
    let stdout = run_ytdlp(&args, &watch_url(id))?;
    manifest_line(&stdout).ok_or_else(|| "This video has no adaptive stream.".to_string())
}

/// The playlist address in what yt-dlp printed.
fn manifest_line(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout).lines().map(str::trim).find(|line| line.starts_with("http")).map(str::to_string)
}

fn direct_blocking(id: &str, max_height: u32) -> Result<Resolved, String> {
    let started = Instant::now();
    let format = format!("b[height<=?{max_height}]/b");
    let result = run_ytdlp(
        &[
            "--no-warnings",
            "--no-playlist",
            "--no-progress",
            "--extractor-args",
            "youtube:player_client=android",
            "-g",
            "-f",
            &format,
        ],
        &watch_url(id),
    );
    log_timing("yt-dlp direct fallback", started);
    let stdout = result?;
    parse_output(&String::from_utf8_lossy(&stdout))
}

/// Every yt-dlp call is built here, and none reads the user's yt-dlp
/// configuration: a file there can add cookies, a proxy or an account to a
/// request the app means to make anonymously. The one call that carries the
/// account is given its cookie file here, by [`resolve_signed`].
fn ytdlp_command(cookies: Option<&Path>, args: &[&str], url: &str) -> Command {
    let mut command = Command::new(crate::tools::ytdlp());
    command.arg("--ignore-config");
    if let Some(cookies) = cookies {
        command.arg("--cookies").arg(cookies);
    }
    command
        .args(args)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Without CREATE_NO_WINDOW, every yt-dlp call from this GUI app opens
        // a visible console window over the player.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command
}

/// Fetch only public metadata, with no downloads or user yt-dlp configuration.
pub async fn video_metadata(id: &str) -> Result<serde_json::Value, String> {
    if id.len() != 11 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("Invalid video ID".into());
    }
    let url = watch_url(id);
    tokio::task::spawn_blocking(move || {
        use std::io::Read;

        let mut child = ytdlp_command(
            None,
            &[
                "--no-playlist", "--skip-download", "--no-warnings",
                "--socket-timeout", "5", "--retries", "0", "--extractor-retries", "0",
                "--print", "%(.{id,title,channel,channel_id,duration,view_count,upload_date,description})j",
            ],
            &url,
        )
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Could not start yt-dlp: {err}"))?;
        let deadline = Instant::now() + Duration::from_secs(12);
        let stdout = child.stdout.take().expect("yt-dlp stdout is piped");
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(256 * 1024).read_to_end(&mut bytes).map(|_| bytes)
        });
        match crate::tools::wait_until(&mut child, deadline) {
            Some(status) if status.success() => {}
            Some(_) => return Err("yt-dlp could not load video metadata".into()),
            None => return Err("yt-dlp metadata request timed out or was interrupted".into()),
        }
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        if !reader.is_finished() {
            return Err("yt-dlp metadata output timed out".into());
        }
        let bytes = reader.join().map_err(|_| "Could not read yt-dlp output")?
            .map_err(|_| "Could not read yt-dlp output")?;
        serde_json::from_slice(&bytes).map_err(|_| "Invalid yt-dlp metadata".into())
    })
    .await
    .map_err(|_| "Metadata task was interrupted")?
}

fn run_ytdlp(args: &[&str], url: &str) -> Result<Vec<u8>, String> {
    run_ytdlp_as(None, args, url)
}

/// How long one yt-dlp lookup may take before it is ended. A hung lookup
/// would otherwise leave a video on "Starting…" for as long as the process
/// lives, with no message ever reaching the app.
const YTDLP_LIMIT: Duration = Duration::from_secs(45);

/// Runs yt-dlp as nobody, or as the signed-in user when given the copy of
/// the session's cookies. One still running after [`YTDLP_LIMIT`] is ended,
/// with everything it started, and answers an error like any other failure.
fn run_ytdlp_as(cookies: Option<&Path>, args: &[&str], url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;

    let started = Instant::now();
    let mut command = ytdlp_command(cookies, args, url);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    // A job, so a hang ends the whole tree: the bundled yt-dlp is a one-file
    // build that starts a second process of its own.
    let mut job = crate::tools::Job::spawn(&mut command).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => "yt-dlp is not installed. Install it with \
                `brew install yt-dlp` (macOS) or `winget install yt-dlp` (Windows)."
            .to_string(),
        _ => format!("Could not run yt-dlp: {err}"),
    })?;
    let stdout = job
        .child_mut()
        .stdout
        .take()
        .expect("yt-dlp stdout is piped");
    let stderr = job
        .child_mut()
        .stderr
        .take()
        .expect("yt-dlp stderr is piped");
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(16 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.take(1024 * 1024).read_to_end(&mut bytes);
        bytes
    });
    let deadline = started + YTDLP_LIMIT;
    let status = crate::tools::wait_until(job.child_mut(), deadline);
    // Ending one that already ended is not an error; this ends whatever the
    // one-file build left running behind it.
    let _ = job.kill();
    let timed_out = status.is_none();
    // The pipes close with the processes, so a finished job leaves both
    // readers done; one that is not done by the deadline is left to end on
    // its own, as its result is no longer wanted.
    while !out_reader.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    let bytes = if out_reader.is_finished() {
        match out_reader.join() {
            Ok(result) => result.map_err(|_| "Could not read yt-dlp output")?,
            Err(_) => return Err("Could not read yt-dlp output".into()),
        }
    } else {
        Vec::new()
    };
    let mut err_bytes = Vec::new();
    while !err_reader.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    if err_reader.is_finished() {
        if let Ok(result) = err_reader.join() {
            err_bytes = result;
        }
    }
    if timed_out {
        return Err("Looking this video up took too long. Try again.".into());
    }
    if !status.is_some_and(|status| status.success()) {
        let stderr = String::from_utf8_lossy(&err_bytes);
        let line = stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim();
        return Err(if line.is_empty() {
            "yt-dlp could not resolve this video.".to_string()
        } else {
            format!("Could not resolve this video: {line}")
        });
    }
    Ok(bytes)
}

async fn http_text(url: &str) -> Result<String, String> {
    let response = client()
        .get(url)
        .send()
        .await
        .map_err(|err| format!("Could not load the stream playlist: {err}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "The stream playlist returned HTTP {}",
            response.status().as_u16()
        ));
    }
    response
        .text()
        .await
        .map_err(|err| format!("Could not read the stream playlist: {err}"))
}

/// A chosen video variant plus the audio rendition group it expects.
struct Variant {
    url: String,
    audio_group: Option<String>,
    /// Its `#EXT-X-STREAM-INF` attribute list, as the master has it.
    attributes: String,
}

/// Where a variant stands among those at or below the height cap. The
/// fields are in the order they count, so the derived ordering is the ranking.
/// A variant that leaves an attribute out gets its lowest value (SDR for the
/// range), so a playlist that states none of them is ranked by height alone.
/// Of two variants that rank alike the one listed first is kept.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// An HDR picture is 10-bit and has to be tone-mapped for an ordinary
    /// screen, so it is played only when nothing else fits. Any
    /// `VIDEO-RANGE` other than `SDR` is HDR.
    sdr: bool,
    height: u32,
    /// Thousandths of a frame per second, so that 59.94 orders as a whole
    /// number.
    frame_rate: u32,
    codec: u8,
}

/// The codec rank of H.264.
const H264: u8 = 2;

/// H.264 before VP9 before anything else: every graphics card decodes H.264
/// and most decode VP9.
fn codec_rank(codecs: Option<&str>) -> u8 {
    let lists = |prefix: &str| {
        codecs.is_some_and(|codecs| codecs.split(',').any(|codec| codec.starts_with(prefix)))
    };
    if lists("avc1") {
        H264
    } else if lists("vp09") {
        1
    } else {
        0
    }
}

/// Every variant of a master playlist, ranked, in the order it lists them.
fn variants(master: &str, playlist: &str) -> Vec<(Rank, Variant)> {
    let mut variants = Vec::new();
    let mut lines = playlist
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    while let Some(line) = lines.next() {
        if !line.starts_with("#EXT-X-STREAM-INF") {
            continue;
        }
        let rank = Rank {
            sdr: unquoted(line, "VIDEO-RANGE").is_none_or(|range| range == "SDR"),
            height: unquoted(line, "RESOLUTION")
                .and_then(|resolution| resolution.split('x').nth(1))
                .and_then(|height| height.trim().parse::<u32>().ok())
                .unwrap_or(0),
            frame_rate: unquoted(line, "FRAME-RATE")
                .and_then(|rate| rate.parse::<f32>().ok())
                .map(|rate| (rate * 1000.0).round() as u32)
                .unwrap_or(0),
            codec: codec_rank(attribute(line, "CODECS")),
        };
        let audio_group = attribute(line, "AUDIO").map(str::to_string);
        let Some(uri) = lines.next() else { break };
        if uri.starts_with('#') {
            continue;
        }
        variants.push((
            rank,
            Variant {
                url: absolute(master, uri),
                audio_group,
                attributes: line.trim_start_matches("#EXT-X-STREAM-INF:").to_string(),
            },
        ));
    }
    variants
}

/// Pick the best variant at or below `max_height`, so mpv opens one resolution
/// directly instead of parsing the master playlist and buffering subtitles.
/// Best is the tallest SDR picture, at its highest frame rate, in H.264 when
/// that height offers it.
fn pick_variant(master: &str, playlist: &str, max_height: u32) -> Option<Variant> {
    let mut best: Option<(Rank, Variant)> = None;
    for (rank, variant) in variants(master, playlist) {
        if rank.height <= max_height && best.as_ref().is_none_or(|(best, _)| rank > *best) {
            best = Some((rank, variant));
        }
    }
    best.map(|(_, variant)| variant)
}

/// The variants a cast device chooses from, best first: every SDR H.264
/// variant at or below `max_height` that goes with the picked variant's
/// sound. Every Cast device plays H.264 in MPEG-TS, each up to a size and
/// frame rate of its own (the first two Chromecasts to 1080p30 or 720p60),
/// and its player reads from `CODECS` which variants are past it and leaves
/// them out. The picked variant alone when no H.264 fits.
fn cast_variants(master: &str, playlist: &str, picked: &Variant, max_height: u32) -> Vec<unlistd_cast::hls::Variant> {
    let offered = |variant: &Variant| unlistd_cast::hls::Variant {
        attributes: variant.attributes.clone(),
        url: variant.url.clone(),
    };
    let mut ladder: Vec<(Rank, Variant)> = variants(master, playlist)
        .into_iter()
        .filter(|(rank, variant)| {
            rank.sdr && rank.codec == H264 && rank.height <= max_height && variant.audio_group == picked.audio_group
        })
        .collect();
    if ladder.is_empty() {
        return vec![offered(picked)];
    }
    // Stable, so of two that rank alike the one listed first stays first.
    ladder.sort_by(|(a, _), (b, _)| b.cmp(a));
    ladder.iter().map(|(_, variant)| offered(variant)).collect()
}

#[cfg(test)]
pub(crate) fn pick_variant_url(master: &str, playlist: &str, max_height: u32) -> Option<String> {
    pick_variant(master, playlist, max_height).map(|variant| variant.url)
}

/// The audio rendition that belongs with the chosen variant. YouTube lists two
/// (233/234, different codecs); the variant's `AUDIO` group says which one pairs
/// with its video segments.
fn pick_audio(master: &str, playlist: &str, group: Option<&str>) -> Option<String> {
    let mut first: Option<String> = None;
    let mut preferred: Option<String> = None;
    for line in playlist.lines().map(str::trim) {
        if !line.starts_with("#EXT-X-MEDIA") || !line.contains("TYPE=AUDIO") {
            continue;
        }
        let Some(uri) = attribute(line, "URI") else {
            continue;
        };
        let resolved = absolute(master, uri);
        if first.is_none() {
            first = Some(resolved.clone());
        }
        let matches_group = match (group, attribute(line, "GROUP-ID")) {
            (Some(group), Some(candidate)) => group == candidate,
            _ => false,
        };
        if matches_group || preferred.is_none() && line.contains("DEFAULT=YES") {
            preferred = Some(resolved);
        }
    }
    preferred.or(first)
}

/// Read `KEY="value"` out of an HLS tag. Values can contain commas, so a plain
/// split on ',' would cut the URLs in half.
fn attribute<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    Some(&rest[..rest.find('"')?])
}

/// Read `KEY=value` out of an HLS tag, for the attributes that are written
/// without quotes: `RESOLUTION`, `FRAME-RATE`, `VIDEO-RANGE`.
fn unquoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split(',')
        .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
}

/// Playlist entries are usually absolute; resolve the relative form anyway.
fn absolute(base: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_string();
    }
    let Some(scheme_end) = base.find("://") else {
        return uri.to_string();
    };
    let after_scheme = scheme_end + 3;
    let host_end = base[after_scheme..]
        .find('/')
        .map(|index| after_scheme + index)
        .unwrap_or(base.len());
    let origin = &base[..host_end];
    if uri.starts_with('/') {
        return format!("{origin}{uri}");
    }
    let directory = base[..base
        .rfind('/')
        .filter(|index| *index > host_end)
        .unwrap_or(host_end)]
        .to_string();
    format!("{directory}/{uri}")
}

/// `-g` prints the video URL first, then the audio URL for split formats.
fn parse_output(stdout: &str) -> Result<Resolved, String> {
    let mut urls = stdout
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("http"));
    let video = urls
        .next()
        .ok_or_else(|| "yt-dlp returned no stream URL.".to_string())?;
    let audio = urls.next();
    Ok(Resolved {
        video: video.to_string(),
        audio: audio.map(str::to_string),
        cast_variants: Vec::new(),
        live: false,
        at: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "https://manifest.googlevideo.com/api/manifest/hls_variant/abc/index.m3u8";

    #[test]
    fn picks_the_best_variant_within_the_ceiling() {
        let playlist = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=426x240
https://host/240/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000,RESOLUTION=3840x2160
https://host/2160/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000,RESOLUTION=1920x1080
https://host/1080/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000,RESOLUTION=1280x720
https://host/720/index.m3u8
";
        assert_eq!(
            pick_variant(MASTER, playlist, DEFAULT_MAX_HEIGHT)
                .map(|variant| variant.url)
                .as_deref(),
            Some("https://host/1080/index.m3u8")
        );
    }

    #[test]
    fn can_pick_above_the_auto_ceiling() {
        let playlist = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=9000,RESOLUTION=3840x2160
https://host/2160/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000,RESOLUTION=1920x1080
https://host/1080/index.m3u8
";
        assert_eq!(
            pick_variant(MASTER, playlist, 2160)
                .map(|variant| variant.url)
                .as_deref(),
            Some("https://host/2160/index.m3u8")
        );
    }

    #[test]
    fn honors_a_lower_quality_ceiling() {
        let playlist = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=5000,RESOLUTION=1920x1080
https://host/1080/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000,RESOLUTION=1280x720
https://host/720/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=426x240
https://host/240/index.m3u8
";
        assert_eq!(
            pick_variant(MASTER, playlist, 720)
                .map(|variant| variant.url)
                .as_deref(),
            Some("https://host/720/index.m3u8")
        );
        assert_eq!(
            pick_variant(MASTER, playlist, 360)
                .map(|variant| variant.url)
                .as_deref(),
            Some("https://host/240/index.m3u8")
        );
    }

    #[test]
    fn resolves_relative_variant_urls() {
        let playlist = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=3000,RESOLUTION=1280x720
720/index.m3u8
";
        assert_eq!(
            pick_variant(MASTER, playlist, DEFAULT_MAX_HEIGHT)
                .map(|variant| variant.url)
                .as_deref(),
            Some("https://manifest.googlevideo.com/api/manifest/hls_variant/abc/720/index.m3u8")
        );
    }

    #[test]
    fn no_variants_means_no_preference() {
        assert!(pick_variant(MASTER, "#EXTM3U\n", DEFAULT_MAX_HEIGHT).is_none());
    }

    /// A master shaped like YouTube's: video-only variants plus two audio
    /// renditions and subtitle groups, with commas inside the URLs.
    const WITH_AUDIO: &str = "\
#EXTM3U
#EXT-X-MEDIA:URI=\"https://host/aud/233/index.m3u8?sig=a,b\",TYPE=AUDIO,GROUP-ID=\"233\",DEFAULT=YES,AUTOSELECT=YES
#EXT-X-MEDIA:URI=\"https://host/aud/234/index.m3u8?sig=c,d\",TYPE=AUDIO,GROUP-ID=\"234\",DEFAULT=YES,AUTOSELECT=YES
#EXT-X-MEDIA:URI=\"https://host/subs/en.m3u8\",TYPE=SUBTITLES,GROUP-ID=\"vtt\",DEFAULT=NO
#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720,AUDIO=\"234\"
https://host/720/index.m3u8?sig=e,f
#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,AUDIO=\"233\"
https://host/1080/index.m3u8
";

    #[test]
    fn picks_audio_from_the_variants_own_group() {
        let variant = pick_variant(MASTER, WITH_AUDIO, DEFAULT_MAX_HEIGHT).expect("a variant");
        assert_eq!(variant.url, "https://host/1080/index.m3u8");
        assert_eq!(
            pick_audio(MASTER, WITH_AUDIO, variant.audio_group.as_deref()).as_deref(),
            Some("https://host/aud/233/index.m3u8?sig=a,b"),
            "the 1080p variant pairs with audio group 233"
        );
    }

    #[test]
    fn audio_falls_back_to_the_default_rendition() {
        assert_eq!(
            pick_audio(MASTER, WITH_AUDIO, Some("999")).as_deref(),
            Some("https://host/aud/233/index.m3u8?sig=a,b")
        );
        assert!(pick_audio(MASTER, "#EXTM3U\n", None).is_none());
    }

    #[test]
    fn split_streams_yield_video_and_audio() {
        let resolved = parse_output("https://video.example/a\nhttps://audio.example/b\n").unwrap();
        assert_eq!(resolved.video, "https://video.example/a");
        assert_eq!(resolved.audio.as_deref(), Some("https://audio.example/b"));
    }

    #[test]
    fn progressive_streams_yield_video_only() {
        let resolved = parse_output("https://video.example/combined\n").unwrap();
        assert_eq!(resolved.video, "https://video.example/combined");
        assert!(resolved.audio.is_none());
    }

    #[test]
    fn empty_output_is_an_error() {
        assert!(parse_output("\n\n").is_err());
    }

    #[test]
    fn extracts_visitor_data_from_the_watch_page_config() {
        let html = r#"<script>ytcfg.set({"VISITOR_DATA":"unused","visitorData":"CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJGKvAgqsAkN0NEJDQVVTa0FFQkRCNlBEQ1VkX0JG"});</script>"#;
        assert_eq!(
            parse_visitor_data(html).as_deref(),
            Some("CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJGKvAgqsAkN0NEJDQVVTa0FFQkRCNlBEQ1VkX0JG")
        );
        assert!(parse_visitor_data("<html></html>").is_none());
    }

    const INNERTUBE_FIXTURE: &str = include_str!("../tests/fixtures/innertube-player.json");
    const HLS_FIXTURE: &str = include_str!("../tests/fixtures/hls-master.m3u8");

    #[test]
    fn innertube_response_parses_into_the_stream_shape() {
        let value: serde_json::Value = serde_json::from_str(INNERTUBE_FIXTURE).unwrap();
        let master = parse_innertube_manifest(&value).expect("playable manifest");
        assert_eq!(master, "https://fixture.invalid/master.m3u8");

        let resolved = resolved_from_playlist(&master, HLS_FIXTURE, 720);
        assert_eq!(resolved.video, "https://fixture.invalid/video/720/index.m3u8");
        assert_eq!(
            resolved.audio.as_deref(),
            Some("https://fixture.invalid/audio/234/index.m3u8")
        );
    }

    #[test]
    fn without_h264_to_offer_a_cast_device_gets_the_picked_variant() {
        let resolved = resolved_from_playlist(MASTER, HLS_FIXTURE, 1080);

        assert_eq!(
            resolved.cast_variants,
            [unlistd_cast::hls::Variant {
                attributes: "BANDWIDTH=4688074,RESOLUTION=1920x1080,AUDIO=\"234\"".to_owned(),
                url: "https://fixture.invalid/video/1080/index.m3u8".to_owned(),
            }]
        );
    }

    /// The addresses of the variants offered to a cast device.
    fn cast_urls(resolved: &Resolved) -> Vec<&str> {
        resolved.cast_variants.iter().map(|variant| variant.url.as_str()).collect()
    }

    #[test]
    fn a_cast_device_is_offered_the_h264_that_shares_the_sound_best_first() {
        let resolved = resolved_from_playlist(MASTER, CODECS_FIXTURE, DEFAULT_MAX_HEIGHT);

        // 144p goes with the other sound, and VP9 and HDR are left out.
        assert_eq!(
            cast_urls(&resolved),
            [
                "https://fixture.invalid/video/avc1-1080p60/index.m3u8",
                "https://fixture.invalid/video/avc1-720p60/index.m3u8",
                "https://fixture.invalid/video/avc1-480p30/index.m3u8",
            ]
        );
    }

    #[test]
    fn a_cast_device_is_offered_nothing_above_the_quality_set() {
        let resolved = resolved_from_playlist(MASTER, CODECS_FIXTURE, 720);

        assert_eq!(cast_urls(&resolved)[0], "https://fixture.invalid/video/avc1-720p60/index.m3u8");
    }

    #[test]
    fn a_cast_device_is_offered_h264_when_the_computer_plays_vp9() {
        let resolved = resolved_from_playlist(MASTER, CODECS_FIXTURE, 2160);

        assert_eq!(resolved.video, "https://fixture.invalid/video/vp09-2160p60/index.m3u8");
        assert_eq!(cast_urls(&resolved)[0], "https://fixture.invalid/video/avc1-1080p60/index.m3u8");
    }

    /// What a Cast device that decodes H.264 to 1080p30 or 720p60, as the
    /// first two Chromecasts do, plays of what it is offered: the first
    /// variant within that many pixels a second.
    fn first_chromecasts_choice(resolved: &Resolved) -> Option<&str> {
        let fits = |attributes: &str| {
            let (width, height) = unquoted(attributes, "RESOLUTION")
                .and_then(|resolution| resolution.split_once('x'))
                .map(|(width, height)| (width.parse::<f64>().unwrap(), height.parse::<f64>().unwrap()))
                .unwrap();
            let rate = unquoted(attributes, "FRAME-RATE").map_or(30.0, |rate| rate.parse::<f64>().unwrap());
            width * height * rate <= 1920.0 * 1080.0 * 30.0
        };
        resolved
            .cast_variants
            .iter()
            .find(|variant| fits(&variant.attributes))
            .map(|variant| variant.url.as_str())
    }

    #[test]
    fn a_cast_device_limited_to_1080p30_finds_a_variant_it_plays() {
        let ae7 = resolved_from_playlist(MASTER, AE7, DEFAULT_MAX_HEIGHT);
        let codecs = resolved_from_playlist(MASTER, CODECS_FIXTURE, DEFAULT_MAX_HEIGHT);

        assert_eq!(ae7.video, "https://host/avc1-1080p60/index.m3u8");
        assert_eq!(first_chromecasts_choice(&ae7), Some("https://host/avc1-1080p30/index.m3u8"));
        assert_eq!(
            first_chromecasts_choice(&codecs),
            Some("https://fixture.invalid/video/avc1-720p60/index.m3u8")
        );
    }

    #[test]
    fn hls_fixture_keeps_quality_and_audio_groups_together() {
        let cases = [
            (720, "https://fixture.invalid/video/720/index.m3u8", "234"),
            (1080, "https://fixture.invalid/video/1080/index.m3u8", "234"),
            (1440, "https://fixture.invalid/video/1440/index.m3u8", "234"),
            (2160, "https://fixture.invalid/video/2160/index.m3u8", "233"),
        ];
        for (height, video, audio_group) in cases {
            let resolved = resolved_from_playlist(MASTER, HLS_FIXTURE, height);
            assert_eq!(resolved.video, video, "selected {height}p video");
            let expected_audio = format!("https://fixture.invalid/audio/{audio_group}/index.m3u8");
            assert_eq!(
                resolved.audio.as_deref(),
                Some(expected_audio.as_str()),
                "selected audio for {height}p"
            );
        }
    }

    /// A 4K 60 fps HDR video's master as YouTube lists it: H.264 to 1080p60,
    /// VP9 to 2160p60, and the same VP9 heights again as `VIDEO-RANGE=PQ`.
    const CODECS_FIXTURE: &str = include_str!("../tests/fixtures/hls-master-codecs.m3u8");

    /// The same playlist with its variants listed last to first. YouTube
    /// lists H.264 before VP9 and SDR before PQ, so the first variant at the
    /// tallest height happens to be the right one. The choice must not rest
    /// on that.
    fn listed_backwards(playlist: &str) -> String {
        let mut head = Vec::new();
        let mut variants = Vec::new();
        let mut lines = playlist.lines();
        while let Some(line) = lines.next() {
            if line.starts_with("#EXT-X-STREAM-INF") {
                variants.push([line, lines.next().expect("a URL after each variant")]);
            } else {
                head.push(line);
            }
        }
        variants.reverse();
        head.into_iter()
            .chain(variants.into_iter().flatten())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `playlist` picks `expected` under `cap`, whichever way it is listed.
    fn assert_picks(playlist: &str, cap: u32, expected: &str) {
        for (order, playlist) in [
            ("as listed", playlist.to_string()),
            ("listed backwards", listed_backwards(playlist)),
        ] {
            assert_eq!(
                pick_variant(MASTER, &playlist, cap)
                    .map(|variant| variant.url)
                    .as_deref(),
                Some(expected),
                "cap {cap}, {order}"
            );
        }
    }

    /// The four variants of AE7, in YouTube's attribute syntax.
    const AE7: &str = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=6321284,CODECS="avc1.64002A,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/avc1-1080p60/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=7689974,CODECS="vp09.00.41.08,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-1080p60/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4688074,CODECS="avc1.640028,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=30,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/avc1-1080p30/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=32574395,CODECS="vp09.02.51.10.01.09.16.09.00,mp4a.40.2",RESOLUTION=3840x2160,FRAME-RATE=60,VIDEO-RANGE=PQ,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-pq-2160p60/index.m3u8
"#;

    #[test]
    fn the_default_cap_picks_1080p60_h264() {
        assert_picks(
            CODECS_FIXTURE,
            DEFAULT_MAX_HEIGHT,
            "https://fixture.invalid/video/avc1-1080p60/index.m3u8",
        );
        assert_picks(AE7, DEFAULT_MAX_HEIGHT, "https://host/avc1-1080p60/index.m3u8");
        // The only taller variant is HDR, so a higher cap changes nothing.
        assert_picks(AE7, 2160, "https://host/avc1-1080p60/index.m3u8");
    }

    #[test]
    fn hdr_is_never_picked_while_an_sdr_variant_fits() {
        // At 144p and 480p the PQ variant is the only one at 60 fps, and at
        // every height it is listed too.
        let cases = [
            (144, "https://fixture.invalid/video/avc1-144p30/index.m3u8"),
            (480, "https://fixture.invalid/video/avc1-480p30/index.m3u8"),
            (720, "https://fixture.invalid/video/avc1-720p60/index.m3u8"),
        ];
        for (cap, expected) in cases {
            assert_picks(CODECS_FIXTURE, cap, expected);
        }
    }

    #[test]
    fn above_1080p_the_sdr_vp9_variant_is_picked() {
        assert_picks(
            CODECS_FIXTURE,
            1440,
            "https://fixture.invalid/video/vp09-1440p60/index.m3u8",
        );
        assert_picks(
            CODECS_FIXTURE,
            2160,
            "https://fixture.invalid/video/vp09-2160p60/index.m3u8",
        );
    }

    #[test]
    fn hdr_is_picked_only_when_no_sdr_variant_fits() {
        let playlist = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=14408466,CODECS="vp09.00.50.08,mp4a.40.2",RESOLUTION=2560x1440,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-1440p60/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4896993,CODECS="vp09.02.40.10.01.09.16.09.00,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=60,VIDEO-RANGE=PQ,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-pq-720p60/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=8047925,CODECS="vp09.02.41.10.01.09.16.09.00,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=60,VIDEO-RANGE=PQ,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-pq-1080p60/index.m3u8
"#;
        assert_picks(playlist, 1080, "https://host/vp09-pq-1080p60/index.m3u8");
        assert_picks(playlist, 1440, "https://host/vp09-1440p60/index.m3u8");
    }

    /// A 25 fps video's variants as YouTube lists them: one frame rate at
    /// every height, both codecs to 1080p, VP9 alone above.
    const NO_60_FPS: &str = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=1248435,CODECS="avc1.4D401F,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=25,VIDEO-RANGE=SDR,YT-EXT-ABSOLUTE-LOUDNESS=-13.010,AUDIO="234",SUBTITLES="vtt",CLOSED-CAPTIONS=NONE
https://host/avc1-720p25/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4688074,CODECS="avc1.640028,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=25,VIDEO-RANGE=SDR,YT-EXT-ABSOLUTE-LOUDNESS=-13.010,AUDIO="234",SUBTITLES="vtt",CLOSED-CAPTIONS=NONE
https://host/avc1-1080p25/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1048474,CODECS="vp09.00.31.08,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=25,VIDEO-RANGE=SDR,YT-EXT-ABSOLUTE-LOUDNESS=-13.010,AUDIO="234",SUBTITLES="vtt",CLOSED-CAPTIONS=NONE
https://host/vp09-720p25/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1763840,CODECS="vp09.00.40.08,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=25,VIDEO-RANGE=SDR,YT-EXT-ABSOLUTE-LOUDNESS=-13.010,AUDIO="234",SUBTITLES="vtt",CLOSED-CAPTIONS=NONE
https://host/vp09-1080p25/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9564454,CODECS="vp09.00.50.08,mp4a.40.2",RESOLUTION=2560x1440,FRAME-RATE=25,VIDEO-RANGE=SDR,YT-EXT-ABSOLUTE-LOUDNESS=-13.010,AUDIO="234",SUBTITLES="vtt",CLOSED-CAPTIONS=NONE
https://host/vp09-1440p25/index.m3u8
"#;

    #[test]
    fn a_video_without_60_fps_gets_its_tallest_variant() {
        assert_picks(NO_60_FPS, 720, "https://host/avc1-720p25/index.m3u8");
        assert_picks(NO_60_FPS, DEFAULT_MAX_HEIGHT, "https://host/avc1-1080p25/index.m3u8");
        assert_picks(NO_60_FPS, 2160, "https://host/vp09-1440p25/index.m3u8");
    }

    #[test]
    fn height_counts_before_frame_rate_and_frame_rate_before_codec() {
        let playlist = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=3817207,CODECS="avc1.4D4020,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/avc1-720p60/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4688074,CODECS="avc1.640028,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=30,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/avc1-1080p30/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=7689974,CODECS="vp09.00.41.08,mp4a.40.2",RESOLUTION=2560x1440,FRAME-RATE=30,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-1440p30/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=14408466,CODECS="vp09.00.50.08,mp4a.40.2",RESOLUTION=2560x1440,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/vp09-1440p60/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9564454,CODECS="avc1.640032,mp4a.40.2",RESOLUTION=2560x1440,FRAME-RATE=30,VIDEO-RANGE=SDR,AUDIO="234",CLOSED-CAPTIONS=NONE
https://host/avc1-1440p30/index.m3u8
"#;
        // 1080p30 is taller than 720p60.
        assert_picks(playlist, DEFAULT_MAX_HEIGHT, "https://host/avc1-1080p30/index.m3u8");
        // At 1440p the 60 fps variant is VP9 and an H.264 one exists at 30.
        assert_picks(playlist, 1440, "https://host/vp09-1440p60/index.m3u8");
    }

    #[test]
    fn audio_follows_the_variant_picked_from_the_codec_fixture() {
        // 144p pairs with audio group 233, every taller variant with 234.
        let cases = [
            (144, "https://fixture.invalid/video/avc1-144p30/index.m3u8", "233"),
            (1080, "https://fixture.invalid/video/avc1-1080p60/index.m3u8", "234"),
        ];
        for (cap, video, audio_group) in cases {
            let resolved = resolved_from_playlist(MASTER, &listed_backwards(CODECS_FIXTURE), cap);
            assert_eq!(resolved.video, video, "selected {cap}p video");
            let expected_audio = format!("https://fixture.invalid/audio/{audio_group}/index.m3u8");
            assert_eq!(
                resolved.audio.as_deref(),
                Some(expected_audio.as_str()),
                "selected audio for {cap}p"
            );
        }
    }

    #[test]
    fn nothing_under_the_cap_leaves_the_master_to_mpv() {
        let resolved = resolved_from_playlist(MASTER, CODECS_FIXTURE, 100);
        assert_eq!(resolved.video, MASTER);
        assert!(resolved.audio.is_none());
    }

    #[test]
    fn refused_innertube_response_falls_back_to_a_ytdlp_manifest() {
        let refused = json!({
            "playabilityStatus": {"status": "UNPLAYABLE"},
            "streamingData": {"hlsManifestUrl": "https://fixture.invalid/refused.m3u8"}
        });
        assert!(parse_innertube_manifest(&refused).is_none());

        // This is the shape yt-dlp hands to the resolver after InnerTube refuses:
        // a master playlist which must still honour the chosen ceiling.
        let resolved = resolved_from_playlist(MASTER, HLS_FIXTURE, 720);
        assert_eq!(resolved.video, "https://fixture.invalid/video/720/index.m3u8");
        assert_eq!(
            resolved.audio.as_deref(),
            Some("https://fixture.invalid/audio/234/index.m3u8")
        );
    }

    #[test]
    fn empty_or_missing_manifest_also_falls_back() {
        let empty = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {"hlsManifestUrl": ""}
        });
        assert!(parse_innertube_manifest(&empty).is_none());
        assert!(parse_innertube_manifest(&json!({"playabilityStatus": {"status": "OK"}})).is_none());
    }

    /// Captured from the visionOS player on 2026-11-29 and cut down to what is
    /// read: a stream that is on air, the recording of one that ended, and one
    /// that is scheduled.
    const LIVE_FIXTURE: &str = include_str!("../tests/fixtures/innertube-player-live.json");
    const WAS_LIVE_FIXTURE: &str = include_str!("../tests/fixtures/innertube-player-was-live.json");
    const UPCOMING_FIXTURE: &str = include_str!("../tests/fixtures/innertube-player-upcoming.json");

    fn player_fixture(text: &str) -> PlayerAnswer {
        parse_player(&serde_json::from_str(text).unwrap())
    }

    /// History, saved and queue cards cannot say a video is live, so the
    /// player response has to. `isLiveContent` is no help: it stays true on
    /// the recording and is already true before the stream starts.
    #[test]
    fn only_a_stream_that_is_on_air_resolves_as_live() {
        let live = player_fixture(LIVE_FIXTURE);
        assert!(live.live && !live.upcoming);
        assert_eq!(live.manifest.as_deref(), Some("https://fixture.invalid/live/master.m3u8"));

        let recording = player_fixture(WAS_LIVE_FIXTURE);
        assert!(!recording.live && !recording.upcoming);
        assert_eq!(recording.manifest.as_deref(), Some("https://fixture.invalid/was-live/master.m3u8"));

        let ordinary = player_fixture(INNERTUBE_FIXTURE);
        assert!(!ordinary.live && !ordinary.upcoming);
        assert_eq!(ordinary.manifest.as_deref(), Some("https://fixture.invalid/master.m3u8"));
    }

    #[test]
    fn a_stream_that_has_not_started_is_upcoming_and_has_nothing_to_play() {
        let upcoming = player_fixture(UPCOMING_FIXTURE);
        assert!(upcoming.upcoming && !upcoming.live);
        assert_eq!(upcoming.manifest, None);
    }

    fn play_of_a_live_video() -> Options {
        Options {
            intent: Intent::Play,
            known_live: true,
            streamlink: true,
            ..Options::from(1080)
        }
    }

    /// A height alone asks for nothing Streamlink could be started for.
    #[test]
    fn a_bare_height_is_a_prefetch_of_a_video_nothing_is_known_about() {
        let options = Options::from(720);
        assert_eq!(options.max_height, 720);
        assert_eq!(options.intent, Intent::Prefetch);
        assert!(!options.known_live && !options.streamlink);
    }

    #[test]
    fn streamlink_runs_only_for_a_play_of_a_known_live_video_with_the_setting_on() {
        let found = || Some(PathBuf::from("C:/tools/streamlink.exe"));
        assert_eq!(
            streamlink_program(&play_of_a_live_video(), found),
            Some(PathBuf::from("C:/tools/streamlink.exe"))
        );
        // Not installed.
        assert_eq!(streamlink_program(&play_of_a_live_video(), || None), None);

        let refused = [
            Options { intent: Intent::Prefetch, ..play_of_a_live_video() },
            Options { known_live: false, ..play_of_a_live_video() },
            Options { streamlink: false, ..play_of_a_live_video() },
        ];
        for options in refused {
            // It is not even looked for: the search reads every folder on PATH.
            let looked = std::cell::Cell::new(false);
            let program = streamlink_program(&options, || {
                looked.set(true);
                found()
            });
            assert_eq!(program, None, "{options:?}");
            assert!(!looked.get(), "{options:?}");
        }
    }

    /// The user's own Streamlink configuration can hold cookies and headers,
    /// and none of them may reach YouTube from here.
    #[test]
    fn streamlink_is_told_to_read_no_configuration_and_given_no_cookie_or_header() {
        let args = streamlink_args("dQw4w9WgXcQ", 720).expect("a valid id");
        assert_eq!(
            args,
            [
                "--no-config",
                "--stream-url",
                "--stream-sorting-excludes=>720p",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "best",
            ]
        );
        // Streamlink's options for both start with `--http-`.
        assert!(!args.iter().any(|arg| arg.starts_with("--http-")), "{args:?}");
    }

    /// Ids also come from the sync file and library imports, and this one ends
    /// up on a command line.
    #[test]
    fn streamlink_is_given_no_url_for_something_that_is_not_a_video_id() {
        assert_eq!(streamlink_args("--player=calc", 720), None);
        assert_eq!(streamlink_args("dQw4w9WgXcQ&x=1", 720), None);
        assert_eq!(streamlink_args("", 720), None);
    }

    #[test]
    fn only_a_single_https_line_from_streamlink_is_a_stream_url() {
        assert_eq!(
            streamlink_output("https://fixture.invalid/live.m3u8\r\n").as_deref(),
            Some("https://fixture.invalid/live.m3u8")
        );
        assert_eq!(streamlink_output(""), None);
        assert_eq!(streamlink_output("\r\n\r\n"), None);
        assert_eq!(streamlink_output("http://fixture.invalid/live.m3u8\n"), None);
        assert_eq!(streamlink_output("error: No playable streams found on this URL\n"), None);
        assert_eq!(streamlink_output("C:\\Windows\\System32\\calc.exe\n"), None);
        // More than the one line asked for is not an answer to `--stream-url`.
        assert_eq!(
            streamlink_output("https://fixture.invalid/a.m3u8\nhttps://fixture.invalid/b.m3u8\n"),
            None
        );
    }

    /// A stand-in for Streamlink: a batch file holding `body`, in a folder of
    /// its own.
    #[cfg(windows)]
    fn streamlink_stub(name: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unlistd-stream-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("streamlink.cmd");
        std::fs::write(&stub, body).unwrap();
        stub
    }

    #[cfg(windows)]
    fn remove_stub(stub: &Path) {
        let _ = std::fs::remove_dir_all(stub.parent().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn the_url_a_streamlink_prints_is_used() {
        let stub = streamlink_stub("prints", "@echo https://fixture.invalid/live.m3u8\r\n");
        let url = streamlink_url(&stub, "dQw4w9WgXcQ", 1080, Duration::from_secs(20));
        remove_stub(&stub);
        assert_eq!(url.as_deref(), Some("https://fixture.invalid/live.m3u8"));
    }

    /// Each of these leaves the caller with nothing, and the caller then
    /// resolves the built-in way.
    #[cfg(windows)]
    #[test]
    fn a_streamlink_that_fails_or_prints_no_url_gives_nothing() {
        let cases = [
            // The URL is printed, but the exit says it failed.
            ("fails", "@echo https://fixture.invalid/live.m3u8\r\n@exit 1\r\n"),
            ("silent", "@exit 0\r\n"),
            ("other", "@echo error: No playable streams found on this URL\r\n"),
        ];
        for (name, body) in cases {
            let stub = streamlink_stub(name, body);
            let url = streamlink_url(&stub, "dQw4w9WgXcQ", 1080, Duration::from_secs(20));
            remove_stub(&stub);
            assert_eq!(url, None, "{name}");
        }
        // No such program.
        let missing = std::env::temp_dir().join(format!("unlistd-stream-missing-{}", uuid::Uuid::new_v4()));
        assert_eq!(
            streamlink_url(&missing.join("streamlink.exe"), "dQw4w9WgXcQ", 1080, Duration::from_secs(20)),
            None
        );
    }

    /// `ping` is started by the batch file and keeps its output pipe open, the
    /// way the Python behind `streamlink.exe` would. The answer comes back only
    /// once nothing holds that pipe, so coming back well inside ping's thirty
    /// seconds shows the limit ended ping too.
    #[cfg(windows)]
    #[test]
    fn a_streamlink_that_hangs_is_ended_at_the_limit_with_everything_it_started() {
        let stub = streamlink_stub("hangs", "@ping -n 30 127.0.0.1 >NUL\r\n");
        let started = Instant::now();
        let url = streamlink_url(&stub, "dQw4w9WgXcQ", 1080, Duration::from_millis(500));
        let took = started.elapsed();
        remove_stub(&stub);
        assert_eq!(url, None);
        assert!(took >= Duration::from_millis(500), "it was given its limit: {took:?}");
        assert!(took < Duration::from_secs(15), "it was ended at the limit: {took:?}");
    }

    #[test]
    #[ignore = "needs network, yt-dlp, and a working mpv"]
    fn forced_innertube_failure_plays_through_the_ytdlp_fallback() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let resolved = runtime
            .block_on(resolve_with("dQw4w9WgXcQ", Options::from(720), true))
            .expect("yt-dlp fallback resolution");
        assert!(resolved.video.starts_with("http"));
        assert!(resolved.audio.is_some(), "the fallback keeps the audio track");

        let higher = runtime
            .block_on(resolve_with("dQw4w9WgXcQ", Options::from(1440), true))
            .expect("yt-dlp fallback at 1440p");
        assert_ne!(
            higher.video, resolved.video,
            "the fallback honours the quality-selected variant"
        );
        assert!(higher.audio.is_some(), "the higher variant keeps its audio");

        let mut player = crate::player::Player::new(0, crate::player::executable(""));
        player
            .begin("dQw4w9WgXcQ", "fallback test", "", "", 0)
            .expect("external mpv starts");
        player.load(
            &resolved.video,
            resolved.audio.as_deref(),
            "dQw4w9WgXcQ",
            0.0,
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !player.snapshot().started {
            std::thread::sleep(Duration::from_millis(100));
        }
        let snapshot = player.snapshot();
        player.quit();
        assert!(
            snapshot.started && snapshot.duration > 0.0,
            "fallback stream reached playback: {snapshot:?}"
        );
    }

    #[test]
    fn cache_respects_claims_and_returns_values() {
        let streams = Streams::default();
        assert!(streams.claim("abc", 1080));
        assert!(!streams.claim("abc", 1080), "a claimed video stays claimed");
        assert!(streams.get("abc", 1080).is_none());

        streams.store(
            "abc",
            1080,
            Resolved {
                video: "https://v".into(),
                audio: None,
                cast_variants: Vec::new(),
                live: false,
                at: Instant::now(),
            },
        );
        assert_eq!(
            streams.get("abc", 1080).map(|r| r.video),
            Some("https://v".to_string())
        );
        assert!(
            streams.get("abc", 720).is_none(),
            "a different quality is resolved separately"
        );
        assert!(
            !streams.claim("abc", 1080),
            "a cached video is not claimed again"
        );
    }

    /// A yt-dlp configuration file can add cookies or a proxy to every call it
    /// makes, so no call reads one.
    #[test]
    fn every_ytdlp_call_ignores_the_users_configuration() {
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let command = ytdlp_command(None, &["--no-playlist", "-g"], url);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["--ignore-config", "--no-playlist", "-g", url]);
    }

    /// The signed lookup hands yt-dlp the copy of the session and still keeps
    /// it away from the user's own configuration.
    #[test]
    fn a_signed_ytdlp_call_names_the_cookie_copy_and_still_ignores_the_configuration() {
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let command = ytdlp_command(Some(Path::new("session/helper.txt")), &["-g"], url);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["--ignore-config", "--cookies", "session/helper.txt", "-g", url]);
    }

    #[test]
    fn a_refusal_that_asks_to_confirm_you_are_not_a_bot_is_the_bot_check() {
        let refused = |reason: &str| {
            parse_player(&json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": reason } }))
        };
        // YouTube writes the apostrophe curly; yt-dlp may print it straight.
        assert!(refused("Sign in to confirm you\u{2019}re not a bot").bot_check);
        assert!(refused("Sign in to confirm you're not a bot").bot_check);
        assert!(refused("Sign in to confirm you\u{2019}re not a bot").manifest.is_none());
    }

    #[test]
    fn a_video_that_asks_for_a_sign_in_for_its_age_limit_is_not_the_bot_check() {
        let answer =
            parse_player(&json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "Sign in to confirm your age" } }));
        assert!(!answer.bot_check);
    }

    #[test]
    fn a_playable_video_is_not_the_bot_check_whatever_its_text_says() {
        let answer = parse_player(&json!({ "playabilityStatus": { "status": "OK", "reason": "not a bot" } }));
        assert!(!answer.bot_check);
    }

    #[test]
    fn a_helpers_refusal_is_the_bot_check_only_when_it_says_so() {
        let said = "Could not resolve this video: ERROR: [youtube] xn6J5BmQHcM: Sign in to confirm you\u{2019}re not a bot. Use --cookies";
        assert_eq!(no_stream(said.to_string()), NoStream::BotCheck);
        let other = "Could not resolve this video: ERROR: [youtube] abc: Video unavailable";
        assert_eq!(no_stream(other.to_string()), NoStream::Failed(other.to_string()));
    }

    #[test]
    fn copies_of_the_session_left_by_an_earlier_run_are_deleted_and_nothing_else_is() {
        let folder = std::env::temp_dir().join(format!("unlistd-stream-copies-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let left = folder.join(session_copy_name());
        for file in [left.clone(), folder.join("cookies.txt"), folder.join("session.json")] {
            std::fs::write(file, "x").unwrap();
        }
        forget_session_copies(&folder);
        assert!(!left.exists());
        assert!(folder.join("cookies.txt").exists() && folder.join("session.json").exists());
        // A folder that is not there is nothing to do.
        forget_session_copies(&folder.join("missing"));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A lookup that is dropped before it runs, as when the app closes at
    /// once, still deletes the copy it was handed.
    #[test]
    fn a_signed_lookup_dropped_before_it_runs_deletes_the_copy() {
        let path = std::env::temp_dir().join(format!("unlistd-stream-unpolled-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&path, "cookies").unwrap();
        let lookup = resolve_signed("dQw4w9WgXcQ", 720, false, CookieCopy::new(path.clone()));
        assert!(path.exists());
        drop(lookup);
        assert!(!path.exists());
    }

    /// yt-dlp's text after a refused signed lookup says to pass cookies;
    /// they were passed, so the user reads something they can act on.
    #[test]
    fn a_signed_lookup_refused_with_the_bot_check_says_so_plainly() {
        let said = "ERROR: [youtube] abc: Sign in to confirm you\u{2019}re not a bot. Use --cookies";
        assert_eq!(signed_failure(said.to_string()), NoStream::Failed(SIGNED_BOT_CHECK.to_string()));
        let other = "ERROR: [youtube] abc: Video unavailable";
        assert_eq!(signed_failure(other.to_string()), NoStream::Failed(other.to_string()));
    }

    #[test]
    fn the_copy_of_the_session_is_deleted_when_the_lookup_lets_go_of_it() {
        let path = std::env::temp_dir().join(format!("unlistd-stream-copy-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&path, "cookies").unwrap();
        drop(CookieCopy(path.clone()));
        assert!(!path.exists());
        // Letting go of one that is already gone is quiet.
        drop(CookieCopy(path));
    }
}
