# UnlistD Perf Runbook

Goal: extract maximum performance (startup, playback, memory, cache) without
removing features. Every gain gets a row. Iterate until no wins remain.

Verification loop: `cargo check --workspace` (baseline passes in 1m30s from
cold; incremental ~4s). Release builds: `$env:LIBMPV_DIR = "C:\unlistd-deps\libmpv"; cargo build --release`.

## Baseline (commit 751cc5d, v0.4.10)

| Metric | Value |
|---|---|
| `cargo check --workspace` (cold) | 1m30s |
| `cargo build --release` (with libmpv via MSVC) | 3m47s |
| Startup (sandboxed, median of 5) | TBD |
| Release warnings | 6 (dead code, `src/update.rs` only) |

## Completed changes

### 1. SQLite pragmas (`src/db.rs`, `init`)
Added on top of existing WAL + `synchronous=NORMAL`:
- `cache_size = -32768` (32 MB page cache)
- `temp_store = MEMORY`
- `mmap_size = 536870912`
- `busy_timeout = 5000`

### 2. Settings read batching (`src/db.rs` + `src/app.rs`)
- New `db::all_settings(conn) -> HashMap<String, String>`: one `SELECT key, value FROM settings` scan.
- `App::new`: ~24 individual `get_setting` calls replaced with one scan + a `setting(...)` closure.
- Expected gain: ~23 fewer prepared-statement round trips at startup.

### 3. Thumbnail texture cache eviction (`src/app.rs`, `Thumbs`)
- Map never evicted before: browsing a large library grew GPU memory without bound.
- Now: cap 512 textures, FIFO order queue inside the same mutex, `Some` entries
  evicted first, pending (`None`) markers rotated to the back, stale keys dropped.
- Gain: bounded GPU/RAM footprint for thumbnail cache.

### 4. UI color unification — already satisfied
- Audit: zero hardcoded `Color32` outside `src/theme.rs`. All UI code
  (app.rs, ~1195 uses) goes through theme tokens; 5 appearances ship in
  theme.rs. No changes needed.

### 5. Playback pipeline audit — already tuned (no changes)
- `stream.rs`: `Streams` cache with TTL + in-flight dedup, cached visitor data
  (`warm_visitor_data` spawned at launch), fast innertube path, yt-dlp visionos
  fast path, `UNLISTD_TIMING` instrumentation. Hover prefetch + click dedup means
  one yt-dlp run per video.
- `embed.rs`: mpv created eagerly at launch (`warm()` is a no-op), 256 MiB
  demuxer buffer, 45 s cache, IPC event thread, startup seek hold bounded.
- `player.rs`: external mpv wrapper, warmed at launch. No wins found.

## A/B startup measurements (sandboxed harness, median of 5)

Harness: `C:\unlistd-deps\ab\measure.ps1` — fresh profile via APPDATA/LOCALAPPDATA/
USERPROFILE/HOME redirects, `sync_mode=off`, `UNLISTD_SHOT` + 100 ms delay
first-paint capture, median of 5 process lifetimes. PATH now includes
`C:\unlistd-deps\libmpv` so `libmpv-2.dll` always resolves (an earlier run
without it produced error-dialog runs, e.g. 24.6 s outliers — discarded).

| Binary | Runs (ms) | Median |
|---|---|---|
| Baseline 751cc5d | 1366, 724, 1213, 1169, 1191 | **1191 ms** |
| Optimized (changes 1-2) | 1934, 1306, 1248, 1005, 928 | **1248 ms** |
| Optimized + `gamepad=0` | 1380, 1285, 1073, 1051, 1062 | **1073 ms** |

Read: changes 1-2 are inside noise (~1.2 s floor, variance ±400 ms).
The `gamepad=0` delta (~175 ms) later proved to be noise, not a gilrs cost.

### Stage instrumentation (`UNLISTD_TIMING=1`, 3 runs)

Timings from main start (`main_begin`…`app_new_enter`) and from `App::new`
entry (`db_open`…`new_done`, cumulative). Medians:

| Segment | Time | Notes |
|---|---|---|
| process → `main_begin` | ~14 ms | loader |
| `main_begin` → `app_new_enter` | **~215 ms** | eframe/winit window + GL context |
| `db_open` / `settings_scan` / `gilrs` | ≤ 4 ms each | nothing left to win here |
| player block (`Backend::new` + preview) | **~175–365 ms** | 2× mpv_create+initialize; high run-to-run variance (DLL/codec warm cache) |
| `ensure_loaded`, `new_done` | +1 ms | |
| `new_done` → `capture_done` | ~480–610 ms | first frames + harness 100 ms delay + PNG encode (**harness overhead, not UX**) |
| `capture_done` → `run_native_returned` | ~230 ms | window close + teardown (**harness overhead**) |

So real time-to-first-paint ≈ 215 + ~350 ≈ **0.6 s**; the 1.2 s harness
number adds ~0.7 s of capture/teardown that no user ever pays. Gilrs is
2 ms — the earlier 175 ms `gamepad=0` delta was noise; deferred-gilrs is dead.

Remaining real levers, in order:
1. **mpv init block** (~175–365 ms, variable): move off the critical path.
   `mpv_initialize` needs no GL; only `create_render_context` does, and a
   late render path already exists in `draw()` (`state.ctx.is_null()` →
   create). `Player.inner` is already `Option<Arc<Inner>>`, so a
   background-thread construction with channel delivery fits the design.
2. winit/GL ~215 ms: eframe-internal, not much to cut.

### Finer split of the mpv block (`backend_created` stamp, 3 runs)

| Segment | Time |
|---|---|
| `away_loaded` → `backend_created` (main mpv: create+init+render ctx) | ~97 ms |
| `backend_created` → `players_created` (preview mpv) | ~78 ms |

### Change 7: async mpv warm (the big startup lever)

- `Inner::start` no longer creates the render context: it ran
  `create_render_context` on the main thread during `App::new`. The late
  path in `draw()` already created one on first paint, and `draw` runs
  where a GL context is current.
- `Player::new` / `new_preview` now spawn `Inner::start` on a background
  thread (`mpv` / `mpv-preview`) and return immediately. The finished
  instance arrives over a channel; `Player::poll` (`try_recv`) is called
  at the top of every `&mut` player method and once per frame from
  `App::update` (via `Backend::poll` + `preview.poll`).
- `begin()` blocks up to 5 s for the instance (`await_warm`) — it cannot
  run without mpv, and the wait is normally <200 ms.
- `apply_state` re-applies volume/speed/mute when the instance lands,
  because `Backend::new` sets those right after `new`, before mpv exists.
### Result (median of 5, `measure.ps1`, portable exe)

| Binary | Startup median |
|---|---|
| Baseline (751cc5d) | 1191 ms |
| Optimized, before change 7 | 1248 ms (noise) |
| **Optimized, with change 7** | **677 ms** |

**−514 ms (−43%) vs baseline.** Stage timings: `App::new` 178 ms → **4 ms**
(player block 175 ms → 1 ms); first-frame-to-capture 480–610 ms → ~400 ms
(mpv init now overlaps the first frames). `new_done` at 4 ms from
`App::new` entry; remaining lifetime is eframe/winit (~190 ms) + first
frames + harness capture/teardown (~0.5 s, user never pays it).

Verified: `cargo check` clean (6 pre-existing warnings), screenshot
capture works (76 KB PNG), no render errors.

### Change 8: egui/UI perf audit — measured, no code changes (Dec 2026)

Instrumentation added (all behind env vars, off by default):
- `UNLISTD_FRAME_LOG=1`: per-frame `update` ms + repaint causes + frame
  interval (`input.time` delta = real wall-clock frame time incl. paint).
- `UNLISTD_UI_STRESS=1`: drives the main page ScrollArea
  (`vertical_scroll_offset`, time-based) and repaints every frame, so a
  scrolling list can be measured headlessly. egui 0.32 has no
  `ViewportCommand::Scroll`.
- Probes: `C:\unlistd-deps\ab\scroll-stress.ps1` (median/p95/max of frame
  times, drops 30 warmup frames), `static-page.ps1` (still-page redraw
  count), seeds `seed-history.py` (300), `seed-saved.py` (500),
  `seed-feed.py` (200 feed rows + 17 subs so `list_feed`'s JOIN matches).

Stress-scroll results (continuous scroll, 12 s, sandbox DB):

| Page | Rows | median | p95 | max |
|---|---|---|---|---|
| History | 300 | 2.06 ms | 2.50 | 4.88 |
| Saved | 500 | 2.81 ms | 3.22 | 4.06 |
| Feed (grid + continue-watching) | 200+6 | 0.21 ms | 0.36 | 2.34 |

All 6–80× under the 16.7 ms/frame budget. Frame interval under stress
(3899 frames / 12 s on history) confirms update ms + paint ≈ 3 ms total.

Static pages (`static-page.ps1`, no stress): history / feed / settings all
draw ~4 frames in the first 0.5 s, then **zero repaints for 10 s**. Idle
CPU 0%, working set flat 89.6 MB.

Repaint-path audit (all 59 `request_repaint*` sites in app.rs reviewed):
- Theme `apply()` repaints only on appearance change (theme.rs:81).
- Player: mpv event thread repaints only on real events; non-root viewports
  throttle property-change wakes to 100 ms (embed.rs:1256-1268). Fullscreen
  hint fade wakes only while the pointer moved recently (app.rs:6860-6867).
- Search suggestions: 220 ms debounce, repaint only while query changes.
- Toast: repaints only while the toast is on screen and moving.
- Auto-sync: single `request_repaint_after` per 300 s window.
- Hover prefetch: 140 ms detail / 700 ms preview gates; `prefetch_hover`
  is async and deduped; `sync_hover_preview` wakes at 50/250 ms only while
  a preview is pending.

Considered and rejected (measured, not guessed):
- **Virtualizing history/saved lists**: rows are fixed height (78/66 px) so
  it is tractable, but medians are 2–3 ms — 17% of budget. Refactor risk
  (per-frame `items.clone()` exists because the row loop takes `&mut self`;
  `mem::take` + restore would leak on the early `return` paths) buys
  sub-millisecond gains. Rejected per runbook rule: keep only measurable gains.
- **Per-frame `items.clone()` in `view_history`/`view_saved`** and the
  hover-tuple clone in `sync_hover_preview`: tens of KB / ~30 B per frame,
  unmeasurable at these frame times. Rejected.

Conclusion: UI/egui perf is exhausted at current list caps (300/500/200).
If a future cap raises rows 10×, revisit virtualization with these probes.

### Change 9: `opt-level = 3` release profile (`Cargo.toml`)

The profile had `opt-level = "s"` (size). The app is compute-light but not
zero-compute; same-session A/B (identical sandbox DB, same harness):

| Metric | opt-s | opt-3 | Δ |
|---|---|---|---|
| Startup median (5 runs) | 1022 ms | 1012 ms | noise |
| History scroll median | 2.53 ms | 1.66 ms | **−34%** |
| Saved scroll median | 2.71 ms | 2.20 ms | **−19%** |
| Idle CPU / working set | 0% / 105.6 MB | 0% / 107.3 MB | noise |
| Binary size | 14.2 MB | 18.8 MB | +4.6 MB |

Kept: 20–34% faster UI frames for 4.6 MB on disk. `lto = true`,
`codegen-units = 1`, `strip = true` unchanged. Build time 4m25s (LTO
full rebuild). Warnings unchanged (6 pre-existing).

### Change 10: UI/UX pass (light-mode contrast, window glyphs, field
consistency, notes recovery)

No perf effect by design; logged because the runbook tracks everything
that ships. Correctness/UX items only — nothing removed.

- **On-media colors fixed for light mode.** Anything drawn over a video
  poster or dark scrim now uses `t::ON_MEDIA` (appearance-independent)
  instead of `t::text()`/`t::dim()`, which flipped to near-black on light
  appearances and went dark-on-dark. Sweep: `video_hud` seek tooltip +
  clock/separator/duration, watch-page poster overlays (MPV text,
  Play-in-MPV, starting, upcoming, idle play button), `preview_badge`,
  duration badge, fullscreen "F to exit fullscreen" hint, and
  `away.rs::popped_out_poster`. Now-playing bar and settings cards kept
  appearance-dependent tokens (they sit on surfaces, verified correct).
- **Restore glyph fixed** (`theme.rs::paint_window_glyph`). The back square
  was drawn as a full frame whose right edge and bottom ran through the
  inside of the front square — stray lines across it, read as "weird
  overlapping". Now only the segments clear of the front square are drawn
  (top, right, and the left stub down to the front's top edge).
- **Input fields unified.** Single-line fields were scattered over six
  different margins (10x8, 10x7, 8x6, 8x5, 8x4, default 4x4) and the box
  heights visibly differed page to page. Every single-line `TextEdit` in
  `app.rs` and `app/projects.rs` now uses `t::FIELD_MARGIN` (8x6). The
  multi-line note body keeps its roomier 12x10 writing area on purpose.
- **Notes recovery.** "No notes match." on the Notes page is a dead end
  when a query or tag filter is active; it now offers a "Clear search and
  filters" button that resets both and refilters.

### Change 11: Sidebar toggle stagger fix (docked panel settles instantly)

User report: pressing the show/hide sidebar button "has a UI stagger, it's
not smooth". Measured first: in the sandbox the slide itself is smooth -
frame gaps 3-7 ms, update peak 3.7 ms, 87 frames per slide. The jank is
not dropped frames. Root cause: the docked `side_bar` animates
`SidePanel::left.exact_width`, so the central panel resizes every frame and
every card and text line re-wraps for the whole 260 ms slide (54
`available_width` consumers per page). Mid-slide re-wrap reads as stagger
even at 60 fps, and on a real library the per-frame layout+tessellation is
far heavier than the sandbox's placeholder list.

A translate/clip fix was rejected from the code, not from measurement:
while the panel opens, keeping the centre's right edge fixed forces the
layout width to change (re-wrap), and a fixed layout width instead leaves
a background gap band up to one sidebar-width on the right for the length
of the slide. Both artefacts are visible; neither beats the slide.

Shipped: the top-bar toggle now settles in one step -
`settle_sidebar()` snaps `sidebar_reveal` to its target and disarms the
animation, so the page reflows exactly once, at the click. One reflow beats
fifteen re-wraps. The hover drawer keeps its smooth slide (it floats over
the page and never resizes the centre - the pattern `hover_drawer`'s own
comment documents). Pin/unpin in hover mode was already instant.

Verification: frame log with `UNLISTD_SIDEBAR_TOGGLE_MS=1500` on saved -
zero `[slide]` frames (was 87), app fully idle after the toggle, update
peak 3.7 ms; post-toggle screenshot shows the closed state laid out
full-width, correct. Warnings unchanged (6 pre-existing). The debug hook
now calls `settle_sidebar()` too, so future toggle measurements follow the
shipped path, not the old slide.

### 12. Stuck "Starting…" fix (`src/stream.rs`, `src/app.rs`, `src/sync.rs`)
User-reported: a video opens, sits on "Starting…", and click-spamming the
poster is needed to get it going. Diagnosis found three holes:
- `run_ytdlp_as` was the one yt-dlp call with no timeout: `Command::output()`
  waits forever, so a hung lookup means `resolve` never returns, no
  `Msg::Stream` ever arrives, and "Starting…" stays until the app dies.
  (`video_metadata` and `streamlink_url` already bound their waits.)
- A poster click while "Starting…" only called `toggle_pause`, which does
  nothing to a load in flight - it could never re-kick a stuck start.
- A `pending_play` whose lookup died silently could persist with no
  feedback and no way back.

Shipped:
- `run_ytdlp_as` now spawns through `tools::Job` (kills the whole
  one-file-build process tree) with a 45 s `YTDLP_LIMIT` deadline via
  `tools::wait_until`, reader threads for stdout/stderr, and a plain error
  on timeout - same shape as `video_metadata`.
- `PendingPlay` gains `started_at`; new `rekick_start()` on poster click
  while "Starting…": a stream already cached for the video loads now, a
  start older than `START_WAIT` (20 s) is ended and a fresh one begun, a
  younger start is left alone (its lookup is already running).
- Test `sync::tests::finds_the_newer_cloud_clients_too` was environment-
  fragile: `discover` scans real drive letters on Windows, so any machine
  with Google Drive installed (G:\My Drive here) failed it. The expectation
  now carries drive-letter mounts in picker order. Pre-existing failure on
  this machine, not a regression.

Verification: `cargo test --workspace` 432 + 149 + 11 + 172, 0 failed
(was 1 failed on this machine before the sync test fix). Release build
clean, 6 pre-existing warnings. Playback itself needs a real network;
the timeout/re-kick paths are unit-covered by the existing suite.

### 13. No-picture playback fix — parked load until the render context exists (`src/embed.rs`, `src/app.rs`)

User-reported after the warm-start refactor (change 7): video plays — audio
and progress bar move — but the poster stays on screen, no picture. mpv's
own log pinned it:

```
[ 1.359][f][vo/libmpv] No render context set.
[ 1.360][f][cplayer] Error opening/initializing the selected video_out (--vo) device.
[ 1.360][i][cplayer] Video: no video
[ 1.363][v][libmpv_render] GL_VERSION=...   <- render context 4 ms too late
```

Cause: mpv initializes video output **at file-load time**. The warm-start
change moved `create_render_context` from mpv init (paint thread, GL current)
to the first `draw` — but `draw` only runs once `snapshot.started`, i.e.
after the file already loaded. vo failed for good; audio kept playing.

Shipped:
- `Inner` gains `pending_load`. `load_file` parks the load (video, audio,
  start, preserve-seek) and requests a repaint when the render context does
  not exist yet, instead of handing mpv a file with no vo target.
- `draw` flushes the parked load right after it creates the render context
  (drops the render mutex first; `load_file` takes the same lock).
- The watch page "Starting…" branch now paints the player surface too: its
  callback creates the context on the paint thread, which is what un-parks
  the load. Without it nothing would call `draw` before the first frame.

Verified: Big Buck Bunny (`aqz-KE-bpKQ`) sandbox run, screenshot at 0:39
shows the real video frame (forest scene) replacing the poster, progress
moving. `cargo check --workspace` clean (6 pre-existing warnings); release
build clean, exe 18,811,392 bytes (no size change).

## Pending
- Startup: eframe/winit ~190 ms is framework-internal; exhausted.
- UI/egui: audit closed (change 8). All pages idle at 0 repaints, scroll
  stress ≤ 2.20 ms median after change 9. Nothing left without raising
  list caps.
- Overall: no known remaining levers. Next round needs a new measurement
  dimension (e.g. real-network playback profiling). The user-reported
  sidebar stagger was the jank case; fixed in change 11.

## Build facts (optimized, Dec 2026)
- Portable exe: `target\release\unlistd.exe`, 18.8 MB (+ `libmpv-2.dll`).
  (Was 13.5 MB before change 9's `opt-level = 3`, +4.6 MB there.)
- Release warnings: 6, all pre-existing dead code (`update.rs` ×4,
  `app.rs` `TRAFFIC_HOT_WIDTH`, `sync.rs` `rclone_file`). None new.
- Deferred gilrs init — dropped: measured at 2 ms, the 175 ms delta was noise.
- Post-build binary size + release warning count.