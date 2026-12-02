//! A measuring mode for what one frame of the interface costs.
//!
//! `RUSTTUBE_BENCH=<frames>` turns it on. The app runs as usual for a warm-up
//! (`RUSTTUBE_BENCH_WARMUP_MS`, 12 seconds unless set) so pages, thumbnails
//! and the stream have loaded; then it asks for a repaint on every frame,
//! records what each of `<frames>` frames cost, writes one JSON object to
//! `RUSTTUBE_BENCH_OUT` and closes, which ends the process with code 0.
//! `RUSTTUBE_BENCH_SEED=<file>` fills a fresh profile from a seed file first.
//!
//! What a frame's cost is: eframe's own frame timer for the window
//! (`eframe::Frame::info().cpu_usage`, in eframe 0.32's glow integration a
//! stopwatch around `run_ui_and_paint`). It runs from taking the window's
//! input, through the app's `update` (and any window drawn inside it, such as
//! the pop-out), egui's layout, tessellation, the painting of the meshes and
//! of mpv's picture with the textures uploaded, and the handling of the
//! window's output. It stops for the swap of buffers, where waiting for the
//! vertical sync happens, and for switching the GL context. It is time on
//! the clock of the interface thread, not processor time of that thread: a
//! GL call that blocks is counted, the decoding of video on mpv's threads is
//! not. eframe reports it one frame late, so a sample is taken only for a
//! frame that was itself drawn while measuring.
//!
//! One wait is inside that timer: mpv's render call, made while egui paints,
//! by default blocks until the video frame's display time (mpv's
//! `MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME`), which during playback is most
//! of a display interval. That call is timed here, and the headline numbers
//! (`p50_ms`, `p95_ms`, `mean_ms`) are eframe's frame time less the time in
//! it. They leave out mpv's own drawing on this thread too, which the call
//! does not let apart from its wait; `with_mpv_*` keep the call in, and
//! `mpv_render_*` give the call alone. Outside playback there is no call
//! and the two are the same.
//!
//! The app's own share, `update` alone, is timed here too.
//!
//! With the variable unset none of this exists: the app holds `None`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use rusqlite::Connection;
use serde::Deserialize;

use crate::db;

/// When `main` began, the nearest the app gets to its process starting.
static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// A measuring run is on, so mpv's render call is timed.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Nanoseconds spent in mpv's render call since the last frame began.
static RENDER_NANOS: AtomicU64 = AtomicU64::new(0);

/// Before mpv's render call: a start time in a measuring run, else nothing,
/// so the call costs one atomic load when no run is on.
pub fn render_timer() -> Option<Instant> {
    ACTIVE.load(Ordering::Relaxed).then(Instant::now)
}

/// After mpv's render call: adds its time to the frame's.
pub fn render_done(timer: Option<Instant>) {
    if let Some(start) = timer {
        let nanos = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        RENDER_NANOS.fetch_add(nanos, Ordering::Relaxed);
    }
}

/// Notes when the process started. The first thing `main` does.
pub fn mark_start() {
    let _ = PROCESS_START.get_or_init(Instant::now);
}

/// The warm-up before measuring, when `RUSTTUBE_BENCH_WARMUP_MS` is unset.
const DEFAULT_WARMUP: Duration = Duration::from_millis(12_000);

/// The measuring mode while it runs.
pub struct Bench {
    wanted: usize,
    warmup: Duration,
    out: PathBuf,
    /// The first `update`, from which the warm-up counts.
    first_update: Option<Instant>,
    /// From `main` to the start of the second `update`, which eframe begins
    /// only once the first frame has been swapped onto the screen.
    startup: Option<Duration>,
    /// The same moment on the wall clock, so a script that started the
    /// process can count from its own start.
    first_frame_unix_ms: Option<u128>,
    /// The frame now being drawn is one of the measured ones.
    measuring: bool,
    /// The frame before was measured too, so the cost eframe reports now,
    /// which is that frame's, belongs in the samples.
    last_measured: bool,
    measure_start: Option<Instant>,
    update_start: Option<Instant>,
    /// Each frame's cost without mpv's render call: the headline.
    frame_ms: Vec<f32>,
    /// Each frame's cost as eframe measured it, mpv's render call included.
    whole_ms: Vec<f32>,
    /// The time each frame spent in mpv's render call.
    render_ms: Vec<f32>,
    update_ms: Vec<f32>,
    done: bool,
}

impl Bench {
    /// The mode `RUSTTUBE_BENCH` asks for, if it does.
    pub fn from_env() -> Option<Self> {
        let wanted = std::env::var("RUSTTUBE_BENCH").ok()?.trim().parse::<usize>().ok()?.max(1);
        let warmup = std::env::var("RUSTTUBE_BENCH_WARMUP_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map_or(DEFAULT_WARMUP, Duration::from_millis);
        let out = std::env::var_os("RUSTTUBE_BENCH_OUT").map_or_else(|| PathBuf::from("bench.json"), PathBuf::from);
        ACTIVE.store(true, Ordering::Relaxed);
        Some(Self {
            wanted,
            warmup,
            out,
            first_update: None,
            startup: None,
            first_frame_unix_ms: None,
            measuring: false,
            last_measured: false,
            measure_start: None,
            update_start: None,
            frame_ms: Vec::with_capacity(wanted),
            whole_ms: Vec::with_capacity(wanted),
            render_ms: Vec::with_capacity(wanted),
            update_ms: Vec::with_capacity(wanted),
            done: false,
        })
    }

    /// At the start of `update`: takes the cost eframe reports for the frame
    /// before, and from the end of the warm-up asks for the next frame.
    pub fn frame_start(&mut self, ctx: &egui::Context, previous_frame_seconds: Option<f32>) {
        let now = Instant::now();
        let first = *self.first_update.get_or_insert(now);
        if self.startup.is_none() && now > first {
            self.startup = PROCESS_START.get().map(|start| now.duration_since(*start));
            self.first_frame_unix_ms = SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|since| since.as_millis());
        }
        // mpv's render calls since the last frame began were that frame's.
        let render_ms = RENDER_NANOS.swap(0, Ordering::Relaxed) as f32 / 1e6;
        if self.last_measured {
            if let Some(seconds) = previous_frame_seconds {
                let whole = seconds * 1000.0;
                self.whole_ms.push(whole);
                self.render_ms.push(render_ms);
                self.frame_ms.push((whole - render_ms).max(0.0));
            }
        }
        let warm = now.duration_since(first) >= self.warmup;
        if warm && !self.measuring && !self.done {
            self.measuring = true;
            self.measure_start = Some(now);
        }
        self.last_measured = self.measuring && !self.done;
        if self.last_measured {
            self.update_start = Some(now);
            ctx.request_repaint();
        } else if !warm {
            // A still page draws nothing more on its own: wake at the end
            // of the warm-up to begin.
            ctx.request_repaint_after(self.warmup - now.duration_since(first));
        }
    }

    /// At the end of `update`: times it, and once enough frames are in,
    /// writes the result and closes the window.
    pub fn frame_end(&mut self, ctx: &egui::Context) {
        if let Some(start) = self.update_start.take() {
            self.update_ms.push(start.elapsed().as_secs_f32() * 1000.0);
        }
        if self.done || self.frame_ms.len() < self.wanted {
            return;
        }
        self.done = true;
        self.measuring = false;
        self.last_measured = false;
        if let Err(err) = std::fs::write(&self.out, self.report()) {
            eprintln!("[bench] could not write {}: {err}", self.out.display());
        }
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }

    /// The result as one JSON object.
    fn report(&self) -> String {
        let frames = summary(&self.frame_ms);
        let whole = summary(&self.whole_ms);
        let render = summary(&self.render_ms);
        let update = summary(&self.update_ms);
        let measured_s = self.measure_start.map_or(0.0, |start| start.elapsed().as_secs_f64());
        let value = serde_json::json!({
            "frames": self.frame_ms.len(),
            "p50_ms": frames.p50,
            "p95_ms": frames.p95,
            "mean_ms": frames.mean,
            "min_ms": frames.min,
            "max_ms": frames.max,
            "with_mpv_p50_ms": whole.p50,
            "with_mpv_p95_ms": whole.p95,
            "with_mpv_mean_ms": whole.mean,
            // Frames in which mpv drew the video: in a scene that plays, fewer
            // than all of them means the stream had not started or stalled.
            "video_frames": self.render_ms.iter().filter(|ms| **ms > 0.0).count(),
            "mpv_render_p50_ms": render.p50,
            "mpv_render_mean_ms": render.mean,
            "update_p50_ms": update.p50,
            "update_mean_ms": update.mean,
            "startup_ms": self.startup.map(|startup| startup.as_secs_f64() * 1000.0),
            "first_frame_unix_ms": self.first_frame_unix_ms.map(|ms| ms as f64),
            "warmup_ms": self.warmup.as_millis() as f64,
            "measured_s": measured_s,
            "frames_per_s": if measured_s > 0.0 { self.frame_ms.len() as f64 / measured_s } else { 0.0 },
            "frame_ms": self.frame_ms,
        });
        value.to_string()
    }
}

#[derive(Debug, PartialEq)]
struct Summary {
    p50: f32,
    p95: f32,
    mean: f32,
    min: f32,
    max: f32,
}

/// The median, 95th percentile (nearest rank), mean and range of samples.
fn summary(samples: &[f32]) -> Summary {
    if samples.is_empty() {
        return Summary { p50: 0.0, p95: 0.0, mean: 0.0, min: 0.0, max: 0.0 };
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f32::total_cmp);
    let rank = |p: f32| {
        let index = ((p * sorted.len() as f32).ceil() as usize).clamp(1, sorted.len()) - 1;
        sorted[index]
    };
    Summary {
        p50: rank(0.5),
        p95: rank(0.95),
        mean: sorted.iter().sum::<f32>() / sorted.len() as f32,
        min: sorted[0],
        max: sorted[sorted.len() - 1],
    }
}

// ------------------------------------------------------------------- seed

#[derive(Deserialize)]
struct Seed {
    subscriptions: Vec<SeedChannel>,
    feed: Vec<SeedVideo>,
    history: Vec<SeedWatch>,
}

#[derive(Deserialize)]
struct SeedChannel {
    id: String,
    name: String,
    avatar: String,
}

#[derive(Deserialize)]
struct SeedVideo {
    id: String,
    channel: String,
    channel_name: String,
    title: String,
    /// Unix seconds.
    published: i64,
    duration: i64,
    views: u64,
}

#[derive(Deserialize)]
struct SeedWatch {
    id: String,
    channel: String,
    channel_name: String,
    title: String,
    duration: i64,
    /// Unix seconds.
    watched: i64,
}

/// Fills the profile from the seed file `RUSTTUBE_BENCH_SEED` names, in a
/// benchmark run: subscriptions, their feed as if fetched just now (so
/// nothing is due for a refresh) and the watch history. Through the app's
/// own writes, so the rows are what the app itself would have stored.
pub fn seed_from_env(conn: &mut Connection) {
    if std::env::var_os("RUSTTUBE_BENCH").is_none() {
        return;
    }
    let Some(path) = std::env::var_os("RUSTTUBE_BENCH_SEED") else {
        return;
    };
    if let Err(err) = seed(conn, Path::new(&path)) {
        eprintln!("[bench] could not seed from {}: {err}", Path::new(&path).display());
    }
}

fn seed(conn: &mut Connection, path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let seed: Seed = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let now = db::now_ms();
    for channel in &seed.subscriptions {
        db::set_subscription(conn, &channel.id, &channel.name, &channel.avatar, true).map_err(|err| err.to_string())?;
    }
    let feed: Vec<db::FeedVideo> = seed
        .feed
        .into_iter()
        .map(|video| db::FeedVideo {
            video_id: video.id,
            channel_id: video.channel,
            title: video.title,
            channel_name: video.channel_name,
            published: video.published,
            published_exact: true,
            views: video.views,
            duration: video.duration,
            live: false,
        })
        .collect();
    db::upsert_feed_videos(conn, &feed, now).map_err(|err| err.to_string())?;
    for channel in &seed.subscriptions {
        db::stamp_feed_channel(conn, &channel.id, "ok", now).map_err(|err| err.to_string())?;
    }
    let history: Vec<(db::ImportedVideo, i64)> = seed
        .history
        .into_iter()
        .map(|watch| {
            let video = db::ImportedVideo {
                video_id: watch.id,
                title: watch.title,
                channel_id: watch.channel,
                channel_name: watch.channel_name,
                duration: watch.duration,
            };
            (video, watch.watched * 1000)
        })
        .collect();
    db::import_history(conn, &history)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_takes_the_nearest_rank_percentiles() {
        let samples: Vec<f32> = (1..=100).map(|n| n as f32).collect();
        let got = summary(&samples);
        assert_eq!(got.p50, 50.0);
        assert_eq!(got.p95, 95.0);
        assert_eq!(got.mean, 50.5);
        assert_eq!((got.min, got.max), (1.0, 100.0));
        assert_eq!(summary(&[]).p50, 0.0);
    }

    #[test]
    fn only_frames_drawn_while_measuring_are_counted() {
        let ctx = egui::Context::default();
        let mut bench = Bench {
            wanted: 3,
            warmup: Duration::ZERO,
            out: std::env::temp_dir().join("rusttube-bench-test.json"),
            first_update: None,
            startup: None,
            first_frame_unix_ms: None,
            measuring: false,
            last_measured: false,
            measure_start: None,
            update_start: None,
            frame_ms: Vec::new(),
            whole_ms: Vec::new(),
            render_ms: Vec::new(),
            update_ms: Vec::new(),
            done: false,
        };
        // The first frame reports nothing; the cost it reports on the second
        // is its own, drawn while measuring, and so on.
        bench.frame_start(&ctx, None);
        bench.frame_end(&ctx);
        assert!(bench.frame_ms.is_empty());
        for cost in [0.004, 0.005, 0.006] {
            bench.frame_start(&ctx, Some(cost));
            bench.frame_end(&ctx);
        }
        assert_eq!(bench.frame_ms, vec![4.0, 5.0, 6.0]);
        assert!(bench.done, "three frames were asked for");
        // Nothing after the end is counted.
        bench.frame_start(&ctx, Some(0.1));
        assert_eq!(bench.frame_ms.len(), 3);
        let _ = std::fs::remove_file(&bench.out);
    }

    #[test]
    fn the_seed_fills_a_profile_through_the_apps_own_writes() {
        let dir = std::env::temp_dir().join(format!("rusttube-bench-seed-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let seed_path = dir.join("seed.json");
        let text = r#"{"subscriptions":[{"id":"UCSMOQeBJ2RAnuFungnQOxLg","name":"Blender","avatar":""}],
            "feed":[{"id":"aqz-KE-bpKQ","channel":"UCSMOQeBJ2RAnuFungnQOxLg","channel_name":"Blender",
                     "title":"Big Buck Bunny","published":1700000000,"duration":635,"views":1}],
            "history":[{"id":"aqz-KE-bpKQ","channel":"UCSMOQeBJ2RAnuFungnQOxLg","channel_name":"Blender",
                        "title":"Big Buck Bunny","duration":635,"watched":1700000000}]}"#;
        std::fs::write(&seed_path, text).expect("seed file");
        let mut conn = db::open(&dir.join("bench.db")).expect("db");
        seed(&mut conn, &seed_path).expect("seeded");
        assert!(db::is_subscribed(&conn, "UCSMOQeBJ2RAnuFungnQOxLg"));
        assert_eq!(db::list_history(&conn, 10).len(), 1);
        assert!(db::stale_feed_channels(&conn, db::now_ms()).is_empty(), "nothing is due for a refresh");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
