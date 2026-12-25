# UnlistD — Project Brief for Agents

## One-sentence goal
Native Windows/macOS YouTube client that keeps everything local, syncs a single library snapshot across devices, and never sends watch history to YouTube.

## Tech stack
- Language: Rust 1.92+
- UI: egui/eframe (no browser engine)
- Player: libmpv (embedded) + separate mpv.exe process (external mode)
- Database: SQLite via rusqlite (bundled)
- YouTube client: custom JSON client using reqwest + serde (crates/youtube)
- Cast: custom Cast protocol stack (crates/cast)
- Downloads: yt-dlp + ffmpeg (optional, via Streamlink for HLS)
- Build: Cargo workspace; Inno Setup installer

## Workspace layout
```
UnlistD/
├─ src/
│  ├─ main.rs          # entry, window size, icons
│  ├─ app.rs           # entire UI state, routing, backend glue
│  ├─ db.rs            # SQLite schema, sync model, CRUD
│  ├─ embed.rs         # embedded libmpv player
│  ├─ player.rs        # external mpv process wrapper
│  ├─ sync.rs          # library export/import, cloud merge
│  ├─ theme.rs         # color/icon skins
│  └─ tools.rs         # utilities (path, version check)
├─ crates/
│  ├─ youtube/         # YouTube API client & parsing
│  ├─ cast/            # Cast discovery, protocol, relay
├─ docs/
├─ assets/             # fonts, icons, brand assets
├─ scripts/
└─ installer/
```

## Core architecture

### UI (src/app.rs)
- Single egui app with internal state machine.
- Navigation: `Route` enum (Search, Subscriptions, Watch, History, etc.).
- Per-page scroll state, detail cache (5 min), hover prefetch.
- Top chrome bar hides on idle unless pinned.
- Sidebar: normal, hover-reveal, or manual toggle.
- Player bar: persistent when anything plays; supports embedded or external.

### Database (src/db.rs)
- `SYNC_VERSION: u32 = 2`.
- All synced data uses tombstones (`deleted` flag) + `updated_at` for last-write-wins merges.
- Watch stats: keyed by (day, device_id, channel_id); merge takes MAX per row.
- Device ID generated once; partitioned for stats.
- Separate caches for subscriptions feed and podcast episodes.

### YouTube client (crates/youtube/)
- `YouTube` struct holds `Arc<Client>` + `Arc<Session>`.
- Anonymous by default; signed calls only in `account.rs`.
- Request/response parsing via serde.
- ID validators: `is_video_id`, `is_channel_id`, `is_playlist_id`.
- Response caching for watch pages (5 min) to reduce API calls.

### Cast (crates/cast/)
- Discovery: mDNS for `GoogleCast` devices.
- Protocol: encrypted Cast protocol + TLS handshake.
- Relay: Cast device fetches video + thumbnail from a local HTTP server.
- Remote controls playback; app stays the source of truth.

## Data model highlights

### Library (local, SQLite)
- `subscriptions`, `history`, `saved`
- `playlists`, `playlist_items`
- `feed_videos`, `podcast_episodes` (caches)
- `video_notes`, `video_note_pages` (Markdown)
- `summaries`, `video_chats` (AI)
- `downloads` (temp state lives while app runs)

### Sync payload
- `SyncPayload` serializes: subs, history, stats, saved, playlists, feeds, podcasts, settings.
- Written as one JSON file; imported via `import_subscriptions` and `merge` helpers.

## Key design decisions

1. No embedded browser → faster startup, smaller footprint, full control over rendering.
2. Single local library + cloud folder sync → simple, offline-first, no server.
3. Tombstone-based deletes → changes survive merges across machines.
4. Dual player modes → embedded for integration, external for hardware decoding and isolation.
5. Anonymous by default → only YouTube metadata calls; account data lives locally.

## Build & run (Windows)
```powershell
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps build
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps run
```

Requires:
- Rust (stable-x86_64-pc-windows-gnu)
- MinGW (for libmpv linking)
- libmpv headers/libraries
- yt-dlp

## Notable quirks
- Window size stored per-device; default 1200x740.
- Thumbs fetched on-demand, cached via `Thumbs` struct with semaphore-limited concurrency.
- AI summaries use configurable provider (OpenAI, OpenRouter, Groq, or local) + model picker.
- SponsorBlock sends only a hash prefix of the video ID, never the ID itself.

## Open questions / known limits
- macOS build not actively tested; Windows is primary.
- YouTube endpoint changes → app errors until updated; playback often survives.
- Cast device discovery limited to local network.