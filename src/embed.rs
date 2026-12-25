//! In-process playback and rendering through libmpv.
//!
//! mpv is linked as a library instead of spawned as a child process, so video
//! can be drawn straight into the egui viewport: the render API writes frames
//! into an OpenGL FBO, and an `egui_glow` paint callback composites that FBO in
//! the watch view. Same code on macOS and Windows; only the libmpv linking in
//! `build.rs` differs. Audio, HLS handling and subtitle rendering all stay with
//! mpv, which is why this reuses the same stream URLs the IPC player did.

use eframe::egui;
use eframe::glow::{self, HasContext};
use egui_glow::CallbackFn;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// --------------------------------------------------------------------- FFI

type Handle = *mut c_void;
type RenderCtx = *mut c_void;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
    reply_userdata: u64,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

#[repr(C)]
struct MpvOpenglInitParams {
    get_proc_address: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct MpvOpenglFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
struct MpvRenderParam {
    type_: c_int,
    data: *mut c_void,
}

const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_DOUBLE: c_int = 5;

const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_COMMAND_REPLY: c_int = 5;
const MPV_EVENT_GET_PROPERTY_REPLY: c_int = 3;
const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
/// What `mpv_wait_event` returns when its wait ran out with nothing to report.
const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

const RENDER_PARAM_INVALID: c_int = 0;
const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const RENDER_PARAM_OPENGL_FBO: c_int = 3;
const RENDER_PARAM_FLIP_Y: c_int = 4;
const RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;

extern "C" {
    fn mpv_create() -> Handle;
    fn mpv_initialize(ctx: Handle) -> c_int;
    fn mpv_set_option_string(ctx: Handle, name: *const c_char, value: *const c_char) -> c_int;
    fn mpv_command_async(ctx: Handle, reply_userdata: u64, args: *mut *const c_char) -> c_int;
    fn mpv_observe_property(
        ctx: Handle,
        reply_userdata: u64,
        name: *const c_char,
        format: c_int,
    ) -> c_int;
    fn mpv_wait_event(ctx: Handle, timeout: f64) -> *mut MpvEvent;
    fn mpv_get_property_async(
        ctx: Handle,
        reply_userdata: u64,
        name: *const c_char,
        format: c_int,
    ) -> c_int;

    fn mpv_render_context_create(
        res: *mut RenderCtx,
        mpv: Handle,
        params: *mut MpvRenderParam,
    ) -> c_int;
    fn mpv_render_context_update(ctx: RenderCtx) -> u64;
    fn mpv_render_context_render(ctx: RenderCtx, params: *mut MpvRenderParam) -> c_int;
    fn mpv_render_context_set_update_callback(
        ctx: RenderCtx,
        callback: Option<unsafe extern "C" fn(*mut c_void)>,
        data: *mut c_void,
    );
}

// ---------------------------------------------------------------- GL loader

#[cfg(target_os = "macos")]
mod loader {
    use std::ffi::{c_char, c_void};
    use std::sync::OnceLock;

    const RTLD_LAZY: i32 = 1;

    extern "C" {
        fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    pub unsafe fn load(name: *const c_char) -> *mut c_void {
        static HANDLE: OnceLock<usize> = OnceLock::new();
        let handle = *HANDLE.get_or_init(|| unsafe {
            dlopen(
                c"/System/Library/Frameworks/OpenGL.framework/OpenGL".as_ptr(),
                RTLD_LAZY,
            ) as usize
        }) as *mut c_void;
        if handle.is_null() {
            return std::ptr::null_mut();
        }
        unsafe { dlsym(handle, name) }
    }
}

#[cfg(target_os = "windows")]
mod loader {
    use std::ffi::{c_char, c_void};

    #[link(name = "opengl32")]
    extern "system" {
        fn wglGetProcAddress(name: *const c_char) -> *mut c_void;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    pub unsafe fn load(name: *const c_char) -> *mut c_void {
        unsafe {
            let pointer = wglGetProcAddress(name);
            // wglGetProcAddress only covers extensions; the sentinel values
            // mean "not found" and core 1.1 entry points live in opengl32.
            if !pointer.is_null()
                && pointer as isize != -1
                && pointer as isize != 1
                && pointer as isize != 2
                && pointer as isize != 3
            {
                return pointer;
            }
            let module = GetModuleHandleA(c"opengl32.dll".as_ptr() as *const u8);
            if module.is_null() {
                return std::ptr::null_mut();
            }
            GetProcAddress(module, name)
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod loader {
    use std::ffi::{c_char, c_void};

    pub unsafe fn load(_name: *const c_char) -> *mut c_void {
        std::ptr::null_mut()
    }
}

unsafe extern "C" fn get_proc_address(
    _ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    unsafe { loader::load(name) }
}

// ------------------------------------------------------------------- types

#[derive(Clone, Copy, Debug, Default)]
pub struct Snapshot {
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    pub started: bool,
}

#[derive(Clone, Debug)]
pub struct NowPlaying {
    pub video_id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub duration_hint: i64,
}

/// The media mpv was last asked to play, kept so a stalled picture can be
/// reopened at the same spot instead of leaving a frozen frame on screen.
#[derive(Clone)]
struct Media {
    video: String,
    audio: Option<String>,
    video_id: String,
}

/// How long the clock may advance without a new video frame before the picture
/// counts as stuck, and how long to wait before reopening the stream again when
/// the first attempt did not help.
const STALL_AFTER: Duration = Duration::from_secs(5);
const STALL_COOLDOWN: Duration = Duration::from_secs(30);
/// Reopenings per loaded file. A stream that keeps stalling after each clean
/// restart is not coming back, and audio alone beats restarting forever.
const STALL_RETRIES: u32 = 3;
/// How often the stall detector samples: long enough that a playing picture
/// has both drawn and moved its clock in between.
const STALL_SAMPLE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug)]
struct PictureSample {
    /// Composites of the video quad, used to tell a picture the user can see
    /// from one that is scrolled out of view.
    paints: u64,
    /// Frames mpv actually handed over for rendering.
    frames: u64,
    position: f64,
    playing: bool,
}

/// Detects the failure mpv emits no event for: the audio track keeps playing
/// while the video demuxer stops delivering frames, which is what a failed HLS
/// segment looks like. Seeking does not recover from it -- ffmpeg has already
/// given up on the video stream -- so the file has to be reopened.
struct StallWatch {
    paints: u64,
    frames: u64,
    position: f64,
    since: Instant,
    recovered: Option<Instant>,
    attempts: u32,
}

impl StallWatch {
    fn new(now: Instant) -> Self {
        Self {
            paints: 0,
            frames: 0,
            position: 0.0,
            since: now,
            recovered: None,
            attempts: 0,
        }
    }

    /// True when the picture has stopped while playback continues, so the
    /// stream should be reopened.
    fn stalled(
        &mut self,
        now: Instant,
        sample: PictureSample,
        after: Duration,
        cooldown: Duration,
    ) -> bool {
        let visible = sample.paints != self.paints;
        self.paints = sample.paints;

        let fresh_frame = sample.frames != self.frames;
        let advancing = sample.position > self.position + 0.001;
        self.position = sample.position;

        if fresh_frame {
            self.frames = sample.frames;
            self.since = now;
            return false;
        }
        // A hidden picture, a paused player and a clock that is not moving are
        // all good reasons for no new frames, and none of them is a stall.
        if !visible || !sample.playing || !advancing {
            self.since = now;
            return false;
        }
        if now.saturating_duration_since(self.since) < after {
            return false;
        }
        if self
            .recovered
            .is_some_and(|at| now.saturating_duration_since(at) < cooldown)
        {
            self.since = now;
            return false;
        }
        if self.attempts >= STALL_RETRIES {
            self.since = now;
            return false;
        }
        self.attempts += 1;
        self.recovered = Some(now);
        self.since = now;
        true
    }
}

// ------------------------------------------------------------------- state

#[derive(Default)]
struct GlState {
    fbo: Option<glow::Framebuffer>,
    tex: Option<glow::Texture>,
    program: Option<glow::Program>,
    vao: Option<glow::VertexArray>,
    vbo: Option<glow::Buffer>,
    size: (i32, i32),
    size_uniform: Option<glow::UniformLocation>,
    radius_uniform: Option<glow::UniformLocation>,
    clip_pos_uniform: Option<glow::UniformLocation>,
    clip_size_uniform: Option<glow::UniformLocation>,
}

struct RenderState {
    ctx: RenderCtx,
    gl: GlState,
}

struct RenderUpdate {
    ctx: egui::Context,
    pending: AtomicBool,
    viewport: Mutex<egui::ViewportId>,
}

unsafe impl Send for RenderState {}
unsafe impl Sync for RenderState {}

#[derive(Default)]
struct StartupSeek {
    next_request: u64,
    pending: Option<PendingStartup>,
}

struct PendingStartup {
    request: u64,
    accepted: bool,
    loaded: bool,
    start: f64,
    target: Option<f64>,
    seek_dispatched: Option<Instant>,
}

impl StartupSeek {
    fn begin(&mut self, start: f64, preserve_target: bool) -> u64 {
        let target = if preserve_target {
            self.pending.take().and_then(|startup| startup.target)
        } else {
            None
        };
        self.next_request += 1;
        self.pending = Some(PendingStartup {
            request: self.next_request,
            accepted: false,
            loaded: false,
            start,
            target,
            seek_dispatched: None,
        });
        self.next_request
    }

    fn reply(&mut self, request: u64, succeeded: bool) {
        if let Some(startup) = self.pending.as_mut().filter(|startup| startup.request == request) {
            if succeeded {
                startup.accepted = true;
            } else {
                self.pending = None;
            }
        }
    }

    fn loaded(&mut self) {
        if let Some(startup) = self.pending.as_mut().filter(|startup| startup.accepted) {
            startup.loaded = true;
        }
    }

    fn restart(&mut self, now: Instant) -> Option<(u64, f64)> {
        let startup = self.pending.as_mut().filter(|startup| startup.loaded)?;
        if let Some(target) = startup.target.take() {
            // Keep automatic skipping suspended until this seek restarts too.
            startup.start = target;
            startup.seek_dispatched = Some(now);
            Some((startup.request, target))
        } else {
            self.pending = None;
            None
        }
    }

    /// A command reply only confirms queueing. A demuxer can drop the seek
    /// without emitting another playback restart, so the startup hold is bounded.
    fn expire_seek(&mut self, now: Instant) -> Option<PendingStartup> {
        let sent = self.pending.as_ref()?.seek_dispatched?;
        if now.saturating_duration_since(sent) >= Duration::from_secs(5) {
            self.pending.take()
        } else {
            None
        }
    }

}

struct Inner {
    mpv: Handle,
    render: Mutex<RenderState>,
    frame_ready: AtomicBool,
    snapshot: Mutex<Snapshot>,
    active_decoder: Mutex<Option<&'static str>>,
    fallback: Mutex<Option<(String, f64)>>,
    startup_seek: Mutex<StartupSeek>,
    error: Mutex<Option<String>>,
    render_update: Arc<RenderUpdate>,
    /// Debounce for the picture-stall detector, which mpv itself cannot report.
    paints: AtomicU64,
    frames: AtomicU64,
    /// Frame count when the current file was loaded; a file that never produced
    /// a picture has no frozen frame to recover from.
    frame_floor: AtomicU64,
    stall: Mutex<StallWatch>,
    /// A stalled picture's position, waiting for the app to fetch fresh stream
    /// addresses: the ones mpv has may be the very ones that stopped working.
    stalled_at: Mutex<Option<f64>>,
    media: Mutex<Option<Media>>,
    /// A load that arrived before the GL render context existed. mpv opens
    /// its video output the moment a file arrives, and without a render
    /// context that fails for good ("Video: no video" — audio keeps playing).
    /// The load waits here until the first paint creates the context, then
    /// `draw` flushes it.
    pending_load: Mutex<Option<(String, Option<String>, f64, bool)>>,
    preview: bool,
}

unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

impl Inner {
    fn command(&self, args: &[&str]) {
        self.queue_command(0, args);
    }

    fn queue_command(&self, request: u64, args: &[&str]) -> bool {
        let cstrings: Vec<CString> = args
            .iter()
            .filter_map(|a| CString::new(*a).ok())
            .collect();
        if cstrings.len() != args.len() {
            return false;
        }
        let mut pointers: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
        pointers.push(ptr::null());
        // SAFETY: mpv copies the arguments before returning. Queueing the
        // command avoids waiting for playback on the egui/render thread.
        let status = unsafe { mpv_command_async(self.mpv, request, pointers.as_mut_ptr()) };
        if status < 0 {
            if let Ok(mut error) = self.error.lock() {
                *error = Some("Could not queue a player command.".into());
            }
            self.render_update.ctx.request_repaint();
        }
        status >= 0
    }

    fn load_file(&self, video: &str, audio: Option<&str>, start: f64, preserve_seek: bool) {
        // The render context can only be created on the paint thread. mpv
        // initializes video output at load time, so a load issued before the
        // first paint would leave vo without a target: audio plays, no
        // picture. Park the load; `draw` flushes it once the context exists.
        let ready = self
            .render
            .lock()
            .map(|state| !state.ctx.is_null())
            .unwrap_or(false);
        if !ready {
            if let Ok(mut pending) = self.pending_load.lock() {
                *pending = Some((
                    video.to_string(),
                    audio.map(str::to_string),
                    start,
                    preserve_seek,
                ));
            }
            self.render_update.ctx.request_repaint();
            return;
        }
        let options = file_options(audio, start);
        let Ok(mut seek) = self.startup_seek.lock() else { return };
        let request = seek.begin(start, preserve_seek);
        let queued = if options.is_empty() {
            self.queue_command(request, &["loadfile", video, "replace"])
        } else {
            self.queue_command(request, &["loadfile", video, "replace", "-1", &options])
        };
        if !queued {
            seek.reply(request, false);
        }
    }

    fn seek(&self, target: f64) {
        self.command(&["seek", &target.to_string(), "absolute"]);
    }

    fn set_option(&self, name: &str, value: &str) {
        let (Ok(name), Ok(value)) = (CString::new(name), CString::new(value)) else {
            return;
        };
        unsafe {
            mpv_set_option_string(self.mpv, name.as_ptr(), value.as_ptr());
        }
    }
}

/// Apply startup options before demuxing or starting the playback clock.
fn file_options(audio: Option<&str>, start: f64) -> String {
    let mut options = Vec::with_capacity(2);
    if start.is_finite() && start > 0.0 {
        options.push(format!("start={start}"));
    }
    if let Some(audio) = audio {
        // mpv's length-prefixed syntax keeps commas in URLs out of the
        // per-file option separator. The append form accepts one URL.
        options.push(format!("audio-files-append=%{}%{audio}", audio.len()));
    }
    options.join(",")
}

// ------------------------------------------------------------------ player

pub struct Player {
    inner: Option<Arc<Inner>>,
    /// mpv is created on a background thread (~100 ms of `mpv_create` +
    /// `mpv_initialize`) so it never blocks startup. This receiver carries
    /// the finished instance; `poll` picks it up, once per frame from
    /// `update`, or eagerly in `begin`, which cannot run without mpv.
    warm: Option<std::sync::mpsc::Receiver<Option<Arc<Inner>>>>,
    pub volume: i32,
    pub speed: f64,
    pub muted: bool,
    pub now: Option<NowPlaying>,
}

impl Player {
    pub fn new(volume: i32, ctx: egui::Context, hardware_decoding: HardwareDecoding) -> Self {
        let volume = volume.clamp(0, 130);
        Self::spawn_warm(volume, false, ctx, hardware_decoding)
    }

    /// A muted, looping renderer for the thumbnail hover preview. It is a
    /// separate mpv instance so it never interferes with the selected video.
    pub fn new_preview(ctx: egui::Context, hardware_decoding: HardwareDecoding) -> Self {
        Self::spawn_warm(0, true, ctx, hardware_decoding)
    }

    fn spawn_warm(
        volume: i32,
        preview: bool,
        ctx: egui::Context,
        hardware_decoding: HardwareDecoding,
    ) -> Self {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name(if preview { "mpv-preview".into() } else { "mpv".into() })
            .spawn(move || {
                // The result is only lost if the Player was dropped before
                // the first poll, which means the app is exiting anyway.
                let _ = send.send(Inner::start(volume, ctx, preview, hardware_decoding));
            })
            .ok();
        Self {
            inner: None,
            warm: Some(receive),
            volume,
            speed: 1.0,
            muted: preview,
            now: None,
        }
    }

    /// Pick up a finished background mpv init, if one has landed. Cheap
    /// (`try_recv`); call once per frame from `update` and at the top of
    /// every method that touches the player.
    pub fn poll(&mut self) {
        let Some(receive) = self.warm.as_ref() else { return };
        match receive.try_recv() {
            Ok(inner) => {
                self.inner = inner;
                self.warm = None;
                if let Some(inner) = &self.inner {
                    self.apply_state(inner);
                }
            }
            // The worker died before sending: stay inner-less; `begin`
            // reports the failure then.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.warm = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Block until the background init lands. Only `begin` uses it: a video
    /// cannot start without mpv, and the wait is normally under 200 ms.
    fn await_warm(&mut self) {
        let Some(receive) = self.warm.take() else { return };
        if let Ok(inner) = receive.recv_timeout(Duration::from_secs(5)) {
            self.inner = inner;
            if let Some(inner) = &self.inner {
                self.apply_state(inner);
            }
        }
    }

    /// Re-apply the stored volume/speed/mute once mpv arrives: callers set
    /// these right after `new`, before the instance exists.
    fn apply_state(&self, inner: &Arc<Inner>) {
        let volume = self.volume.to_string();
        inner.command(&["set", "volume", &volume]);
        let speed = self.speed.to_string();
        inner.command(&["set", "speed", &speed]);
        inner.command(&["set", "mute", if self.muted { "yes" } else { "no" }]);
    }

    pub fn warm(&mut self) {
        // mpv init runs on a background thread; `poll` picks it up.
        self.poll();
    }

    /// The position where the picture stalled, once, for the app to reopen the
    /// video with freshly fetched addresses.
    pub fn take_stall(&self) -> Option<f64> {
        self.inner.as_ref().and_then(|inner| inner.stalled_at.lock().ok().and_then(|mut slot| slot.take()))
    }

    /// Reopens the stream mpv already has at `position`: the way back when the
    /// app cannot fetch fresh addresses for it.
    pub fn reopen(&self, position: f64) {
        if let Some(inner) = &self.inner {
            inner.recover_picture(position);
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.inner
            .as_ref()
            .and_then(|inner| inner.snapshot.lock().ok().map(|s| *s))
            .unwrap_or_default()
    }

    pub fn has_rendered_frame(&self) -> bool {
        self.inner
            .as_ref()
            .map(|inner| inner.frame_ready.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    pub fn is_active(&self) -> bool {
        self.now.is_some()
    }

    pub fn begin(
        &mut self,
        video_id: &str,
        title: &str,
        channel_id: &str,
        channel_name: &str,
        duration_hint: i64,
    ) -> Result<(), String> {
        self.poll();
        if self.inner.is_none() {
            self.await_warm();
        }
        if self.inner.is_none() {
            return Err("mpv could not be started (is libmpv installed?)".to_string());
        }
        // Another video's stream stops here, not when the new one's address
        // arrives: until then its sound went on and its last frames stood in
        // for the new video's picture.
        if self.now.as_ref().is_some_and(|now| now.video_id != video_id) {
            self.stop();
        }
        self.now = Some(NowPlaying {
            video_id: video_id.to_string(),
            title: title.to_string(),
            channel_id: channel_id.to_string(),
            channel_name: channel_name.to_string(),
            duration_hint,
        });
        Ok(())
    }

    pub fn load(&mut self, video: &str, audio: Option<&str>, video_id: &str, start_at: f64) {
        self.poll();
        let Some(inner) = &self.inner else { return };
        inner.frame_ready.store(false, Ordering::Relaxed);
        if let Ok(mut snapshot) = inner.snapshot.lock() {
            *snapshot = Snapshot::default();
        }
        let mut same_video = false;
        if let Ok(mut media) = inner.media.lock() {
            same_video = media.as_ref().is_some_and(|media| media.video_id == video_id);
            *media = Some(Media {
                video: video.to_string(),
                audio: audio.map(str::to_string),
                video_id: video_id.to_string(),
            });
        }
        inner
            .frame_floor
            .store(inner.frames.load(Ordering::Relaxed), Ordering::Relaxed);
        if let Ok(mut watch) = inner.stall.lock() {
            // The same video again is a recovery or a quality change: it keeps
            // its count of reopenings, so a stream that keeps failing is not
            // reopened forever.
            if same_video {
                watch.since = Instant::now();
            } else {
                *watch = StallWatch::new(Instant::now());
            }
        }
        if let Ok(mut stalled) = inner.stalled_at.lock() {
            *stalled = None;
        }
        if let Ok(mut fallback) = inner.fallback.lock() {
            *fallback = Some((format!("https://www.youtube.com/watch?v={video_id}"), start_at));
        }
        let speed = self.speed.to_string();
        inner.command(&["set", "speed", &speed]);
        inner.command(&["set", "mute", if self.muted { "yes" } else { "no" }]);
        inner.load_file(video, audio, start_at, false);
    }

    pub fn toggle_pause(&mut self) {
        self.set_paused(!self.snapshot().paused);
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.poll();
        if let Some(inner) = &self.inner {
            // Keep the local view in sync immediately. After a reload the
            // snapshot is reset, and re-pausing an already paused stream emits
            // no mpv property change, so waiting for the event would leave the
            // overlay showing the wrong transport icon.
            if let Ok(mut snapshot) = inner.snapshot.lock() {
                snapshot.paused = paused;
            }
            // mpv's command is `set` (there is no `set_property` command;
            // that is only the C API name). Calling the wrong one failed
            // silently, which made pause and volume look dead.
            inner.command(&["set", "pause", if paused { "yes" } else { "no" }]);
        }
    }

    pub fn startup_position(&self) -> Option<f64> {
        let startup = self.inner.as_ref()?.startup_seek.lock().ok()?;
        startup.pending.as_ref().map(|pending| pending.target.unwrap_or(pending.start))
    }

    pub fn seek_to(&mut self, seconds: f64) {
        self.poll();
        if let Some(inner) = &self.inner {
            if let Ok(mut seek) = inner.startup_seek.lock() {
                if let Some(startup) = seek.pending.as_mut() {
                    startup.target = Some(seconds);
                } else {
                    inner.seek(seconds);
                }
            }
        }
    }

    pub fn set_volume(&mut self, volume: i32) {
        self.poll();
        self.volume = volume.clamp(0, 130);
        if let Some(inner) = &self.inner {
            let value = self.volume.to_string();
            inner.command(&["set", "volume", &value]);
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.poll();
        self.speed = speed.clamp(0.25, 4.0);
        if let Some(inner) = &self.inner {
            let value = self.speed.to_string();
            inner.command(&["set", "speed", &value]);
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.poll();
        self.muted = muted;
        if let Some(inner) = &self.inner {
            inner.command(&["set", "mute", if muted { "yes" } else { "no" }]);
        }
    }

    /// The decoder libmpv actually chose for the current stream.
    pub fn active_decoder(&self) -> Option<&'static str> {
        self.inner.as_ref()?.active_decoder.lock().ok().and_then(|decoder| *decoder)
    }

    /// Writing `hwdec` while a video plays makes mpv reopen its decoder, so
    /// the setting applies at once.
    pub fn set_hardware_decoding(&mut self, setting: HardwareDecoding) {
        self.poll();
        if let Some(inner) = &self.inner {
            inner.command(&["set", "hwdec", hwdec(setting, cfg!(target_os = "windows"))]);
        }
    }

    pub fn stop(&mut self) {
        self.poll();
        self.now = None;
        if let Some(inner) = &self.inner {
            if let Ok(mut fallback) = inner.fallback.lock() {
                *fallback = None;
            }
            if let Ok(mut seek) = inner.startup_seek.lock() {
                seek.pending = None;
                inner.command(&["stop"]);
            }
            inner.frame_ready.store(false, Ordering::Relaxed);
            if let Ok(mut snapshot) = inner.snapshot.lock() {
                *snapshot = Snapshot::default();
            }
            if let Ok(mut media) = inner.media.lock() {
                *media = None;
            }
            if let Ok(mut watch) = inner.stall.lock() {
                *watch = StallWatch::new(Instant::now());
            }
            if let Ok(mut stalled) = inner.stalled_at.lock() {
                *stalled = None;
            }
        }
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.poll();
        self.inner
            .as_ref()
            .and_then(|inner| inner.error.lock().ok().and_then(|mut slot| slot.take()))
    }

    pub fn quit(&mut self) {
        self.poll();
        self.now = None;
        if let Some(inner) = &self.inner {
            inner.command(&["stop"]);
        }
    }

    /// Paint the current video frame into `rect` with the corners of a
    /// picture. Must be called from the UI thread; the GL work happens in
    /// egui's paint callback.
    pub fn paint(&self, ui: &egui::Ui, rect: egui::Rect) {
        self.paint_surface(ui, rect, f32::from(crate::theme::RADIUS_CARD), false);
    }

    pub fn set_video_viewport(&self, viewport: egui::ViewportId) {
        if let Some(inner) = &self.inner {
            if let Ok(mut current) = inner.render_update.viewport.lock() {
                if *current != viewport {
                    *current = viewport;
                    drop(current);
                    inner.render_update.ctx.request_repaint_of(viewport);
                }
            }
        }
    }

    pub fn surface(&self) -> Option<Surface> {
        self.inner.as_ref().map(|inner| Surface(Arc::clone(inner)))
    }

    pub fn paint_surface(&self, ui: &egui::Ui, rect: egui::Rect, radius: f32, resizing: bool) {
        if let Some(surface) = self.surface() {
            surface.paint(ui, rect, radius, resizing);
        }
    }
}

/// The render handle used by a deferred egui viewport. Controls stay in App.
pub struct Surface(Arc<Inner>);

impl Surface {
    pub fn snapshot(&self) -> Snapshot {
        self.0.snapshot.lock().map(|state| *state).unwrap_or_default()
    }

    /// Reuse the current framebuffer while the diagonal resize is in flight.
    pub fn paint(&self, ui: &egui::Ui, rect: egui::Rect, radius: f32, resizing: bool) {
        let inner = Arc::clone(&self.0);
        let callback = CallbackFn::new(move |info, painter| {
            inner.draw(painter.gl(), info, radius, resizing);
        });
        ui.painter().add(egui::PaintCallback {
            rect,
            callback: Arc::new(callback),
        });
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.quit();
    }
}

// ------------------------------------------------------------------- setup

/// The user's "Hardware decoding" setting. Both players follow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareDecoding {
    /// The graphics card decodes when it can.
    Auto,
    Nvidia,
    Direct3d11,
    /// The processor decodes.
    Off,
}

/// What Windows starts with until the user chooses. Decoding on the graphics
/// card has not been tried on real Windows hardware yet: if 1080p60 or 2160p60
/// shows black or dropped frames there, make this `HardwareDecoding::Off`. The
/// setting stays either way.
const WINDOWS_DEFAULT: HardwareDecoding = HardwareDecoding::Auto;

impl HardwareDecoding {
    pub fn choices() -> &'static [Self] {
        if cfg!(windows) {
            &[Self::Auto, Self::Nvidia, Self::Direct3d11, Self::Off]
        } else {
            &[Self::Auto, Self::Off]
        }
    }

    /// What a device starts with until the user chooses.
    pub fn platform_default() -> Self {
        if cfg!(target_os = "windows") {
            WINDOWS_DEFAULT
        } else {
            HardwareDecoding::Auto
        }
    }

    /// The stored value, or the platform's default for anything else.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "auto" => HardwareDecoding::Auto,
            "nvidia" if cfg!(windows) => HardwareDecoding::Nvidia,
            "d3d11" if cfg!(windows) => HardwareDecoding::Direct3d11,
            "off" => HardwareDecoding::Off,
            _ => Self::platform_default(),
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            HardwareDecoding::Auto => "auto",
            HardwareDecoding::Nvidia => "nvidia",
            HardwareDecoding::Direct3d11 => "d3d11",
            HardwareDecoding::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HardwareDecoding::Auto => "Auto",
            HardwareDecoding::Nvidia => "NVIDIA NVDEC",
            HardwareDecoding::Direct3d11 => "Direct3D 11",
            HardwareDecoding::Off => "Off",
        }
    }
}

/// Enumerate GPU brands once. Codec support is negotiated by libmpv per stream.
pub fn gpu_vendors() -> (bool, bool) {
    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

        // SAFETY: DXGI returns owned COM interfaces. Adapter indices are
        // checked by EnumAdapters1, and enumeration ends at its first error.
        if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
            let mut amd = false;
            let mut nvidia = false;
            for index in 0.. {
                let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else { break };
                if let Ok(description) = unsafe { adapter.GetDesc1() } {
                    amd |= description.VendorId == 0x1002;
                    nvidia |= description.VendorId == 0x10de;
                }
            }
            return (amd, nvidia);
        }
    }
    (false, false)
}

/// mpv's `hwdec` value for a setting on a platform.
fn hwdec(setting: HardwareDecoding, windows: bool) -> &'static str {
    match setting {
        HardwareDecoding::Off => "no",
        HardwareDecoding::Nvidia => "nvdec-copy",
        HardwareDecoding::Direct3d11 => "d3d11va-copy",
        // D3D11VA output into an OpenGL FBO occasionally hands back a black
        // frame, so on Windows the decoded frame is copied back to memory
        // instead of being handed over on the graphics card.
        HardwareDecoding::Auto if windows => "auto-copy",
        HardwareDecoding::Auto => "auto-safe",
    }
}

/// The options a player is created with. `preview` is the silent hover
/// preview, which loops.
fn startup_options(
    volume: i32,
    preview: bool,
    hardware_decoding: HardwareDecoding,
) -> Vec<(&'static str, String)> {
    let hwdec_value = hwdec(hardware_decoding, cfg!(target_os = "windows"));
    let mut options = vec![
        ("vo", "libmpv".to_string()),
        // mpv paints inside egui's frame. Waiting here for the video's
        // presentation time can make the whole window scroll at video FPS.
        ("video-timing-offset", "0".to_string()),
        ("hwdec", hwdec_value.to_string()),
        ("idle", "yes".to_string()),
        ("keep-open", "no".to_string()),
        ("terminal", "no".to_string()),
        ("audio-display", "no".to_string()),
        ("ytdl-format", "bv*[height<=?1080]+ba/b[height<=?1080]".to_string()),
        // mpv's own yt-dlp, its fallback when a stream fails, must not read
        // the user's yt-dlp configuration.
        ("ytdl-raw-options", "ignore-config=".to_string()),
        ("volume", volume.to_string()),
    ];
    if preview {
        options.push(("mute", "yes".to_string()));
        options.push(("aid", "no".to_string()));
        options.push(("loop-file", "inf".to_string()));
        return options;
    }

    // Keep several HLS segments ahead of playback, even at high bitrates.
    // Either limit can stop read-ahead. Start immediately, but rebuild a
    // little headroom before resuming after a cache underrun.
    options.extend([
        ("cache", "yes".to_string()),
        ("cache-secs", "45".to_string()),
        ("demuxer-max-bytes", "256MiB".to_string()),
        ("cache-pause-wait", "3".to_string()),
    ]);

    if let Some(log) = std::env::var_os("UNLISTD_MPV_DEBUG") {
        // Debug aid: UNLISTD_MPV_DEBUG=<file> writes mpv's log there and
        // keeps the decoder in use and the dropped frames on the picture,
        // where a UNLISTD_SHOT frame shows them.
        options.push(("log-file", log.to_string_lossy().into_owned()));
        options.push(("osd-level", "3".to_string()));
        options.push((
            "osd-status-msg",
            "hwdec ${hwdec-current} | dropped ${frame-drop-count} | decoder dropped ${decoder-frame-drop-count} | ${estimated-vf-fps} fps | ${video-params/h}p ${video-codec}"
                .to_string(),
        ));
    }
    options
}

impl Inner {
    fn start(
        volume: i32,
        ctx: egui::Context,
        preview: bool,
        hardware_decoding: HardwareDecoding,
    ) -> Option<Arc<Inner>> {
        let mpv = unsafe { mpv_create() };
        if mpv.is_null() {
            return None;
        }
        let inner = Arc::new(Inner {
            mpv,
            render: Mutex::new(RenderState {
                ctx: ptr::null_mut(),
                gl: GlState::default(),
            }),
            frame_ready: AtomicBool::new(false),
            snapshot: Mutex::new(Snapshot::default()),
            active_decoder: Mutex::new(None),
            fallback: Mutex::new(None),
            startup_seek: Mutex::new(StartupSeek::default()),
            error: Mutex::new(None),
            render_update: Arc::new(RenderUpdate {
                ctx,
                pending: AtomicBool::new(false),
                viewport: Mutex::new(egui::ViewportId::ROOT),
            }),
            paints: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            frame_floor: AtomicU64::new(0),
            stall: Mutex::new(StallWatch::new(Instant::now())),
            stalled_at: Mutex::new(None),
            media: Mutex::new(None),
            pending_load: Mutex::new(None),
            preview,
        });
        for (name, value) in startup_options(volume, preview, hardware_decoding) {
            inner.set_option(name, &value);
        }
        if unsafe { mpv_initialize(mpv) } < 0 {
            return None;
        }
        // The render context is created on first paint (the late path in
        // `draw`), not here: this runs on a background thread with no GL
        // context current, and creating the context is what needs one.
        // Video output stays uninitialised until then, which is fine — no
        // frames are loaded before the first paint either.
        for (id, name) in [
            (1u64, "time-pos"),
            (2, "duration"),
            (3, "pause"),
            (4, "eof-reached"),
            (5, "hwdec-current"),
        ] {
            let Ok(name) = CString::new(name) else { continue };
            let format = match id {
                3 | 4 => MPV_FORMAT_FLAG,
                5 => MPV_FORMAT_STRING,
                _ => MPV_FORMAT_DOUBLE,
            };
            unsafe {
                mpv_observe_property(mpv, id, name.as_ptr(), format);
            }
        }
        let events = Arc::clone(&inner);
        std::thread::spawn(move || events.event_loop());
        Some(inner)
    }

    fn apply_startup_seek(&self, seek: &mut StartupSeek) {
        if let Some((request, target)) = seek.restart(Instant::now()) {
            if !self.queue_command(request, &["seek", &target.to_string(), "absolute"]) {
                seek.reply(request, false);
            }
        }
    }

    fn event_loop(self: Arc<Self>) {
        let mut last_stall_check = Instant::now();
        loop {
            let event = unsafe { mpv_wait_event(self.mpv, 0.2) };
            if event.is_null() {
                return;
            }
            let event = unsafe { &*event };
            match event.event_id {
                MPV_EVENT_PROPERTY_CHANGE => {
                    if event.data.is_null() {
                        continue;
                    }
                    let property = unsafe { &*(event.data as *const MpvEventProperty) };
                    if property.name.is_null() {
                        continue;
                    }
                    let name = unsafe { CStr::from_ptr(property.name) }
                        .to_string_lossy()
                        .to_string();
                    self.on_property(&name, property);
                }
                MPV_EVENT_COMMAND_REPLY if event.reply_userdata != 0 => {
                    if let Ok(mut seek) = self.startup_seek.lock() {
                        seek.reply(event.reply_userdata, event.error >= 0);
                    }
                }
                MPV_EVENT_PLAYBACK_RESTART => {
                    if let Ok(mut seek) = self.startup_seek.lock() {
                        let completed = seek.pending.as_ref().filter(|startup| {
                            startup.seek_dispatched.is_some() && startup.target.is_none()
                        });
                        if let Some(startup) = completed {
                            let request = startup.request;
                            // SAFETY: mpv receives a valid handle and static property name.
                            // Query after restart so the UI never skips using the old clock.
                            let queued = unsafe {
                                mpv_get_property_async(self.mpv, request, c"time-pos".as_ptr(), MPV_FORMAT_DOUBLE)
                            };
                            if queued < 0 {
                                seek.reply(request, false);
                            }
                        } else {
                            self.apply_startup_seek(&mut seek);
                        }
                    }
                }
                MPV_EVENT_GET_PROPERTY_REPLY if event.reply_userdata != 0 => {
                    if let Ok(mut seek) = self.startup_seek.lock() {
                        if seek.pending.as_ref().is_some_and(|startup| startup.request == event.reply_userdata) {
                            if event.error >= 0 && !event.data.is_null() {
                                // SAFETY: libmpv supplies an event property until the next wait.
                                let property = unsafe { &*event.data.cast::<MpvEventProperty>() };
                                self.on_property("time-pos", property);
                            }
                            self.apply_startup_seek(&mut seek);
                        }
                    }
                }
                MPV_EVENT_FILE_LOADED => {
                    if let Ok(mut seek) = self.startup_seek.lock() {
                        seek.loaded();
                    }
                    if let Ok(mut snapshot) = self.snapshot.lock() {
                        snapshot.started = false;
                    }
                    if let Ok(mut slot) = self.fallback.lock() {
                        *slot = None;
                    }
                }
                MPV_EVENT_END_FILE => {
                    let reason = if event.data.is_null() {
                        -1
                    } else {
                        unsafe { (*(event.data as *const MpvEventEndFile)).reason }
                    };
                    // 4 = error. Only then fall back to letting mpv resolve the
                    // watch URL itself; a normal EOF must not restart the video.
                    if reason == 4 {
                        let fallback = self.fallback.lock().ok().and_then(|mut slot| slot.take());
                        if let Some((url, start)) = fallback {
                            self.load_file(&url, None, start, true);
                        } else if let Ok(mut snapshot) = self.snapshot.lock() {
                            snapshot.ended = true;
                        }
                    } else if reason == 0 {
                        if let Ok(mut snapshot) = self.snapshot.lock() {
                            snapshot.ended = true;
                        }
                    }
                }
                MPV_EVENT_SHUTDOWN => return,
                _ => {}
            }
            if let Ok(mut seek) = self.startup_seek.lock() {
                if let Some(expired) = seek.expire_seek(Instant::now()) {
                    if let Some(target) = expired.target {
                        self.seek(target);
                    }
                    self.render_update.ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            }
            // The wait times out five times a second with nothing to say;
            // drawing the window for each of those kept a still page
            // repainting forever.
            if !matches!(event.event_id, MPV_EVENT_NONE | MPV_EVENT_COMMAND_REPLY) {
                let viewport = self.render_update.viewport.lock().map(|id| *id).unwrap_or(egui::ViewportId::ROOT);
                let ctx = &self.render_update.ctx;
                ctx.request_repaint_of(viewport);
                if viewport != egui::ViewportId::ROOT {
                    // Video frames wake the pop-out. The main window only
                    // needs occasional progress ticks and immediate lifecycle updates.
                    if event.event_id == MPV_EVENT_PROPERTY_CHANGE {
                        ctx.request_repaint_after_for(Duration::from_millis(100), egui::ViewportId::ROOT);
                    } else {
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                }
            }
            // Once a second, not after every event: between two events the
            // clock has not moved and the window may not have drawn yet, and
            // each of those looked like a healthy picture and reset the watch.
            if last_stall_check.elapsed() >= STALL_SAMPLE {
                last_stall_check = Instant::now();
                self.check_stall();
            }
        }
    }

    /// Watch for the one failure mpv reports no event for: the clock keeps
    /// running (the separately added audio track is fine) but no new video
    /// frames arrive, so the last frame stays on screen forever.
    fn check_stall(&self) {
        if self.preview {
            return;
        }
        let Ok(snapshot) = self.snapshot.lock().map(|snapshot| *snapshot) else {
            return;
        };
        let frames = self.frames.load(Ordering::Relaxed);
        if frames <= self.frame_floor.load(Ordering::Relaxed) {
            return;
        }
        let sample = PictureSample {
            paints: self.paints.load(Ordering::Relaxed),
            frames,
            position: snapshot.position,
            playing: snapshot.started && !snapshot.paused,
        };
        let Ok(mut watch) = self.stall.lock() else {
            return;
        };
        // The watch stays locked until the stall is published: `stop` and
        // `load` take it before they clear the slot, so a video replaced in
        // between can never receive this one's position.
        if watch.stalled(Instant::now(), sample, STALL_AFTER, STALL_COOLDOWN) {
            eprintln!("embed: picture stalled at {:.1}s, asking for fresh stream addresses", snapshot.position);
            if let Ok(mut slot) = self.stalled_at.lock() {
                *slot = Some(snapshot.position);
            }
            self.render_update.ctx.request_repaint();
        }
        drop(watch);
    }

    /// Reopen the current stream where the picture stopped. A seek is not
    /// enough: after a failed segment the HLS demuxer no longer returns video
    /// packets, and only a fresh file restores it.
    fn recover_picture(&self, position: f64) {
        let Some(media) = self.media.lock().ok().and_then(|media| (*media).clone()) else {
            return;
        };
        eprintln!("embed: reopening the same stream at {position:.1}s");
        if let Ok(mut fallback) = self.fallback.lock() {
            *fallback = Some((format!("https://www.youtube.com/watch?v={}", media.video_id), position));
        }
        self.load_file(&media.video, media.audio.as_deref(), position, false);
    }

    fn on_property(&self, name: &str, property: &MpvEventProperty) {
        if property.data.is_null() {
            return;
        }
        if name == "hwdec-current" && property.format == MPV_FORMAT_STRING {
            // SAFETY: A non-null MPV_FORMAT_STRING property points to a
            // C-string pointer owned by this event until the next wait.
            let value = unsafe { *property.data.cast::<*const c_char>() };
            if let Ok(mut decoder) = self.active_decoder.lock() {
                *decoder = if value.is_null() {
                    None
                } else {
                    // SAFETY: The string is NUL-terminated by libmpv.
                    let value = unsafe { CStr::from_ptr(value) }.to_bytes();
                    match value {
                        b"no" => Some("Software"),
                        b"nvdec" | b"nvdec-copy" => Some("NVIDIA NVDEC"),
                        b"d3d11va" | b"d3d11va-copy" => Some("Direct3D 11"),
                        b"videotoolbox" | b"videotoolbox-copy" => Some("VideoToolbox"),
                        _ => None,
                    }
                };
            }
            return;
        }
        let Ok(mut snapshot) = self.snapshot.lock() else {
            return;
        };
        match name {
            "time-pos" => {
                snapshot.position = unsafe { *(property.data as *const f64) };
                snapshot.started = snapshot.position > 0.0;
                if snapshot.position > 0.0 {
                    snapshot.ended = false;
                }
            }
            "duration" => {
                snapshot.duration = unsafe { *(property.data as *const f64) };
            }
            "pause" => {
                snapshot.paused = unsafe { *(property.data as *const c_int) } != 0;
            }
            "eof-reached" => {
                if unsafe { *(property.data as *const c_int) } != 0 {
                    snapshot.ended = true;
                }
            }
            _ => {}
        }
    }

    fn draw(&self, gl: &Arc<glow::Context>, info: egui::PaintCallbackInfo, radius: f32, resizing: bool) {
        // Render the whole video even when scrolling clips part of it. Using
        // the clipped viewport here shrank the render target and made the
        // picture look cut off as it moved behind the scroll edge.
        let ppp = info.pixels_per_point;
        let screen_height = info.screen_size_px[1] as i32;
        let full_left = (info.viewport.min.x * ppp).round() as i32;
        let full_top = (info.viewport.min.y * ppp).round() as i32;
        let full_right = (info.viewport.max.x * ppp).round() as i32;
        let full_bottom = (info.viewport.max.y * ppp).round() as i32;
        let (width, height) = (full_right - full_left, full_bottom - full_top);
        if width <= 0 || height <= 0 {
            return;
        }
        let clip_rect = info.clip_rect.intersect(info.viewport);
        let clip_left = (clip_rect.min.x * ppp).round() as i32;
        let clip_top = (clip_rect.min.y * ppp).round() as i32;
        let clip_right = (clip_rect.max.x * ppp).round() as i32;
        let clip_bottom = (clip_rect.max.y * ppp).round() as i32;
        let (clip_width, clip_height) = (clip_right - clip_left, clip_bottom - clip_top);
        if clip_width <= 0 || clip_height <= 0 {
            return;
        }
        let clip_from_bottom = screen_height - clip_bottom;
        let Ok(mut state) = self.render.lock() else {
            return;
        };

        if state.ctx.is_null() {
            // Normal path since mpv init moved to a background thread: the
            // render context is created here, on the paint thread, where a
            // GL context is current.
            state.ctx = unsafe { create_render_context(self.mpv) };
            if state.ctx.is_null() {
                if let Ok(mut error) = self.error.lock() {
                    *error = Some("mpv could not create an OpenGL renderer.".into());
                }
                return;
            }
            self.set_update_callback(state.ctx);
            // The context now exists: issue whatever load had to wait for it.
            // `load_file` takes this same render mutex, so drop the guard
            // first; the guard below is re-locked for the rest of this frame.
            let queued = self.pending_load.lock().ok().and_then(|mut p| p.take());
            drop(state);
            if let Some((video, audio, start, preserve_seek)) = queued {
                self.load_file(&video, audio.as_deref(), start, preserve_seek);
            }
            let Ok(refreshed) = self.render.lock() else {
                return;
            };
            state = refreshed;
        }

        // Do not composite an empty FBO: before the first decoded frame it is
        // black, which is what made hover previews flash black over the poster.
        // `update` also says whether this render consumes a new frame; the
        // stall detector counts those to tell a frozen picture from a live one.
        // A clipped paint can miss the queued frame. mpv keeps it as its
        // current frame after a timeout, even when update() no longer flags it.
        // Clear before rendering so a concurrent notification stays pending.
        let notified = self.render_update.pending.swap(false, Ordering::AcqRel);
        let fresh = unsafe { mpv_render_context_update(state.ctx) } & 1 != 0;
        if !fresh && !self.frame_ready.load(Ordering::Relaxed) {
            return;
        }

        // Reuse the last texture when egui repaints between video frames.
        // A size change still needs a fresh render, including while paused.
        let (target_width, target_height) = if resizing && state.gl.fbo.is_some() {
            state.gl.size
        } else {
            render_target_size(info.viewport, ppp)
        };
        let resized = state.gl.size != (target_width, target_height);
        if fresh || resized || notified {
            if !unsafe { prepare(gl, &mut state.gl, target_width, target_height) } {
                self.render_update.pending.store(true, Ordering::Release);
                return;
            }
            let Some(fbo) = state.gl.fbo else { return };
            let mut target = MpvOpenglFbo {
                fbo: fbo.0.get() as c_int,
                w: target_width,
                h: target_height,
                internal_format: 0,
            };
            let mut flip: c_int = 1;
            let mut block_for_target_time: c_int = 0;
            let mut params = [
                MpvRenderParam {
                    type_: RENDER_PARAM_OPENGL_FBO,
                    data: &mut target as *mut _ as *mut c_void,
                },
                MpvRenderParam {
                    type_: RENDER_PARAM_FLIP_Y,
                    data: &mut flip as *mut _ as *mut c_void,
                },
                // egui presents this texture itself. Waiting for mpv's target
                // time here would block input and every other viewport.
                MpvRenderParam {
                    type_: RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                    data: (&mut block_for_target_time as *mut c_int).cast(),
                },
                MpvRenderParam {
                    type_: RENDER_PARAM_INVALID,
                    data: ptr::null_mut(),
                },
            ];
            // SAFETY: The render context is locked and the callback has its
            // GL context current. Both parameter values live through the call.
            let rc = unsafe { mpv_render_context_render(state.ctx, params.as_mut_ptr()) };
            if rc < 0 {
                eprintln!("embed: mpv render failed ({rc})");
                self.render_update.pending.store(true, Ordering::Release);
                if resized {
                    self.frame_ready.store(false, Ordering::Relaxed);
                    return;
                }
            } else {
                self.frame_ready.store(true, Ordering::Relaxed);
                if fresh {
                    self.frames.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        let (Some(program), Some(vao), Some(tex)) =
            (state.gl.program, state.gl.vao, state.gl.tex)
        else {
            return;
        };

        unsafe {
            // eframe owns presentation. The paint callback has no actual
            // swap time to report to mpv.
            // mpv leaves its own viewport behind; put ours back or the frame
            // gets composited in the bottom-left corner of the window.
            gl.viewport(
                full_left,
                screen_height - full_top - height,
                width,
                height,
            );
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(clip_left, clip_from_bottom, clip_width, clip_height);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.use_program(Some(program));
            if let Some(location) = state.gl.size_uniform {
                gl.uniform_2_f32(Some(&location), width as f32, height as f32);
            }
            if let Some(location) = state.gl.radius_uniform {
                gl.uniform_1_f32(Some(&location), radius * info.pixels_per_point);
            }
            if let Some(location) = state.gl.clip_pos_uniform {
                gl.uniform_2_f32(
                    Some(&location),
                    clip_left as f32,
                    clip_from_bottom as f32,
                );
            }
            if let Some(location) = state.gl.clip_size_uniform {
                gl.uniform_2_f32(
                    Some(&location),
                    clip_width as f32,
                    clip_height as f32,
                );
            }
            gl.bind_vertex_array(Some(vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_vertex_array(None);
        }
        self.paints.fetch_add(1, Ordering::Relaxed);
    }

    fn set_update_callback(&self, ctx: RenderCtx) {
        let userdata = Arc::into_raw(Arc::clone(&self.render_update)).cast_mut().cast();
        unsafe {
            mpv_render_context_set_update_callback(ctx, Some(on_render_update), userdata);
        }
    }
}

fn render_target_size(viewport: egui::Rect, pixels_per_point: f32) -> (i32, i32) {
    // Rounding both screen edges and subtracting can change the texture size
    // by a pixel during a scroll, even when the video itself hasn't resized.
    (
        (viewport.width() * pixels_per_point).round().max(1.0) as i32,
        (viewport.height() * pixels_per_point).round().max(1.0) as i32,
    )
}

unsafe extern "C" fn on_render_update(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: set_update_callback gives mpv a retained Arc to this state.
    let update = unsafe { &*data.cast::<RenderUpdate>() };
    update.pending.store(true, Ordering::Release);
    let viewport = update.viewport.lock().map(|id| *id).unwrap_or(egui::ViewportId::ROOT);
    update.ctx.request_repaint_of(viewport);
}

unsafe fn create_render_context(mpv: Handle) -> RenderCtx {
    let api = CString::new("opengl").ok();
    let Some(api) = api else {
        return ptr::null_mut();
    };
    let mut init = MpvOpenglInitParams {
        get_proc_address: Some(get_proc_address),
        get_proc_address_ctx: ptr::null_mut(),
    };
    let mut params = [
        MpvRenderParam {
            type_: RENDER_PARAM_API_TYPE,
            data: api.as_ptr() as *mut c_void,
        },
        MpvRenderParam {
            type_: RENDER_PARAM_OPENGL_INIT_PARAMS,
            data: &mut init as *mut _ as *mut c_void,
        },
        MpvRenderParam {
            type_: RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        },
    ];
    let mut ctx: RenderCtx = ptr::null_mut();
    if mpv_render_context_create(&mut ctx, mpv, params.as_mut_ptr()) < 0 {
        return ptr::null_mut();
    }
    ctx
}

// --------------------------------------------------------------------- GL

// 150 core is the highest guaranteed version on macOS' 3.2 core profile;
// 330 fails there and leaves the video area black.
const VERTEX_SHADER: &str = r#"#version 150
in vec2 position;
out vec2 uv;
void main() {
    uv = position * 0.5 + 0.5;
    gl_Position = vec4(position, 0.0, 1.0);
}
"#;

const FRAGMENT_SHADER: &str = r#"#version 150
in vec2 uv;
out vec4 color;
uniform sampler2D frame;
uniform vec2 size;
uniform float radius;
uniform vec2 clip_pos;
uniform vec2 clip_size;
float rounded(vec2 p, vec2 s, float r) {
    vec2 half_size = s * 0.5;
    vec2 q = abs(p - half_size) - (half_size - vec2(r));
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
}
void main() {
    // Match the app's 8px rounded corners without a second geometry pass.
    vec2 p = uv * size;
    if (rounded(p, size, radius) > 0.0) {
        discard;
    }
    // When scrolling clips the video, round the visible edge as well so the
    // cut-off top does not become a square corner.
    vec2 visible_p = gl_FragCoord.xy - clip_pos;
    if (rounded(visible_p, clip_size, radius) > 0.0) {
        discard;
    }
    color = texture(frame, uv);
}
"#;

unsafe fn prepare(
    gl: &glow::Context,
    state: &mut GlState,
    width: i32,
    height: i32,
) -> bool {
    if state.program.is_none() {
        let program = compile_program(gl);
        let Some(program) = program else {
            return false;
        };
        state.program = Some(program);
        state.size_uniform = gl.get_uniform_location(program, "size");
        state.radius_uniform = gl.get_uniform_location(program, "radius");
        state.clip_pos_uniform = gl.get_uniform_location(program, "clip_pos");
        state.clip_size_uniform = gl.get_uniform_location(program, "clip_size");

        let vao = gl.create_vertex_array();
        let vbo = gl.create_buffer();
        let (Ok(vao), Ok(vbo)) = (vao, vbo) else {
            return false;
        };
        gl.bind_vertex_array(Some(vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        let quad: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        let bytes: Vec<u8> = quad.iter().flat_map(|value| value.to_ne_bytes()).collect();
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
        gl.bind_vertex_array(None);
        state.vao = Some(vao);
        state.vbo = Some(vbo);
    }

    if state.fbo.is_none() || state.size != (width, height) {
        if let Some(fbo) = state.fbo.take() {
            gl.delete_framebuffer(fbo);
        }
        if let Some(tex) = state.tex.take() {
            gl.delete_texture(tex);
        }
        let texture = gl.create_texture();
        let fbo = gl.create_framebuffer();
        let (Ok(texture), Ok(fbo)) = (texture, fbo) else {
            return false;
        };
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        if status != glow::FRAMEBUFFER_COMPLETE {
            eprintln!("embed: framebuffer incomplete ({status:#x})");
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.bind_texture(glow::TEXTURE_2D, None);
        state.fbo = Some(fbo);
        state.tex = Some(texture);
        state.size = (width, height);
    }
    true
}

unsafe fn compile_program(gl: &glow::Context) -> Option<glow::Program> {
    let vertex = gl.create_shader(glow::VERTEX_SHADER).ok()?;
    gl.shader_source(vertex, VERTEX_SHADER);
    gl.compile_shader(vertex);
    if !gl.get_shader_compile_status(vertex) {
        eprintln!("embed: vertex shader failed: {}", gl.get_shader_info_log(vertex));
        return None;
    }
    let fragment = gl.create_shader(glow::FRAGMENT_SHADER).ok()?;
    gl.shader_source(fragment, FRAGMENT_SHADER);
    gl.compile_shader(fragment);
    if !gl.get_shader_compile_status(fragment) {
        eprintln!(
            "embed: fragment shader failed: {}",
            gl.get_shader_info_log(fragment)
        );
        gl.delete_shader(vertex);
        return None;
    }
    let program = gl.create_program().ok()?;
    gl.attach_shader(program, vertex);
    gl.attach_shader(program, fragment);
    gl.link_program(program);
    gl.delete_shader(vertex);
    gl.delete_shader(fragment);
    if gl.get_program_link_status(program) {
        Some(program)
    } else {
        eprintln!("embed: program link failed: {}", gl.get_program_info_log(program));
        gl.delete_program(program);
        None
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_deferred_seek_without_restart_releases_startup_and_keeps_a_later_target() {
        let mut seek = StartupSeek::default();
        let request = seek.begin(12.0, false);
        seek.reply(request, true);
        seek.loaded();
        seek.pending.as_mut().unwrap().target = Some(40.0);
        let now = Instant::now();
        assert_eq!(seek.restart(now), Some((request, 40.0)));
        seek.reply(request, true);
        seek.pending.as_mut().unwrap().target = Some(15.0);

        assert!(seek.expire_seek(now + Duration::from_secs(4)).is_none());
        assert_eq!(seek.expire_seek(now + Duration::from_secs(5)).unwrap().target, Some(15.0));
        assert!(seek.pending.is_none());
    }

    #[test]
    fn latest_chapter_seek_waits_for_the_active_load_to_restart() {
        let mut seek = StartupSeek::default();
        let previous = seek.begin(12.0, false);
        let current = seek.begin(12.0, false);
        seek.pending.as_mut().unwrap().target = Some(13.0);
        seek.pending.as_mut().unwrap().target = Some(15.0);

        seek.reply(previous, true);
        seek.loaded();
        assert_eq!(seek.restart(Instant::now()), None);
        seek.reply(current, true);
        assert_eq!(seek.restart(Instant::now()), None);
        seek.loaded();
        assert_eq!(seek.restart(Instant::now()), Some((current, 15.0)));
        assert!(seek.pending.is_some(), "automatic skips wait for the explicit seek");
        assert_eq!(seek.restart(Instant::now()), None);
    }


    #[test]
    fn separate_audio_and_resume_are_options_on_the_same_load() {
        let audio = "https://example.test/audio?tag=a,b";
        assert_eq!(
            file_options(Some(audio), 12.0),
            format!("start=12,audio-files-append=%{}%{audio}", audio.len())
        );
        assert_eq!(file_options(None, 12.0), "start=12");
        assert!(file_options(None, 0.0).is_empty());
    }

    use super::*;

    #[test]
    fn scrolling_keeps_the_same_video_render_target_size() {
        let video = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(801.0, 450.25));
        let shifted = video.translate(egui::vec2(0.25, -11.0));
        assert_eq!(render_target_size(video, 1.25), (1001, 563));
        assert_eq!(render_target_size(shifted, 1.25), (1001, 563));
    }

    #[test]
    fn only_the_main_player_uses_the_larger_network_buffer() {
        let main = startup_options(80, false, HardwareDecoding::Auto);
        let preview = startup_options(0, true, HardwareDecoding::Auto);
        for (key, value) in [
            ("cache", "yes"),
            ("cache-secs", "45"),
            ("demuxer-max-bytes", "256MiB"),
            ("cache-pause-wait", "3"),
        ] {
            assert!(main.contains(&(key, value.to_string())));
            assert!(!preview.iter().any(|(option, _)| *option == key));
        }
    }

    fn sample(paints: u64, frames: u64, position: f64) -> PictureSample {
        PictureSample {
            paints,
            frames,
            position,
            playing: true,
        }
    }

    #[test]
    fn stall_watch_notices_a_frozen_picture_while_the_clock_runs() {
        let start = Instant::now();
        let after = Duration::from_millis(50);
        let cooldown = Duration::from_secs(30);
        let mut watch = StallWatch::new(start);

        assert!(!watch.stalled(start, sample(1, 4, 10.0), after, cooldown));
        assert!(!watch.stalled(
            start + Duration::from_millis(20),
            sample(2, 4, 10.4),
            after,
            cooldown
        ));
        assert!(
            watch.stalled(
                start + Duration::from_millis(80),
                sample(3, 4, 11.0),
                after,
                cooldown
            ),
            "an advancing clock with no new frames is a stalled picture"
        );
    }

    #[test]
    fn stall_watch_ignores_new_frames_pauses_and_hidden_pictures() {
        let start = Instant::now();
        let after = Duration::from_millis(50);
        let cooldown = Duration::from_secs(30);
        let mut watch = StallWatch::new(start);
        watch.stalled(start, sample(1, 1, 5.0), after, cooldown);

        // A new frame arrived: the picture is alive.
        assert!(!watch.stalled(
            start + Duration::from_millis(60),
            sample(2, 2, 5.6),
            after,
            cooldown
        ));
        // Paused: no frames and no advancing clock is not a stall.
        assert!(!watch.stalled(
            start + Duration::from_millis(120),
            PictureSample {
                playing: false,
                ..sample(3, 2, 5.6)
            },
            after,
            cooldown
        ));
        // Scrolled out of view: nothing is painted, so nothing can be stuck.
        assert!(!watch.stalled(
            start + Duration::from_millis(180),
            sample(3, 2, 6.2),
            after,
            cooldown
        ));
    }

    #[test]
    fn stall_watch_waits_between_recoveries() {
        let start = Instant::now();
        let after = Duration::ZERO;
        let cooldown = Duration::from_secs(3);
        let mut watch = StallWatch::new(start);
        watch.stalled(start, sample(1, 5, 20.0), after, cooldown);

        assert!(watch.stalled(
            start + Duration::from_millis(10),
            sample(2, 5, 20.2),
            after,
            cooldown
        ));
        assert!(
            !watch.stalled(
                start + Duration::from_millis(20),
                sample(3, 5, 20.4),
                after,
                cooldown
            ),
            "a second reload inside the cooldown would loop on the same segment"
        );
        assert!(watch.stalled(
            start + Duration::from_secs(4),
            sample(4, 5, 24.0),
            after,
            cooldown
        ));
    }

    #[test]
    fn stall_watch_stops_retrying_a_stream_that_never_recovers() {
        let start = Instant::now();
        let mut watch = StallWatch::new(start);
        let mut reloads = 0;
        for step in 0..8u64 {
            let at = start + Duration::from_secs(step);
            let sample = sample(step + 1, 1, 10.0 + step as f64);
            if watch.stalled(at, sample, Duration::ZERO, Duration::ZERO) {
                reloads += 1;
            }
        }
        assert_eq!(reloads, STALL_RETRIES);
    }

    /// Both players fall back to mpv's own yt-dlp when a stream fails, and
    /// that yt-dlp must not read the user's configuration.
    #[test]
    fn both_players_keep_their_ytdlp_away_from_the_users_configuration() {
        for preview in [false, true] {
            let options = startup_options(80, preview, HardwareDecoding::Auto);
            assert!(
                options.contains(&("ytdl-raw-options", "ignore-config=".to_string())),
                "preview {preview}: {options:?}"
            );
        }
        // Only the hover preview is silent.
        let muted = ("mute", "yes".to_string());
        assert!(startup_options(80, true, HardwareDecoding::Auto).contains(&muted));
        assert!(!startup_options(80, false, HardwareDecoding::Auto).contains(&muted));
        assert!(startup_options(80, false, HardwareDecoding::Auto)
            .contains(&("volume", "80".to_string())));
    }

    #[test]
    fn hardware_decoding_maps_to_mpvs_hwdec_per_platform() {
        // Windows copies decoded frames back; elsewhere mpv's safe list is
        // used as before.
        assert_eq!(hwdec(HardwareDecoding::Auto, true), "auto-copy");
        assert_eq!(hwdec(HardwareDecoding::Auto, false), "auto-safe");
        assert_eq!(hwdec(HardwareDecoding::Off, true), "no");
        assert_eq!(hwdec(HardwareDecoding::Off, false), "no");
    }

    #[test]
    fn both_players_are_started_with_the_hardware_decoding_setting() {
        for preview in [false, true] {
            assert!(
                startup_options(80, preview, HardwareDecoding::Off)
                    .contains(&("hwdec", "no".to_string())),
                "preview {preview}"
            );
        }
    }

    #[test]
    fn a_stored_choice_is_kept_and_anything_else_is_the_platforms_default() {
        assert_eq!(HardwareDecoding::from_setting("auto"), HardwareDecoding::Auto);
        assert_eq!(HardwareDecoding::from_setting("off"), HardwareDecoding::Off);
        assert_eq!(
            HardwareDecoding::from_setting(""),
            HardwareDecoding::platform_default()
        );
    }
}
