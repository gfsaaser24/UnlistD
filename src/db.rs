//! Local SQLite storage.
//!
//! Sync design in one paragraph: subscriptions and history are records with an
//! `updated_at` stamp and a `deleted` tombstone, merged last-write-wins per
//! record so deletions propagate across machines. Watch statistics are keyed by
//! (day, device, channel) and every device only ever raises its own counters,
//! so merging takes the maximum per row instead of summing. That makes the merge
//! idempotent: syncing twice, or from three machines at once, never inflates
//! your watch time.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

pub const SYNC_VERSION: u32 = 2;

/// Preferences that follow you to other machines. Device-specific state
/// (volume, player path, sync credentials, device id) deliberately stays local.
pub const SYNCED_SETTINGS: &[&str] = &[
    "region",
    "playback",
    "wide_player",
    "playback_speed",
    "quality",
    "previews",
    "sidebar_visible",
    "sidebar_hover",
    "top_bar_pinned",
    "watch_zoom",
    "anim_speed",
    "history_enabled",
    "autoplay_next",
    // The Views tab: which parts of the pages are shown.
    "view_watch_up_next",
    "view_watch_description",
    "view_watch_comments",
    "view_search_titles",
];

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Subscription {
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub channel_avatar: String,
    #[serde(default)]
    pub subscribed_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct HistoryEntry {
    pub video_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub watched_at: i64,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct WatchStat {
    pub day: String,
    pub device_id: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub seconds: i64,
    #[serde(default)]
    pub videos: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SavedEntry {
    pub video_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub saved_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SearchEntry {
    pub query: String,
    #[serde(default)]
    pub searched_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

/// A timestamped note on a video. Local to this device: notes are for the
/// half-remembered key behind the waterfall, not a shared document.
#[derive(Clone, Debug, Default)]
pub struct VideoNote {
    pub id: String,
    pub seconds: f64,
    pub note: String,
}

/// Which video a note is about, as the page that wrote it knew it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoteVideo {
    pub video_id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
}

/// A video's Markdown note and the tags of its notes. Local to this device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NotePage {
    pub body: String,
    pub tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// What writing a note did.
#[derive(Debug, PartialEq)]
pub enum NoteWrite {
    Stored,
    /// The note and its tags were empty, so nothing is kept of them.
    Removed,
}

/// One row of the Notes page: a video with a Markdown note, moment notes, or
/// both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NotedVideo {
    pub video: NoteVideo,
    pub body: String,
    pub tags: Vec<String>,
    pub moments: i64,
    /// The latest edit of the Markdown note or the newest moment note.
    pub edited_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Playlist {
    pub playlist_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
    /// Computed locally for display; not meaningful in a sync payload.
    #[serde(default)]
    pub item_count: i64,
    /// Computed locally for display; not meaningful in a sync payload.
    #[serde(default)]
    pub watched_count: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PlaylistItem {
    pub playlist_id: String,
    pub video_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

/// A tab of the Subscriptions page that the user made: a name, and the
/// channels in it (`FeedTabChannel`). Synced like a playlist.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct FeedTab {
    pub tab_id: String,
    #[serde(default)]
    pub name: String,
    /// Where the tab sits in the row, lowest first.
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

/// A channel in a tab. The name and avatar are kept because the channel
/// need not be a subscription, so nothing else here may know them.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct FeedTabChannel {
    pub tab_id: String,
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub channel_avatar: String,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

/// Whether a subscription is left out of the "All" feed. The channel stays
/// subscribed and stays in its tabs. Synced like a subscription: showing the
/// channel again keeps the row, with `hidden` false, so that the change
/// survives a merge with a machine that still hides it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct FeedHidden {
    pub channel_id: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub updated_at: i64,
}

/// A podcast the user follows. It is a YouTube playlist marked as a podcast,
/// so `playlist_id` is its id. Kept apart from subscriptions: following a
/// podcast does not subscribe to its channel. Synced like a subscription,
/// with a tombstone for an unfollow.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Podcast {
    pub playlist_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub followed_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

/// One episode of a followed podcast, as the episode cache keeps it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodcastEpisode {
    pub playlist_id: String,
    pub video_id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    /// The podcast's title, filled in when the feed is read.
    pub podcast_title: String,
    /// Unix seconds; 0 when the source gave no date.
    pub published: i64,
    /// False when `published` was worked out from an age such as "5 days ago".
    pub published_exact: bool,
    pub views: u64,
    pub duration: i64,
    /// Where the episode sat in what was fetched, first is 0. Orders episodes
    /// that have the same time, or none.
    pub position: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SyncedSetting {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct SyncPayload {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub generated_at: i64,
    #[serde(default)]
    pub generated_by: String,
    #[serde(default)]
    pub subscriptions: Vec<Subscription>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    #[serde(default)]
    pub watch_stats: Vec<WatchStat>,
    #[serde(default)]
    pub saved: Vec<SavedEntry>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
    #[serde(default)]
    pub playlist_items: Vec<PlaylistItem>,
    #[serde(default)]
    pub searches: Vec<SearchEntry>,
    #[serde(default)]
    pub settings: Vec<SyncedSetting>,
    /// The Subscriptions page's own tabs. A file from a build before them has
    /// neither field and reads as no tabs; a build before them ignores both,
    /// so the format stays 2.
    #[serde(default)]
    pub feed_tabs: Vec<FeedTab>,
    #[serde(default)]
    pub feed_tab_channels: Vec<FeedTabChannel>,
    /// The podcasts followed. A file from a build before them has no such
    /// field and reads as none; the format stays 2, as it did for the tabs.
    #[serde(default)]
    pub podcasts: Vec<Podcast>,
    /// The subscriptions left out of the "All" feed. A file from a build
    /// before them has no such field and reads as none; the format stays 2.
    #[serde(default)]
    pub feed_hidden: Vec<FeedHidden>,
}

#[derive(Serialize, Default, Debug)]
pub struct MergeReport {
    pub records_applied: usize,
    pub subscriptions: usize,
    pub history: usize,
    pub watch_stats: usize,
    pub saved: usize,
    pub playlists: usize,
    pub playlist_items: usize,
    pub searches: usize,
    pub settings: usize,
    pub feed_tabs: usize,
    pub feed_tab_channels: usize,
    pub podcasts: usize,
    pub feed_hidden: usize,
}

/// What importing a list of channels did.
#[derive(Debug, PartialEq)]
pub struct SubscriptionImport {
    /// Channels that are followed now and were not before.
    pub added: usize,
    /// Channels that were followed already, and were left as they are.
    pub already: usize,
}

impl SubscriptionImport {
    /// The line the user reads after an import.
    pub fn summary(&self) -> String {
        format!("{} added, {} already subscribed", self.added, self.already)
    }
}

#[derive(Serialize, Clone)]
pub struct DayStat {
    pub day: String,
    pub seconds: i64,
    pub videos: i64,
}

#[derive(Serialize, Clone)]
pub struct ChannelStat {
    pub channel_id: String,
    pub channel_name: String,
    pub seconds: i64,
    pub videos: i64,
}

#[derive(Serialize, Clone, Default)]
pub struct StatsOverview {
    pub total_seconds: i64,
    pub today_seconds: i64,
    pub week_seconds: i64,
    pub month_seconds: i64,
    pub total_videos: i64,
    pub streak_days: i64,
    pub devices: i64,
    pub daily: Vec<DayStat>,
    pub top_channels: Vec<ChannelStat>,
}

/// One video of the subscriptions feed, as cached.
#[derive(Clone, Debug, Default)]
pub struct FeedVideo {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub channel_name: String,
    /// Unix seconds.
    pub published: i64,
    /// False when `published` was worked out from an age such as "3 weeks ago".
    pub published_exact: bool,
    pub views: u64,
    /// Seconds; 0 when the source did not say.
    pub duration: i64,
    pub live: bool,
}

/// Where a download stands. `Running` and `Queued` only last while the app
/// is open: the next launch turns both into `Interrupted`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

impl DownloadState {
    fn as_str(self) -> &'static str {
        match self {
            DownloadState::Queued => "queued",
            DownloadState::Running => "running",
            DownloadState::Done => "done",
            DownloadState::Failed => "failed",
            DownloadState::Cancelled => "cancelled",
            DownloadState::Interrupted => "interrupted",
        }
    }

    /// A state this build does not know reads as interrupted, which offers
    /// Retry and claims nothing about a file.
    fn from_db(value: &str) -> Self {
        match value {
            "queued" => DownloadState::Queued,
            "running" => DownloadState::Running,
            "done" => DownloadState::Done,
            "failed" => DownloadState::Failed,
            "cancelled" => DownloadState::Cancelled,
            _ => DownloadState::Interrupted,
        }
    }
}

/// One entry of the download list. A video has at most one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    /// Also names the entry's temp folder, so that name never comes from a
    /// title or an id read from a file.
    pub id: i64,
    pub video_id: String,
    pub title: String,
    pub channel_name: String,
    pub state: DownloadState,
    /// The finished file; empty unless the state is `Done`.
    pub file_path: String,
    /// Why it failed; empty unless the state is `Failed`.
    pub error: String,
    pub created_at: i64,
    /// When the state last changed. For a queued entry, when it was queued.
    pub updated_at: i64,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn today_local() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    init(&conn)?;
    Ok(conn)
}

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        -- Per-connection performance pragmas, set on every open:
        -- a 32 MB page cache keeps hot queries (history, feeds, settings) in
        -- memory instead of re-reading pages; temp tables and sorts stay in
        -- RAM; mmap lets the OS serve reads straight from the file cache;
        -- busy_timeout waits out a sync writer instead of failing at once.
        PRAGMA cache_size = -32768;
        PRAGMA temp_store = MEMORY;
        PRAGMA mmap_size = 536870912;
        PRAGMA busy_timeout = 5000;

        CREATE TABLE IF NOT EXISTS settings (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS subscriptions (
            channel_id     TEXT PRIMARY KEY,
            channel_name   TEXT NOT NULL DEFAULT '',
            channel_avatar TEXT NOT NULL DEFAULT '',
            subscribed_at  INTEGER NOT NULL DEFAULT 0,
            updated_at     INTEGER NOT NULL DEFAULT 0,
            deleted        INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS history (
            video_id     TEXT PRIMARY KEY,
            title        TEXT NOT NULL DEFAULT '',
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            duration     INTEGER NOT NULL DEFAULT 0,
            watched_at   INTEGER NOT NULL DEFAULT 0,
            position     INTEGER NOT NULL DEFAULT 0,
            updated_at   INTEGER NOT NULL DEFAULT 0,
            deleted      INTEGER NOT NULL DEFAULT 0
        );

        CREATE INDEX IF NOT EXISTS history_watched ON history(watched_at DESC);

        CREATE TABLE IF NOT EXISTS watch_stats (
            day          TEXT NOT NULL,
            device_id    TEXT NOT NULL,
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            seconds      INTEGER NOT NULL DEFAULT 0,
            videos       INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (day, device_id, channel_id)
        );

        CREATE TABLE IF NOT EXISTS video_watch (
            video_id     TEXT NOT NULL,
            day          TEXT NOT NULL,
            device_id    TEXT NOT NULL,
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            seconds      INTEGER NOT NULL DEFAULT 0,
            videos       INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (video_id, day, device_id)
        );

        CREATE TABLE IF NOT EXISTS saved (
            video_id     TEXT PRIMARY KEY,
            title        TEXT NOT NULL DEFAULT '',
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            duration     INTEGER NOT NULL DEFAULT 0,
            saved_at     INTEGER NOT NULL DEFAULT 0,
            updated_at   INTEGER NOT NULL DEFAULT 0,
            deleted      INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS playlists (
            playlist_id TEXT PRIMARY KEY,
            name        TEXT NOT NULL DEFAULT '',
            created_at  INTEGER NOT NULL DEFAULT 0,
            updated_at  INTEGER NOT NULL DEFAULT 0,
            deleted     INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS playlist_items (
            playlist_id  TEXT NOT NULL,
            video_id     TEXT NOT NULL,
            title        TEXT NOT NULL DEFAULT '',
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            duration     INTEGER NOT NULL DEFAULT 0,
            added_at     INTEGER NOT NULL DEFAULT 0,
            updated_at   INTEGER NOT NULL DEFAULT 0,
            deleted      INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (playlist_id, video_id)
        );

        CREATE TABLE IF NOT EXISTS searches (
            query       TEXT PRIMARY KEY,
            searched_at INTEGER NOT NULL DEFAULT 0,
            updated_at  INTEGER NOT NULL DEFAULT 0,
            deleted     INTEGER NOT NULL DEFAULT 0
        );

        CREATE INDEX IF NOT EXISTS searches_recent ON searches(searched_at DESC);

        CREATE TABLE IF NOT EXISTS video_notes (
            id         TEXT PRIMARY KEY,
            video_id   TEXT NOT NULL,
            seconds    REAL NOT NULL DEFAULT 0,
            note       TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0
        );

        CREATE INDEX IF NOT EXISTS video_notes_video ON video_notes(video_id, seconds);

        -- One Markdown note per video, and the tags of all its notes. Local to
        -- this device, like the moment notes beside it. The title and channel
        -- are kept so the Notes page can show a video that is in neither
        -- history nor Saved. A row whose note was emptied or deleted stays as
        -- a tombstone (deleted = 1, body and tags wiped) holding only that.
        CREATE TABLE IF NOT EXISTS video_note_pages (
            video_id     TEXT PRIMARY KEY,
            title        TEXT NOT NULL DEFAULT '',
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            body         TEXT NOT NULL DEFAULT '',
            tags         TEXT NOT NULL DEFAULT '[]',
            created_at   INTEGER NOT NULL DEFAULT 0,
            updated_at   INTEGER NOT NULL DEFAULT 0,
            deleted      INTEGER NOT NULL DEFAULT 0
        );

        -- Paid-for AI summaries are cached so reopening a walkthrough does not
        -- spend the user's credits again.
        CREATE TABLE IF NOT EXISTS summaries (
            video_id   TEXT PRIMARY KEY,
            text       TEXT NOT NULL,
            model      TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0
        );

        -- The conversation with an AI provider about one video, in order. Kept
        -- on this device only, like summaries and notes: it is never synced.
        CREATE TABLE IF NOT EXISTS video_chats (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            video_id   TEXT NOT NULL,
            provider   TEXT NOT NULL DEFAULT '',
            role       TEXT NOT NULL,
            content    TEXT NOT NULL,
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS video_chats_by_video ON video_chats(video_id, id);

        CREATE TABLE IF NOT EXISTS watch_projects (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS watch_project_videos (
            project TEXT NOT NULL,
            video TEXT NOT NULL,
            card TEXT NOT NULL,
            PRIMARY KEY(project, video)
        );
        CREATE TABLE IF NOT EXISTS watch_project_drafts (
            id INTEGER PRIMARY KEY,
            project TEXT NOT NULL,
            body TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS watch_chat_threads (
            id TEXT PRIMARY KEY,
            scope TEXT NOT NULL,
            name TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS watch_transcripts (
            video TEXT PRIMARY KEY,
            label TEXT NOT NULL,
            body TEXT NOT NULL
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS watch_transcript_search USING fts5(
            video UNINDEXED, body
        );

        -- When each synced preference was last changed here, so a merge can tell
        -- a real edit from another machine's default.
        CREATE TABLE IF NOT EXISTS settings_meta (
            key        TEXT PRIMARY KEY,
            updated_at INTEGER NOT NULL DEFAULT 0
        );

        -- The subscriptions feed as it was last fetched, so the page opens
        -- without asking YouTube. Both tables stay on this device.
        CREATE TABLE IF NOT EXISTS feed_videos (
            video_id        TEXT PRIMARY KEY,
            channel_id      TEXT NOT NULL DEFAULT '',
            title           TEXT NOT NULL DEFAULT '',
            channel_name    TEXT NOT NULL DEFAULT '',
            published       INTEGER NOT NULL DEFAULT 0,
            published_exact INTEGER NOT NULL DEFAULT 0,
            views           INTEGER NOT NULL DEFAULT 0,
            duration        INTEGER NOT NULL DEFAULT 0,
            live            INTEGER NOT NULL DEFAULT 0,
            fetched_at      INTEGER NOT NULL DEFAULT 0
        );

        CREATE INDEX IF NOT EXISTS feed_videos_newest ON feed_videos(published DESC);

        -- When each channel's feed was last asked for, and how that went:
        -- 'ok', 'empty', or the error.
        CREATE TABLE IF NOT EXISTS feed_channels (
            channel_id TEXT PRIMARY KEY,
            fetched_at INTEGER NOT NULL DEFAULT 0,
            result     TEXT NOT NULL DEFAULT ''
        );

        -- The Subscriptions page's own tabs and the channels in each. Synced
        -- like playlists: a removed row stays as a tombstone (deleted = 1). A
        -- channel in a tab need not be a subscription.
        CREATE TABLE IF NOT EXISTS feed_tabs (
            tab_id     TEXT PRIMARY KEY,
            name       TEXT NOT NULL DEFAULT '',
            position   INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted    INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS feed_tab_channels (
            tab_id         TEXT NOT NULL,
            channel_id     TEXT NOT NULL,
            channel_name   TEXT NOT NULL DEFAULT '',
            channel_avatar TEXT NOT NULL DEFAULT '',
            added_at       INTEGER NOT NULL DEFAULT 0,
            updated_at     INTEGER NOT NULL DEFAULT 0,
            deleted        INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (tab_id, channel_id)
        );

        CREATE INDEX IF NOT EXISTS feed_tab_channels_channel ON feed_tab_channels(channel_id);

        -- The subscriptions left out of the "All" feed. Synced: a channel
        -- shown again keeps its row, with hidden = 0.
        CREATE TABLE IF NOT EXISTS feed_hidden (
            channel_id TEXT PRIMARY KEY,
            hidden     INTEGER NOT NULL DEFAULT 1,
            updated_at INTEGER NOT NULL DEFAULT 0
        );

        -- The podcasts followed, apart from subscriptions. Synced like them:
        -- an unfollow stays as a tombstone (deleted = 1).
        CREATE TABLE IF NOT EXISTS podcasts (
            playlist_id  TEXT PRIMARY KEY,
            title        TEXT NOT NULL DEFAULT '',
            channel_id   TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            cover        TEXT NOT NULL DEFAULT '',
            followed_at  INTEGER NOT NULL DEFAULT 0,
            updated_at   INTEGER NOT NULL DEFAULT 0,
            deleted      INTEGER NOT NULL DEFAULT 0
        );

        -- The newest episodes of the followed podcasts as last fetched, and
        -- when each podcast was asked: the New episodes feed. Like the
        -- subscriptions feed's tables, both stay on this device.
        CREATE TABLE IF NOT EXISTS podcast_episodes (
            playlist_id     TEXT NOT NULL,
            video_id        TEXT NOT NULL,
            title           TEXT NOT NULL DEFAULT '',
            channel_id      TEXT NOT NULL DEFAULT '',
            channel_name    TEXT NOT NULL DEFAULT '',
            published       INTEGER NOT NULL DEFAULT 0,
            published_exact INTEGER NOT NULL DEFAULT 0,
            views           INTEGER NOT NULL DEFAULT 0,
            duration        INTEGER NOT NULL DEFAULT 0,
            position        INTEGER NOT NULL DEFAULT 0,
            fetched_at      INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (playlist_id, video_id)
        );

        CREATE INDEX IF NOT EXISTS podcast_episodes_newest ON podcast_episodes(published DESC);

        CREATE TABLE IF NOT EXISTS podcast_fetches (
            playlist_id TEXT PRIMARY KEY,
            fetched_at  INTEGER NOT NULL DEFAULT 0,
            result      TEXT NOT NULL DEFAULT ''
        );

        -- Videos saved to disk, one row per video, and how each download
        -- went. Stays on this device. An id names the entry's temp folder on
        -- disk, so a removed row's id is never given to a later one.
        CREATE TABLE IF NOT EXISTS downloads (
            id           INTEGER PRIMARY KEY AUTOINCREMENT,
            video_id     TEXT NOT NULL UNIQUE,
            title        TEXT NOT NULL DEFAULT '',
            channel_name TEXT NOT NULL DEFAULT '',
            state        TEXT NOT NULL DEFAULT 'queued',
            file_path    TEXT NOT NULL DEFAULT '',
            error        TEXT NOT NULL DEFAULT '',
            created_at   INTEGER NOT NULL DEFAULT 0,
            updated_at   INTEGER NOT NULL DEFAULT 0
        );

        PRAGMA user_version = 2;
        "#,
    )
}

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |row| row.get(0))
        .optional()
        .ok()
        .flatten()
}

/// Every setting in one pass. Startup reads a few dozen keys; one scan of
/// the table beats that many prepared-statement round trips.
pub fn all_settings(conn: &Connection) -> std::collections::HashMap<String, String> {
    let Ok(mut stmt) = conn.prepare("SELECT key, value FROM settings") else {
        return std::collections::HashMap::new();
    };
    let Ok(rows) = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
    else {
        return std::collections::HashMap::new();
    };
    rows.filter_map(Result::ok).collect()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    if SYNCED_SETTINGS.contains(&key) {
        conn.execute(
            "INSERT INTO settings_meta(key, updated_at) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET updated_at = excluded.updated_at",
            params![key, now_ms()],
        )?;
    }
    Ok(())
}

/// Stable per-install identifier used to partition watch statistics.
pub fn device_id(conn: &Connection) -> rusqlite::Result<String> {
    if let Some(existing) = get_setting(conn, "device_id") {
        if !existing.is_empty() {
            return Ok(existing);
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    set_setting(conn, "device_id", &id)?;
    Ok(id)
}

// ---------------------------------------------------------------- subscriptions

pub fn is_subscribed(conn: &Connection, channel_id: &str) -> bool {
    conn.query_row(
        "SELECT deleted FROM subscriptions WHERE channel_id = ?1",
        params![channel_id],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|deleted| deleted == 0)
    .unwrap_or(false)
}

/// Backfill the artwork for a subscription that was saved without one.
pub fn set_subscription_avatar(
    conn: &Connection,
    channel_id: &str,
    avatar: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE subscriptions SET channel_avatar = ?2, updated_at = ?3 \
         WHERE channel_id = ?1",
        params![channel_id, avatar, now_ms()],
    )?;
    Ok(())
}

/// Subscribe or unsubscribe. Unsubscribing writes a tombstone so the change
/// survives a merge with a machine that still has the old record.
pub fn set_subscription(
    conn: &Connection,
    channel_id: &str,
    channel_name: &str,
    channel_avatar: &str,
    subscribe: bool,
) -> rusqlite::Result<bool> {
    let now = now_ms();
    if subscribe {
        conn.execute(
            "INSERT INTO subscriptions(channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted)
             VALUES(?1, ?2, ?3, ?4, ?4, 0)
             ON CONFLICT(channel_id) DO UPDATE SET
                channel_name   = excluded.channel_name,
                channel_avatar = excluded.channel_avatar,
                subscribed_at  = CASE WHEN subscriptions.deleted = 1 THEN excluded.subscribed_at
                                      ELSE subscriptions.subscribed_at END,
                updated_at     = MAX(excluded.updated_at, subscriptions.updated_at + 1),
                deleted        = 0",
            params![channel_id, channel_name, channel_avatar, now],
        )?;
        // A channel subscribed to afresh starts in "All", whatever was chosen
        // for it the last time it was a subscription.
        conn.execute(
            "UPDATE feed_hidden SET hidden = 0, updated_at = MAX(?2, updated_at + 1)
             WHERE channel_id = ?1 AND hidden = 1",
            params![channel_id, now],
        )?;
        Ok(true)
    } else {
        conn.execute(
            // Strictly newer than the row it replaces: an unsubscribe in the same
            // millisecond as the subscribe must still win a last-write-wins merge.
            "UPDATE subscriptions SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
             WHERE channel_id = ?1",
            params![channel_id, now],
        )?;
        Ok(false)
    }
}

pub fn list_subscriptions(conn: &Connection) -> Vec<Subscription> {
    let mut stmt = match conn.prepare(
        "SELECT channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted
         FROM subscriptions WHERE deleted = 0
         ORDER BY channel_name COLLATE NOCASE ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([], |row| {
        Ok(Subscription {
            channel_id: row.get(0)?,
            channel_name: row.get(1)?,
            channel_avatar: row.get(2)?,
            subscribed_at: row.get(3)?,
            updated_at: row.get(4)?,
            deleted: row.get::<_, i64>(5)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Follow every channel of an imported list, given as (channel id, title), in
/// one transaction. A channel that is followed already keeps its row exactly
/// as it is: `set_subscription` would stamp each one as changed and blank the
/// avatar it has. A channel that was unsubscribed is followed again, because
/// the list is what the user asked to bring in, with a stamp newer than the
/// unsubscribe so that a device still holding it does not undo this at the
/// next sync.
pub fn import_subscriptions(
    conn: &mut Connection,
    channels: &[(String, String)],
) -> Result<SubscriptionImport, String> {
    let now = now_ms();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut added = 0;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO subscriptions(channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted)
                 VALUES(?1, ?2, '', ?3, ?3, 0)
                 ON CONFLICT(channel_id) DO UPDATE SET
                    channel_name  = CASE WHEN excluded.channel_name = '' THEN subscriptions.channel_name
                                         ELSE excluded.channel_name END,
                    subscribed_at = excluded.subscribed_at,
                    updated_at    = MAX(excluded.updated_at, subscriptions.updated_at + 1),
                    deleted       = 0
                 WHERE subscriptions.deleted = 1",
            )
            .map_err(|e| e.to_string())?;
        for (channel_id, title) in channels {
            added += stmt.execute(params![channel_id, title, now]).map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(SubscriptionImport { added, already: channels.len() - added })
}

// ------------------------------------------------------------------ feed cache

/// How long a channel's cached feed counts as fresh.
const FEED_FRESH_MS: i64 = 30 * 60_000;

/// Cache what a channel's feed returned. A video seen again keeps one row
/// with the newer numbers. An exact upload time is never replaced by an
/// approximate one, and a known length is never replaced by an unknown one:
/// the two sources each know one of them.
pub fn upsert_feed_videos(
    conn: &Connection,
    videos: &[FeedVideo],
    fetched_at: i64,
) -> rusqlite::Result<()> {
    // One commit for the channel instead of one per video: this runs on the
    // interface thread while a refresh reports its batches.
    let tx = conn.unchecked_transaction()?;
    let mut stmt = tx.prepare(
        "INSERT INTO feed_videos(video_id, channel_id, title, channel_name, published, published_exact, views, duration, live, fetched_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(video_id) DO UPDATE SET
            channel_id      = excluded.channel_id,
            title           = excluded.title,
            channel_name    = excluded.channel_name,
            published       = CASE WHEN feed_videos.published_exact = 1 AND excluded.published_exact = 0
                                   THEN feed_videos.published ELSE excluded.published END,
            published_exact = MAX(feed_videos.published_exact, excluded.published_exact),
            views           = excluded.views,
            duration        = CASE WHEN excluded.duration > 0 THEN excluded.duration
                                   ELSE feed_videos.duration END,
            live            = excluded.live,
            fetched_at      = excluded.fetched_at",
    )?;
    for video in videos {
        stmt.execute(params![
            video.video_id,
            video.channel_id,
            video.title,
            video.channel_name,
            video.published,
            video.published_exact as i64,
            video.views,
            video.duration,
            video.live as i64,
            fetched_at
        ])?;
    }
    drop(stmt);
    tx.commit()
}

/// The channels whose feed is kept: every live subscription and every channel
/// in a live tab. A channel can be in a tab without being subscribed to.
const FOLLOWED_CHANNELS: &str = "SELECT channel_id FROM subscriptions WHERE deleted = 0
     UNION
     SELECT c.channel_id FROM feed_tab_channels c
     JOIN feed_tabs t ON t.tab_id = c.tab_id AND t.deleted = 0
     WHERE c.deleted = 0";

/// The newest cached videos of the channels subscribed to right now: the
/// "All" tab. Joining on live subscriptions hides a channel the moment it is
/// unsubscribed, whether that happened here or arrived through sync, and
/// leaves out a channel that is only in a tab. A subscription hidden from the
/// feed is left out before the limit, so the others fill the page.
pub fn list_feed(conn: &Connection, limit: i64) -> Vec<FeedVideo> {
    read_feed_rows(
        conn,
        "SELECT v.video_id, v.channel_id, v.title, v.channel_name, v.published, v.published_exact, v.views, v.duration, v.live
         FROM feed_videos v
         JOIN subscriptions s ON s.channel_id = v.channel_id AND s.deleted = 0
         WHERE v.channel_id NOT IN (SELECT channel_id FROM feed_hidden WHERE hidden = 1)
         ORDER BY v.published DESC, v.video_id ASC LIMIT ?1",
        params![limit],
    )
}

/// Leave a channel out of the "All" feed, or show it there again. The
/// subscription and the channel's tabs are not touched, and its feed is still
/// fetched, so showing it again needs no refresh.
pub fn set_feed_hidden(conn: &Connection, channel_id: &str, hidden: bool) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO feed_hidden(channel_id, hidden, updated_at) VALUES(?1, ?2, ?3)
         ON CONFLICT(channel_id) DO UPDATE SET
            hidden     = excluded.hidden,
            updated_at = MAX(excluded.updated_at, feed_hidden.updated_at + 1)",
        params![channel_id, hidden as i64, now_ms()],
    )?;
    Ok(())
}

/// The subscriptions left out of the "All" feed.
pub fn feed_hidden_channels(conn: &Connection) -> HashSet<String> {
    read_ids(
        conn,
        "SELECT h.channel_id FROM feed_hidden h
         JOIN subscriptions s ON s.channel_id = h.channel_id AND s.deleted = 0
         WHERE h.hidden = 1",
        [],
    )
    .into_iter()
    .collect()
}

/// The newest cached videos of one tab's channels. The tab is filtered in the
/// query, before the limit, so a quiet tab still shows its own newest videos
/// however busy the other channels are.
pub fn list_tab_feed(conn: &Connection, tab_id: &str, limit: i64) -> Vec<FeedVideo> {
    read_feed_rows(
        conn,
        "SELECT v.video_id, v.channel_id, v.title, v.channel_name, v.published, v.published_exact, v.views, v.duration, v.live
         FROM feed_videos v
         JOIN feed_tab_channels c ON c.channel_id = v.channel_id AND c.tab_id = ?1 AND c.deleted = 0
         ORDER BY v.published DESC, v.video_id ASC LIMIT ?2",
        params![tab_id, limit],
    )
}

fn read_feed_rows(conn: &Connection, sql: &str, args: impl rusqlite::Params) -> Vec<FeedVideo> {
    let mut stmt = match conn.prepare(sql) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(args, |row| {
        Ok(FeedVideo {
            video_id: row.get(0)?,
            channel_id: row.get(1)?,
            title: row.get(2)?,
            channel_name: row.get(3)?,
            published: row.get(4)?,
            published_exact: row.get::<_, i64>(5)? != 0,
            views: row.get(6)?,
            duration: row.get(7)?,
            live: row.get::<_, i64>(8)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Every channel whose feed is kept: subscribed, or in a tab. What the
/// Refresh button of "All" asks for.
pub fn followed_feed_channels(conn: &Connection) -> Vec<String> {
    read_ids(conn, &format!("{FOLLOWED_CHANNELS} ORDER BY channel_id"), [])
}

/// Followed channels whose feed is due: never asked for, or last asked for
/// more than half an hour before `now`. A channel that failed or had nothing
/// to show was still asked, so it waits like the others.
pub fn stale_feed_channels(conn: &Connection, now: i64) -> Vec<String> {
    feed_channels_fetched_before(conn, now - FEED_FRESH_MS)
}

/// Followed channels whose feed was never asked for.
pub fn unfetched_feed_channels(conn: &Connection) -> Vec<String> {
    feed_channels_fetched_before(conn, i64::MIN)
}

/// The channels of one tab whose feed was never asked for. Selecting a tab
/// that has any starts a refresh of the never-asked channels, and nothing
/// else is asked again.
pub fn unfetched_tab_channels(conn: &Connection, tab_id: &str) -> Vec<String> {
    read_ids(
        conn,
        "SELECT c.channel_id FROM feed_tab_channels c
         LEFT JOIN feed_channels f ON f.channel_id = c.channel_id
         WHERE c.tab_id = ?1 AND c.deleted = 0 AND f.channel_id IS NULL
         ORDER BY c.channel_id",
        params![tab_id],
    )
}

/// Never-asked channels first, then the one asked longest ago.
fn feed_channels_fetched_before(conn: &Connection, before: i64) -> Vec<String> {
    read_ids(
        conn,
        &format!(
            "SELECT s.channel_id FROM ({FOLLOWED_CHANNELS}) s
             LEFT JOIN feed_channels c ON c.channel_id = s.channel_id
             WHERE c.channel_id IS NULL OR c.fetched_at < ?1
             ORDER BY c.fetched_at IS NOT NULL, c.fetched_at ASC, s.channel_id ASC"
        ),
        params![before],
    )
}

fn read_ids(conn: &Connection, sql: &str, args: impl rusqlite::Params) -> Vec<String> {
    let mut stmt = match conn.prepare(sql) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(args, |row| row.get(0));
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Record that a channel's feed was asked for at `fetched_at` and how it
/// went: `ok`, `empty`, or the error.
pub fn stamp_feed_channel(
    conn: &Connection,
    channel_id: &str,
    result: &str,
    fetched_at: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO feed_channels(channel_id, fetched_at, result) VALUES(?1, ?2, ?3)
         ON CONFLICT(channel_id) DO UPDATE SET
            fetched_at = excluded.fetched_at,
            result     = excluded.result",
        params![channel_id, fetched_at, result],
    )?;
    Ok(())
}

/// Forget the cached feed of every channel that is neither subscribed to nor
/// in a tab. Its stamp goes too, so following it again fetches it at once.
pub fn prune_feed(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(&format!(
        "DELETE FROM feed_videos WHERE channel_id NOT IN ({FOLLOWED_CHANNELS});
         DELETE FROM feed_channels WHERE channel_id NOT IN ({FOLLOWED_CHANNELS});"
    ))
}

// -------------------------------------------------------------------- podcasts

/// How many episodes of one podcast the cache keeps: more than the feed would
/// ever show of it.
const PODCAST_EPISODES_KEPT: i64 = 50;

/// Follow or unfollow a podcast. Unfollowing writes a tombstone, as
/// unsubscribing does, so the change survives a merge with a machine that
/// still follows it. Following again counts from now. Subscriptions are not
/// touched either way.
pub fn set_podcast_follow(conn: &Connection, podcast: &Podcast, follow: bool) -> rusqlite::Result<()> {
    let now = now_ms();
    if follow {
        conn.execute(
            "INSERT INTO podcasts(playlist_id, title, channel_id, channel_name, cover, followed_at, updated_at, deleted)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?6, 0)
             ON CONFLICT(playlist_id) DO UPDATE SET
                title        = CASE WHEN excluded.title = '' THEN podcasts.title ELSE excluded.title END,
                channel_id   = CASE WHEN excluded.channel_id = '' THEN podcasts.channel_id ELSE excluded.channel_id END,
                channel_name = CASE WHEN excluded.channel_name = '' THEN podcasts.channel_name
                                    ELSE excluded.channel_name END,
                cover        = CASE WHEN excluded.cover = '' THEN podcasts.cover ELSE excluded.cover END,
                followed_at  = CASE WHEN podcasts.deleted = 1 THEN excluded.followed_at ELSE podcasts.followed_at END,
                updated_at   = MAX(excluded.updated_at, podcasts.updated_at + 1),
                deleted      = 0",
            params![podcast.playlist_id, podcast.title, podcast.channel_id, podcast.channel_name, podcast.cover, now],
        )?;
    } else {
        // Strictly newer than the row it replaces, as for an unsubscribe.
        conn.execute(
            "UPDATE podcasts SET deleted = 1, updated_at = MAX(?2, updated_at + 1) WHERE playlist_id = ?1",
            params![podcast.playlist_id, now],
        )?;
    }
    Ok(())
}

/// The podcasts followed, the newest follow first.
pub fn list_podcasts(conn: &Connection) -> Vec<Podcast> {
    let mut stmt = match conn.prepare(
        "SELECT playlist_id, title, channel_id, channel_name, cover, followed_at, updated_at, deleted
         FROM podcasts WHERE deleted = 0
         ORDER BY followed_at DESC, playlist_id ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([], read_podcast);
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

fn read_podcast(row: &rusqlite::Row) -> rusqlite::Result<Podcast> {
    Ok(Podcast {
        playlist_id: row.get(0)?,
        title: row.get(1)?,
        channel_id: row.get(2)?,
        channel_name: row.get(3)?,
        cover: row.get(4)?,
        followed_at: row.get(5)?,
        updated_at: row.get(6)?,
        deleted: row.get::<_, i64>(7)? != 0,
    })
}

/// Cache what a podcast's feed returned. An episode seen again keeps one row
/// with the newer numbers; an exact time is never replaced by one worked out
/// from an age, and a known length never by an unknown one.
pub fn upsert_podcast_episodes(
    conn: &Connection,
    episodes: &[PodcastEpisode],
    fetched_at: i64,
) -> rusqlite::Result<()> {
    // One commit per podcast: this runs on the interface thread.
    let tx = conn.unchecked_transaction()?;
    let mut stmt = tx.prepare(
        "INSERT INTO podcast_episodes(playlist_id, video_id, title, channel_id, channel_name, published,
                                      published_exact, views, duration, position, fetched_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(playlist_id, video_id) DO UPDATE SET
            title           = excluded.title,
            channel_id      = excluded.channel_id,
            channel_name    = excluded.channel_name,
            published       = CASE WHEN podcast_episodes.published_exact = 1 AND excluded.published_exact = 0
                                   THEN podcast_episodes.published ELSE excluded.published END,
            published_exact = MAX(podcast_episodes.published_exact, excluded.published_exact),
            views           = excluded.views,
            duration        = CASE WHEN excluded.duration > 0 THEN excluded.duration
                                   ELSE podcast_episodes.duration END,
            position        = excluded.position,
            fetched_at      = excluded.fetched_at",
    )?;
    for episode in episodes {
        stmt.execute(params![
            episode.playlist_id,
            episode.video_id,
            episode.title,
            episode.channel_id,
            episode.channel_name,
            episode.published,
            episode.published_exact as i64,
            episode.views,
            episode.duration,
            episode.position,
            fetched_at
        ])?;
    }
    drop(stmt);
    tx.commit()
}

/// Record that a podcast's feed was asked for at `fetched_at` and how it went:
/// `ok`, `empty`, or the error. The episodes cached earlier stay.
pub fn stamp_podcast(conn: &Connection, playlist_id: &str, result: &str, fetched_at: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO podcast_fetches(playlist_id, fetched_at, result) VALUES(?1, ?2, ?3)
         ON CONFLICT(playlist_id) DO UPDATE SET fetched_at = excluded.fetched_at, result = excluded.result",
        params![playlist_id, fetched_at, result],
    )?;
    Ok(())
}

/// The newest cached episodes of the podcasts followed right now, newest
/// first across them. Episodes without a date go last, in the order they were
/// fetched in.
pub fn list_podcast_feed(conn: &Connection, limit: i64) -> Vec<PodcastEpisode> {
    let mut stmt = match conn.prepare(
        "SELECT e.playlist_id, e.video_id, e.title, e.channel_id, e.channel_name, p.title,
                e.published, e.published_exact, e.views, e.duration, e.position
         FROM podcast_episodes e
         JOIN podcasts p ON p.playlist_id = e.playlist_id AND p.deleted = 0
         ORDER BY e.published = 0, e.published DESC, e.position ASC, e.playlist_id ASC LIMIT ?1",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![limit], |row| {
        Ok(PodcastEpisode {
            playlist_id: row.get(0)?,
            video_id: row.get(1)?,
            title: row.get(2)?,
            channel_id: row.get(3)?,
            channel_name: row.get(4)?,
            podcast_title: row.get(5)?,
            published: row.get(6)?,
            published_exact: row.get::<_, i64>(7)? != 0,
            views: row.get(8)?,
            duration: row.get(9)?,
            position: row.get(10)?,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Followed podcasts whose episodes are due: never asked for, or last asked
/// more than half an hour before `now`, as for the channels of the
/// subscriptions feed. Never-asked first, then the one asked longest ago.
pub fn stale_podcasts(conn: &Connection, now: i64) -> Vec<String> {
    podcasts_fetched_before(conn, now - FEED_FRESH_MS)
}

/// Every followed podcast: what the Refresh button asks for.
pub fn followed_podcasts(conn: &Connection) -> Vec<String> {
    podcasts_fetched_before(conn, i64::MAX)
}

/// Followed podcasts never asked for: one just followed, or arrived by sync.
pub fn unfetched_podcasts(conn: &Connection) -> Vec<String> {
    podcasts_fetched_before(conn, i64::MIN)
}

fn podcasts_fetched_before(conn: &Connection, before: i64) -> Vec<String> {
    read_ids(
        conn,
        "SELECT p.playlist_id FROM podcasts p
         LEFT JOIN podcast_fetches f ON f.playlist_id = p.playlist_id
         WHERE p.deleted = 0 AND (f.playlist_id IS NULL OR f.fetched_at < ?1)
         ORDER BY f.fetched_at IS NOT NULL, f.fetched_at ASC, p.playlist_id ASC",
        params![before],
    )
}

/// Forget the episodes and the stamp of every podcast no longer followed, so
/// following it again fetches it at once, and all but the newest episodes of
/// each one still followed.
pub fn prune_podcast_episodes(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(&format!(
        "DELETE FROM podcast_episodes
         WHERE playlist_id NOT IN (SELECT playlist_id FROM podcasts WHERE deleted = 0);
         DELETE FROM podcast_fetches
         WHERE playlist_id NOT IN (SELECT playlist_id FROM podcasts WHERE deleted = 0);
         DELETE FROM podcast_episodes WHERE rowid IN (
             SELECT rowid FROM (
                 SELECT rowid, ROW_NUMBER() OVER (
                     PARTITION BY playlist_id ORDER BY published = 0, published DESC, position ASC
                 ) AS place
                 FROM podcast_episodes
             ) WHERE place > {PODCAST_EPISODES_KEPT}
         );"
    ))
}

// ------------------------------------------------------------------- feed tabs

/// The longest name a tab may have, in characters: a name is a chip in a row.
pub const FEED_TAB_NAME_MAX: usize = 40;

/// The tabs that are not deleted, in the order of the row.
pub fn list_feed_tabs(conn: &Connection) -> Vec<FeedTab> {
    let mut stmt = match conn.prepare(
        "SELECT tab_id, name, position, created_at, updated_at, deleted
         FROM feed_tabs WHERE deleted = 0
         ORDER BY position ASC, created_at ASC, tab_id ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([], |row| {
        Ok(FeedTab {
            tab_id: row.get(0)?,
            name: row.get(1)?,
            position: row.get(2)?,
            created_at: row.get(3)?,
            updated_at: row.get(4)?,
            deleted: row.get::<_, i64>(5)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// The name a tab would get, trimmed, or the one line that says why it may
/// not have it: empty, too long, or the name of another tab (letter case
/// aside). `except` is the tab being renamed, which may keep its own name.
pub fn check_feed_tab_name(conn: &Connection, name: &str, except: Option<&str>) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the tab a name".into());
    }
    if name.chars().count() > FEED_TAB_NAME_MAX {
        return Err(format!("Keep the name to {FEED_TAB_NAME_MAX} characters"));
    }
    // Compared here rather than in SQL: NOCASE only folds ASCII letters.
    let folded = name.to_lowercase();
    let taken = list_feed_tabs(conn)
        .iter()
        .any(|tab| Some(tab.tab_id.as_str()) != except && tab.name.trim().to_lowercase() == folded);
    if taken {
        return Err(format!("There is already a tab called {name}"));
    }
    Ok(name.to_string())
}

/// Make a tab at the end of the row. Returns it, or why it was refused.
pub fn create_feed_tab(conn: &Connection, name: &str) -> Result<FeedTab, String> {
    let name = check_feed_tab_name(conn, name, None)?;
    let position = list_feed_tabs(conn).last().map_or(0, |tab| tab.position + 1);
    let now = now_ms();
    let tab = FeedTab {
        tab_id: uuid::Uuid::new_v4().to_string(),
        name,
        position,
        created_at: now,
        updated_at: now,
        deleted: false,
    };
    conn.execute(
        "INSERT INTO feed_tabs(tab_id, name, position, created_at, updated_at, deleted)
         VALUES(?1, ?2, ?3, ?4, ?4, 0)",
        params![tab.tab_id, tab.name, tab.position, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(tab)
}

pub fn rename_feed_tab(conn: &Connection, tab_id: &str, name: &str) -> Result<(), String> {
    let name = check_feed_tab_name(conn, name, Some(tab_id))?;
    conn.execute(
        "UPDATE feed_tabs SET name = ?2, updated_at = MAX(?3, updated_at + 1)
         WHERE tab_id = ?1 AND deleted = 0",
        params![tab_id, name, now_ms()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Move a tab one place left (`step` -1) or right (+1). At an end it stays.
/// The row is numbered afresh first, because two devices can each make a tab
/// at the same position; only the rows whose position changes are stamped.
pub fn move_feed_tab(conn: &Connection, tab_id: &str, step: i64) -> Result<(), String> {
    let mut order: Vec<String> = list_feed_tabs(conn).into_iter().map(|tab| tab.tab_id).collect();
    let Some(from) = order.iter().position(|id| id == tab_id) else {
        return Err("That tab is gone".into());
    };
    let to = from as i64 + step;
    if to < 0 || to >= order.len() as i64 {
        return Ok(());
    }
    order.swap(from, to as usize);
    let now = now_ms();
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for (position, id) in order.iter().enumerate() {
        tx.execute(
            "UPDATE feed_tabs SET position = ?2, updated_at = MAX(?3, updated_at + 1)
             WHERE tab_id = ?1 AND position <> ?2",
            params![id, position as i64, now],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Delete a tab and, with it, its list of channels. Subscriptions are not
/// touched: a tab only groups channels.
pub fn delete_feed_tab(conn: &Connection, tab_id: &str) -> rusqlite::Result<()> {
    let now = now_ms();
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE feed_tabs SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
         WHERE tab_id = ?1",
        params![tab_id, now],
    )?;
    tx.execute(
        "UPDATE feed_tab_channels SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
         WHERE tab_id = ?1 AND deleted = 0",
        params![tab_id, now],
    )?;
    tx.commit()
}

/// Put a channel in a tab (`inside`) or take it out, which leaves a
/// tombstone. Subscriptions are not touched.
pub fn set_feed_tab_channel(
    conn: &Connection,
    tab_id: &str,
    channel_id: &str,
    channel_name: &str,
    channel_avatar: &str,
    inside: bool,
) -> rusqlite::Result<()> {
    let now = now_ms();
    if inside {
        conn.execute(
            "INSERT INTO feed_tab_channels(tab_id, channel_id, channel_name, channel_avatar, added_at, updated_at, deleted)
             VALUES(?1, ?2, ?3, ?4, ?5, ?5, 0)
             ON CONFLICT(tab_id, channel_id) DO UPDATE SET
                channel_name   = CASE WHEN excluded.channel_name = '' THEN feed_tab_channels.channel_name
                                      ELSE excluded.channel_name END,
                channel_avatar = CASE WHEN excluded.channel_avatar = '' THEN feed_tab_channels.channel_avatar
                                      ELSE excluded.channel_avatar END,
                added_at       = CASE WHEN feed_tab_channels.deleted = 1 THEN excluded.added_at
                                      ELSE feed_tab_channels.added_at END,
                updated_at     = MAX(excluded.updated_at, feed_tab_channels.updated_at + 1),
                deleted        = 0",
            params![tab_id, channel_id, channel_name, channel_avatar, now],
        )?;
    } else {
        conn.execute(
            "UPDATE feed_tab_channels SET deleted = 1, updated_at = MAX(?3, updated_at + 1)
             WHERE tab_id = ?1 AND channel_id = ?2",
            params![tab_id, channel_id, now],
        )?;
    }
    Ok(())
}

/// The channels in a tab, by name.
pub fn list_feed_tab_channels(conn: &Connection, tab_id: &str) -> Vec<FeedTabChannel> {
    let mut stmt = match conn.prepare(
        "SELECT tab_id, channel_id, channel_name, channel_avatar, added_at, updated_at, deleted
         FROM feed_tab_channels WHERE tab_id = ?1 AND deleted = 0
         ORDER BY channel_name COLLATE NOCASE ASC, channel_id ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![tab_id], |row| {
        Ok(FeedTabChannel {
            tab_id: row.get(0)?,
            channel_id: row.get(1)?,
            channel_name: row.get(2)?,
            channel_avatar: row.get(3)?,
            added_at: row.get(4)?,
            updated_at: row.get(5)?,
            deleted: row.get::<_, i64>(6)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// The live tabs a channel is in.
pub fn feed_tabs_of_channel(conn: &Connection, channel_id: &str) -> Vec<String> {
    read_ids(
        conn,
        "SELECT c.tab_id FROM feed_tab_channels c
         JOIN feed_tabs t ON t.tab_id = c.tab_id AND t.deleted = 0
         WHERE c.channel_id = ?1 AND c.deleted = 0
         ORDER BY t.position, t.created_at",
        params![channel_id],
    )
}

/// Fill in the avatar of a channel in tabs that was put there without one.
/// Rows that have one keep it.
pub fn set_feed_tab_channel_avatar(conn: &Connection, channel_id: &str, avatar: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE feed_tab_channels SET channel_avatar = ?2, updated_at = MAX(?3, updated_at + 1)
         WHERE channel_id = ?1 AND channel_avatar = '' AND deleted = 0",
        params![channel_id, avatar, now_ms()],
    )
}

// ------------------------------------------------------------------- downloads

/// Put a video in the download queue. A video seen for the first time gets a
/// row; one whose download ended, however it ended, goes back to queued in the
/// row it has. False when the video is already waiting or downloading, and
/// nothing changed.
pub fn queue_download(
    conn: &Connection,
    video_id: &str,
    title: &str,
    channel_name: &str,
    now: i64,
) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "INSERT INTO downloads(video_id, title, channel_name, state, created_at, updated_at)
         VALUES(?1, ?2, ?3, 'queued', ?4, ?4)
         ON CONFLICT(video_id) DO UPDATE SET
            title        = excluded.title,
            channel_name = excluded.channel_name,
            state        = 'queued',
            file_path    = '',
            error        = '',
            updated_at   = excluded.updated_at
         WHERE downloads.state NOT IN ('queued', 'running')",
        params![video_id, title, channel_name, now],
    )?;
    Ok(changed > 0)
}

/// The whole download list, newest entry first.
pub fn list_downloads(conn: &Connection) -> Vec<Download> {
    let mut stmt = match conn.prepare(
        "SELECT id, video_id, title, channel_name, state, file_path, error, created_at, updated_at
         FROM downloads ORDER BY created_at DESC, id DESC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([], |row| {
        Ok(Download {
            id: row.get(0)?,
            video_id: row.get(1)?,
            title: row.get(2)?,
            channel_name: row.get(3)?,
            state: DownloadState::from_db(&row.get::<_, String>(4)?),
            file_path: row.get(5)?,
            error: row.get(6)?,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Record where a download stands now, with the file it produced or the reason
/// it failed. Both are empty for every other state.
pub fn set_download_state(
    conn: &Connection,
    id: i64,
    state: DownloadState,
    file_path: &str,
    error: &str,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE downloads SET state = ?2, file_path = ?3, error = ?4, updated_at = ?5 WHERE id = ?1",
        params![id, state.as_str(), file_path, error, now],
    )?;
    Ok(())
}

/// At launch nothing is downloading: whatever the last session left waiting
/// or running was cut short when it ended.
pub fn interrupt_downloads(conn: &Connection, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE downloads SET
            state = CASE WHEN state = 'running' AND file_path <> '' THEN 'done' ELSE 'interrupted' END,
            error = CASE WHEN state = 'running' AND file_path <> '' THEN 'Cloud upload was interrupted.' ELSE error END,
            updated_at = ?1 WHERE state IN ('queued', 'running')",
        params![now],
    )?;
    Ok(())
}

/// Take a finished entry off the list. The file it saved is not touched.
pub fn remove_download(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM downloads WHERE id = ?1 AND state NOT IN ('queued', 'running')",
        params![id],
    )?;
    Ok(())
}

// --------------------------------------------------------------------- history

pub struct WatchUpdate<'a> {
    pub video_id: &'a str,
    pub title: &'a str,
    pub channel_id: &'a str,
    pub channel_name: &'a str,
    pub duration: i64,
    pub position: i64,
    pub seconds: i64,
    pub new_view: bool,
}

pub fn record_watch(conn: &Connection, update: &WatchUpdate<'_>) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO history(video_id, title, channel_id, channel_name, duration, watched_at, position, updated_at, deleted)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, 0)
         ON CONFLICT(video_id) DO UPDATE SET
            title        = CASE WHEN excluded.title <> '' THEN excluded.title ELSE history.title END,
            channel_id   = CASE WHEN excluded.channel_id <> '' THEN excluded.channel_id
                                ELSE history.channel_id END,
            channel_name = CASE WHEN excluded.channel_name <> '' THEN excluded.channel_name
                                ELSE history.channel_name END,
            duration     = CASE WHEN excluded.duration > 0 THEN excluded.duration ELSE history.duration END,
            watched_at   = excluded.watched_at,
            position     = excluded.position,
            updated_at   = MAX(excluded.updated_at, history.updated_at + 1),
            deleted      = 0",
        params![
            update.video_id,
            update.title,
            update.channel_id,
            update.channel_name,
            update.duration,
            now,
            update.position
        ],
    )?;

    if update.seconds > 0 || update.new_view {
        let seconds = update.seconds.max(0);
        let videos = if update.new_view { 1 } else { 0 };
        let day = today_local();
        let device = device_id(conn)?;
        conn.execute(
            "INSERT INTO watch_stats(day, device_id, channel_id, channel_name, seconds, videos)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(day, device_id, channel_id) DO UPDATE SET
                seconds      = watch_stats.seconds + excluded.seconds,
                videos       = watch_stats.videos + excluded.videos,
                channel_name = CASE WHEN excluded.channel_name <> '' THEN excluded.channel_name
                                    ELSE watch_stats.channel_name END",
            params![
                &day,
                &device,
                update.channel_id,
                update.channel_name,
                seconds,
                videos
            ],
        )?;
        // Per-video copy of this device's contribution, so deleting the video
        // from history can take exactly that time back out of the totals.
        conn.execute(
            "INSERT INTO video_watch(video_id, day, device_id, channel_id, channel_name, seconds, videos)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(video_id, day, device_id) DO UPDATE SET
                seconds      = video_watch.seconds + excluded.seconds,
                videos       = video_watch.videos + excluded.videos,
                channel_name = CASE WHEN excluded.channel_name <> '' THEN excluded.channel_name
                                    ELSE video_watch.channel_name END",
            params![
                update.video_id,
                &day,
                &device,
                update.channel_id,
                update.channel_name,
                seconds,
                videos
            ],
        )?;
    }
    Ok(())
}

pub fn history_position(conn: &Connection, video_id: &str) -> i64 {
    conn.query_row(
        "SELECT position FROM history WHERE video_id = ?1 AND deleted = 0",
        params![video_id],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(0)
}

/// The length history keeps for a video, 0 when it has none. A card from the
/// subscriptions feed or the library does not know its length; history does
/// once the video has played.
pub fn history_duration(conn: &Connection, video_id: &str) -> i64 {
    conn.query_row(
        "SELECT duration FROM history WHERE video_id = ?1 AND deleted = 0",
        params![video_id],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(0)
}

/// History entries with a real, unfinished position. Used by the Continue
/// watching shelf on Subscriptions.
pub fn continue_watching(conn: &Connection, limit: i64) -> Vec<HistoryEntry> {
    let mut stmt = match conn.prepare(
        "SELECT video_id, title, channel_id, channel_name, duration, watched_at, position, updated_at, deleted
         FROM history WHERE deleted = 0 AND position > 30
           AND (duration <= 0 OR position < duration - 30)
         ORDER BY watched_at DESC LIMIT ?1",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![limit], |row| {
        Ok(HistoryEntry {
            video_id: row.get(0)?,
            title: row.get(1)?,
            channel_id: row.get(2)?,
            channel_name: row.get(3)?,
            duration: row.get(4)?,
            watched_at: row.get(5)?,
            position: row.get(6)?,
            updated_at: row.get(7)?,
            deleted: row.get::<_, i64>(8)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Videos considered watched: past 90% or past the last 15 seconds. A video
/// with no known duration counts once there is a position at all.
pub fn completed_video_ids(conn: &Connection) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT video_id FROM history WHERE deleted = 0 AND position > 0
           AND (duration <= 0 OR position >= duration - 15 OR position * 10 >= duration * 9)",
    ) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
        for id in rows.flatten() {
            out.insert(id);
        }
    }
    out
}

pub fn list_history(conn: &Connection, limit: i64) -> Vec<HistoryEntry> {
    let mut stmt = match conn.prepare(
        "SELECT video_id, title, channel_id, channel_name, duration, watched_at, position, updated_at, deleted
         FROM history WHERE deleted = 0
         ORDER BY watched_at DESC LIMIT ?1",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![limit], |row| {
        Ok(HistoryEntry {
            video_id: row.get(0)?,
            title: row.get(1)?,
            channel_id: row.get(2)?,
            channel_name: row.get(3)?,
            duration: row.get(4)?,
            watched_at: row.get(5)?,
            position: row.get(6)?,
            updated_at: row.get(7)?,
            deleted: row.get::<_, i64>(8)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

pub fn delete_history_item(conn: &Connection, video_id: &str) -> rusqlite::Result<()> {
    let device = device_id(conn)?;
    let rows: Vec<(String, String, i64, i64)> = match conn.prepare(
        "SELECT day, channel_id, seconds, videos FROM video_watch
         WHERE video_id = ?1 AND device_id = ?2",
    ) {
        Ok(mut stmt) => stmt
            .query_map(params![video_id, &device], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    for (day, channel_id, seconds, videos) in rows {
        conn.execute(
            "UPDATE watch_stats
             SET seconds = MAX(seconds - ?4, 0), videos = MAX(videos - ?5, 0)
             WHERE day = ?1 AND device_id = ?2 AND channel_id = ?3",
            params![day, &device, channel_id, seconds, videos],
        )?;
    }
    conn.execute(
        "DELETE FROM watch_stats WHERE seconds <= 0 AND videos <= 0",
        [],
    )?;
    conn.execute(
        "DELETE FROM video_watch WHERE video_id = ?1 AND device_id = ?2",
        params![video_id, &device],
    )?;
    conn.execute(
        "UPDATE history SET deleted = 1, updated_at = ?2 WHERE video_id = ?1",
        params![video_id, now_ms()],
    )?;
    Ok(())
}

pub fn clear_history(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE history SET deleted = 1, updated_at = ?1 WHERE deleted = 0",
        params![now_ms()],
    )?;
    Ok(())
}

pub fn reset_watch_stats(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM watch_stats", [])?;
    conn.execute("DELETE FROM video_watch", [])?;
    Ok(())
}

// ---------------------------------------------------------------------- saved

/// The app asks its in-memory saved ids instead (see `saved_ids`); the tests
/// check the table itself with this.
#[cfg(test)]
pub fn is_saved(conn: &Connection, video_id: &str) -> bool {
    conn.query_row(
        "SELECT deleted FROM saved WHERE video_id = ?1",
        params![video_id],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|deleted| deleted == 0)
    .unwrap_or(false)
}

pub fn set_saved(
    conn: &Connection,
    video_id: &str,
    title: &str,
    channel_id: &str,
    channel_name: &str,
    duration: i64,
    save: bool,
) -> rusqlite::Result<bool> {
    let now = now_ms();
    if save {
        conn.execute(
            "INSERT INTO saved(video_id, title, channel_id, channel_name, duration, saved_at, updated_at, deleted)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?6, 0)
             ON CONFLICT(video_id) DO UPDATE SET
                title        = excluded.title,
                channel_id   = excluded.channel_id,
                channel_name = excluded.channel_name,
                duration     = excluded.duration,
                saved_at     = CASE WHEN saved.deleted = 1 THEN excluded.saved_at
                                    ELSE saved.saved_at END,
                updated_at   = MAX(excluded.updated_at, saved.updated_at + 1),
                deleted      = 0",
            params![video_id, title, channel_id, channel_name, duration, now],
        )?;
        Ok(true)
    } else {
        conn.execute(
            "UPDATE saved SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
             WHERE video_id = ?1",
            params![video_id, now],
        )?;
        Ok(false)
    }
}

/// Every video in Saved, by id: what the cards ask instead of a query each.
pub fn saved_ids(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT video_id FROM saved WHERE deleted = 0")?;
    let ids = stmt.query_map([], |row| row.get(0))?;
    ids.collect()
}

pub fn list_saved(conn: &Connection, limit: i64) -> Vec<SavedEntry> {
    let mut stmt = match conn.prepare(
        "SELECT video_id, title, channel_id, channel_name, duration, saved_at, updated_at, deleted
         FROM saved WHERE deleted = 0 ORDER BY saved_at DESC LIMIT ?1",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![limit], |row| {
        Ok(SavedEntry {
            video_id: row.get(0)?,
            title: row.get(1)?,
            channel_id: row.get(2)?,
            channel_name: row.get(3)?,
            duration: row.get(4)?,
            saved_at: row.get(5)?,
            updated_at: row.get(6)?,
            deleted: row.get::<_, i64>(7)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

// ------------------------------------------------------------------ playlists

pub fn create_playlist(conn: &Connection, name: &str) -> rusqlite::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ms();
    conn.execute(
        "INSERT INTO playlists(playlist_id, name, created_at, updated_at, deleted)
         VALUES(?1, ?2, ?3, ?3, 0)",
        params![id, name.trim(), now],
    )?;
    Ok(id)
}

pub fn list_playlists(conn: &Connection) -> Vec<Playlist> {
    let mut stmt = match conn.prepare(
        "SELECT p.playlist_id, p.name, p.created_at, p.updated_at, p.deleted,
                (SELECT COUNT(*) FROM playlist_items i
                 WHERE i.playlist_id = p.playlist_id AND i.deleted = 0),
                (SELECT COUNT(*) FROM playlist_items i
                 JOIN history h ON h.video_id = i.video_id AND h.deleted = 0
                 WHERE i.playlist_id = p.playlist_id AND i.deleted = 0
                   AND h.position > 0
                   AND (h.duration <= 0 OR h.position >= h.duration - 15
                        OR h.position * 10 >= h.duration * 9))
         FROM playlists p WHERE p.deleted = 0
         ORDER BY p.created_at ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([], |row| {
        Ok(Playlist {
            playlist_id: row.get(0)?,
            name: row.get(1)?,
            created_at: row.get(2)?,
            updated_at: row.get(3)?,
            deleted: row.get::<_, i64>(4)? != 0,
            item_count: row.get(5)?,
            watched_count: row.get(6)?,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

pub fn delete_playlist(conn: &Connection, playlist_id: &str) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "UPDATE playlists SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
         WHERE playlist_id = ?1",
        params![playlist_id, now],
    )?;
    conn.execute(
        "UPDATE playlist_items SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
         WHERE playlist_id = ?1 AND deleted = 0",
        params![playlist_id, now],
    )?;
    Ok(())
}

pub fn add_to_playlist(
    conn: &Connection,
    playlist_id: &str,
    video_id: &str,
    title: &str,
    channel_id: &str,
    channel_name: &str,
    duration: i64,
) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO playlist_items(playlist_id, video_id, title, channel_id, channel_name, duration, added_at, updated_at, deleted)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, 0)
         ON CONFLICT(playlist_id, video_id) DO UPDATE SET
            title        = excluded.title,
            channel_id   = excluded.channel_id,
            channel_name = excluded.channel_name,
            duration     = excluded.duration,
            added_at     = CASE WHEN playlist_items.deleted = 1 THEN excluded.added_at
                                ELSE playlist_items.added_at END,
            updated_at   = MAX(excluded.updated_at, playlist_items.updated_at + 1),
            deleted      = 0",
        params![playlist_id, video_id, title, channel_id, channel_name, duration, now],
    )?;
    Ok(())
}

pub fn remove_from_playlist(
    conn: &Connection,
    playlist_id: &str,
    video_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE playlist_items SET deleted = 1, updated_at = MAX(?3, updated_at + 1)
         WHERE playlist_id = ?1 AND video_id = ?2",
        params![playlist_id, video_id, now_ms()],
    )?;
    Ok(())
}

pub fn is_in_playlist(conn: &Connection, playlist_id: &str, video_id: &str) -> bool {
    conn.query_row(
        "SELECT deleted FROM playlist_items WHERE playlist_id = ?1 AND video_id = ?2",
        params![playlist_id, video_id],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|deleted| deleted == 0)
    .unwrap_or(false)
}

pub fn list_playlist_items(conn: &Connection, playlist_id: &str) -> Vec<PlaylistItem> {
    let mut stmt = match conn.prepare(
        "SELECT playlist_id, video_id, title, channel_id, channel_name, duration, added_at, updated_at, deleted
         FROM playlist_items WHERE playlist_id = ?1 AND deleted = 0
         ORDER BY added_at ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![playlist_id], |row| {
        Ok(PlaylistItem {
            playlist_id: row.get(0)?,
            video_id: row.get(1)?,
            title: row.get(2)?,
            channel_id: row.get(3)?,
            channel_name: row.get(4)?,
            duration: row.get(5)?,
            added_at: row.get(6)?,
            updated_at: row.get(7)?,
            deleted: row.get::<_, i64>(8)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

// ------------------------------------------------------------- account import
//
// What the YouTube account holds is brought into the library by adding only.
// A row the library has already is left as it is, a row the user removed here
// (its tombstone) stays removed, and nothing is ever deleted. Unlike a Takeout
// import, which the user starts with a file in hand, this one runs by itself,
// so it must not undo what the user did in UnlistD.

/// A video as the account import hands it to the library.
#[derive(Clone, Debug, Default)]
pub struct ImportedVideo {
    pub video_id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub duration: i64,
}

/// The local id of a playlist imported from YouTube: the same for the same
/// YouTube playlist every time, so a later import, here or on a device that
/// got the playlist by sync, finds it again instead of making a second one.
pub fn imported_playlist_id(youtube_id: &str) -> String {
    format!("yt-{youtube_id}")
}

/// Follows the channels of the account, given as (id, name, avatar), that
/// the library has no row for. A channel followed already only gets a name
/// or an avatar where its row has none. Returns how many were added.
pub fn import_account_subscriptions(
    conn: &mut Connection,
    channels: &[(String, String, String)],
) -> Result<usize, String> {
    let now = now_ms();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut added = 0;
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO subscriptions(channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?4, 0)
                 ON CONFLICT(channel_id) DO NOTHING",
            )
            .map_err(|e| e.to_string())?;
        let mut fill = tx
            .prepare(
                "UPDATE subscriptions SET
                    channel_name   = CASE WHEN channel_name = '' THEN ?2 ELSE channel_name END,
                    channel_avatar = CASE WHEN channel_avatar = '' THEN ?3 ELSE channel_avatar END,
                    updated_at     = MAX(?4, updated_at + 1)
                 WHERE channel_id = ?1 AND deleted = 0
                   AND ((channel_name = '' AND ?2 <> '') OR (channel_avatar = '' AND ?3 <> ''))",
            )
            .map_err(|e| e.to_string())?;
        for (channel_id, name, avatar) in channels {
            let inserted = insert.execute(params![channel_id, name, avatar, now]).map_err(|e| e.to_string())?;
            if inserted == 0 {
                fill.execute(params![channel_id, name, avatar, now]).map_err(|e| e.to_string())?;
            }
            added += inserted;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(added)
}

/// Adds the videos of Watch later to the Saved list, in their order: the
/// first one shows on top. Returns how many were added.
pub fn import_saved(conn: &mut Connection, videos: &[ImportedVideo]) -> Result<usize, String> {
    let now = now_ms();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut added = 0;
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO saved(video_id, title, channel_id, channel_name, duration, saved_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)
                 ON CONFLICT(video_id) DO NOTHING",
            )
            .map_err(|e| e.to_string())?;
        for (index, video) in videos.iter().enumerate() {
            added += insert
                .execute(params![
                    video.video_id,
                    video.title,
                    video.channel_id,
                    video.channel_name,
                    video.duration,
                    now - index as i64,
                    now
                ])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(added)
}

/// Adds a playlist of the account under `local_id` with the videos it does
/// not hold yet, in their order after the ones it has. `None` when the user
/// deleted that playlist here: it stays deleted and gets nothing. A video
/// removed from it here stays removed. Otherwise, how many videos were added.
pub fn import_playlist(
    conn: &mut Connection,
    local_id: &str,
    name: &str,
    videos: &[ImportedVideo],
) -> Result<Option<usize>, String> {
    let now = now_ms();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let deleted: Option<bool> = tx
        .query_row("SELECT deleted FROM playlists WHERE playlist_id = ?1", params![local_id], |row| {
            row.get::<_, i64>(0).map(|deleted| deleted != 0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    match deleted {
        Some(true) => return Ok(None),
        Some(false) => {}
        None => {
            tx.execute(
                "INSERT INTO playlists(playlist_id, name, created_at, updated_at, deleted) VALUES(?1, ?2, ?3, ?3, 0)",
                params![local_id, name.trim(), now],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    let mut added = 0;
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO playlist_items(playlist_id, video_id, title, channel_id, channel_name, duration, added_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0)
                 ON CONFLICT(playlist_id, video_id) DO NOTHING",
            )
            .map_err(|e| e.to_string())?;
        for (index, video) in videos.iter().enumerate() {
            added += insert
                .execute(params![
                    local_id,
                    video.video_id,
                    video.title,
                    video.channel_id,
                    video.channel_name,
                    video.duration,
                    now + index as i64,
                    now
                ])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(Some(added))
}

/// Adds the videos of the account's history that the local history has no
/// row for, each watched at the time given (unix milliseconds) and with no
/// position to resume from. Returns how many were added.
pub fn import_history(conn: &mut Connection, entries: &[(ImportedVideo, i64)]) -> Result<usize, String> {
    let now = now_ms();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut added = 0;
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO history(video_id, title, channel_id, channel_name, duration, watched_at, position, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, 0)
                 ON CONFLICT(video_id) DO NOTHING",
            )
            .map_err(|e| e.to_string())?;
        for (video, watched_at) in entries {
            added += insert
                .execute(params![
                    video.video_id,
                    video.title,
                    video.channel_id,
                    video.channel_name,
                    video.duration,
                    watched_at,
                    now
                ])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(added)
}

// ------------------------------------------------------------- recent searches

pub fn record_search(conn: &Connection, query: &str) -> rusqlite::Result<()> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(());
    }
    let now = now_ms();
    // Two different searches can land in the same millisecond. Give every new
    // row a strictly larger stamp so the newest is always first.
    let newest: i64 = conn
        .query_row("SELECT COALESCE(MAX(searched_at), 0) FROM searches", [], |row| {
            row.get(0)
        })
        .unwrap_or(0);
    let stamp = now.max(newest + 1);
    conn.execute(
        "INSERT INTO searches(query, searched_at, updated_at, deleted)
         VALUES(?1, ?2, ?2, 0)
         ON CONFLICT(query) DO UPDATE SET
            searched_at = MAX(excluded.searched_at, searches.searched_at + 1),
            updated_at  = MAX(excluded.updated_at, searches.updated_at + 1),
            deleted     = 0",
        params![query, stamp],
    )?;
    Ok(())
}

pub fn list_searches(conn: &Connection, limit: i64) -> Vec<SearchEntry> {
    let mut stmt = match conn.prepare(
        "SELECT query, searched_at, updated_at, deleted FROM searches
         WHERE deleted = 0 ORDER BY searched_at DESC LIMIT ?1",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![limit], |row| {
        Ok(SearchEntry {
            query: row.get(0)?,
            searched_at: row.get(1)?,
            updated_at: row.get(2)?,
            deleted: row.get::<_, i64>(3)? != 0,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

pub fn delete_search(conn: &Connection, query: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE searches SET deleted = 1, updated_at = MAX(?2, updated_at + 1)
         WHERE query = ?1",
        params![query, now_ms()],
    )?;
    Ok(())
}

pub fn clear_searches(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE searches SET deleted = 1, updated_at = ?1 WHERE deleted = 0",
        params![now_ms()],
    )?;
    Ok(())
}

// ---------------------------------------------------------------- video notes

pub fn add_note(
    conn: &Connection,
    video_id: &str,
    seconds: f64,
    note: &str,
) -> rusqlite::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO video_notes(id, video_id, seconds, note, created_at)
         VALUES(?1, ?2, ?3, ?4, ?5)",
        params![id, video_id, seconds.max(0.0), note.trim(), now_ms()],
    )?;
    Ok(id)
}

pub fn list_notes(conn: &Connection, video_id: &str) -> Vec<VideoNote> {
    let mut stmt = match conn.prepare(
        "SELECT id, seconds, note FROM video_notes
         WHERE video_id = ?1 ORDER BY seconds ASC, created_at ASC",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map(params![video_id], |row| {
        Ok(VideoNote {
            id: row.get(0)?,
            seconds: row.get(1)?,
            note: row.get(2)?,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

pub fn delete_note(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM video_notes WHERE id = ?1", params![id])?;
    Ok(())
}

/// Remembers which video notes are about, without writing a note: a moment
/// note added on the watch page keeps the title for the Notes page this way.
/// A title or channel already kept is replaced only by one that is not empty.
pub fn remember_note_video(conn: &Connection, video: &NoteVideo) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO video_note_pages(video_id, title, channel_id, channel_name, deleted)
         VALUES(?1, ?2, ?3, ?4, 1)
         ON CONFLICT(video_id) DO UPDATE SET
             title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE title END,
             channel_id = CASE WHEN excluded.channel_id <> '' THEN excluded.channel_id ELSE channel_id END,
             channel_name = CASE WHEN excluded.channel_name <> '' THEN excluded.channel_name ELSE channel_name END",
        params![video.video_id, video.title, video.channel_id, video.channel_name],
    )?;
    Ok(())
}

/// Writes a video's Markdown note and tags. An empty note with no tags is not
/// kept: the row becomes a tombstone with its text wiped. Rewriting a kept
/// note keeps when it was first written.
pub fn save_note_page(
    conn: &Connection,
    video: &NoteVideo,
    body: &str,
    tags: &[String],
) -> rusqlite::Result<NoteWrite> {
    let tags = crate::notes::normalize_tags(tags.iter().map(String::as_str));
    let now = now_ms();
    if body.trim().is_empty() && tags.is_empty() {
        remember_note_video(conn, video)?;
        conn.execute(
            "UPDATE video_note_pages
             SET body = '', tags = '[]', deleted = 1, updated_at = MAX(?2, updated_at + 1)
             WHERE video_id = ?1",
            params![video.video_id, now],
        )?;
        return Ok(NoteWrite::Removed);
    }
    conn.execute(
        "INSERT INTO video_note_pages(video_id, title, channel_id, channel_name, body, tags,
                                      created_at, updated_at, deleted)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, 0)
         ON CONFLICT(video_id) DO UPDATE SET
             title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE title END,
             channel_id = CASE WHEN excluded.channel_id <> '' THEN excluded.channel_id ELSE channel_id END,
             channel_name = CASE WHEN excluded.channel_name <> '' THEN excluded.channel_name ELSE channel_name END,
             body = excluded.body,
             tags = excluded.tags,
             created_at = CASE WHEN deleted = 1 OR created_at = 0 THEN excluded.created_at ELSE created_at END,
             updated_at = MAX(excluded.updated_at, updated_at + 1),
             deleted = 0",
        params![
            video.video_id,
            video.title,
            video.channel_id,
            video.channel_name,
            body,
            crate::notes::tags_to_db(&tags),
            now
        ],
    )?;
    Ok(NoteWrite::Stored)
}

/// A video's Markdown note, if it has one.
pub fn load_note_page(conn: &Connection, video_id: &str) -> rusqlite::Result<Option<NotePage>> {
    conn.query_row(
        "SELECT body, tags, created_at, updated_at FROM video_note_pages
         WHERE video_id = ?1 AND deleted = 0",
        params![video_id],
        |row| {
            Ok(NotePage {
                body: row.get(0)?,
                tags: crate::notes::tags_from_db(&row.get::<_, String>(1)?),
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
            })
        },
    )
    .optional()
}

/// Deletes every note of a video: its Markdown note, tags and moment notes.
pub fn delete_video_notes(conn: &Connection, video_id: &str) -> rusqlite::Result<()> {
    // Both parts or neither: the app holds the connection behind a shared
    // reference, and nothing else runs a transaction on it at the same time.
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE video_note_pages
         SET body = '', tags = '[]', deleted = 1, updated_at = MAX(?2, updated_at + 1)
         WHERE video_id = ?1",
        params![video_id, now_ms()],
    )?;
    tx.execute("DELETE FROM video_notes WHERE video_id = ?1", params![video_id])?;
    tx.commit()
}

/// Every video with a note, newest edit first. A title or channel the notes
/// did not keep (moment notes written before the Markdown notes existed) comes
/// from history, then Saved, and is empty when neither has the video.
pub fn list_noted_videos(conn: &Connection) -> rusqlite::Result<Vec<NotedVideo>> {
    let mut stmt = conn.prepare(
        "WITH ids AS (
             SELECT video_id FROM video_note_pages WHERE deleted = 0
             UNION
             SELECT video_id FROM video_notes
         ),
         moments AS (
             SELECT video_id, COUNT(*) AS n, MAX(created_at) AS last
             FROM video_notes GROUP BY video_id
         )
         SELECT ids.video_id,
                COALESCE(NULLIF(p.title, ''), NULLIF(h.title, ''), NULLIF(s.title, ''), ''),
                COALESCE(NULLIF(p.channel_id, ''), NULLIF(h.channel_id, ''), NULLIF(s.channel_id, ''), ''),
                COALESCE(NULLIF(p.channel_name, ''), NULLIF(h.channel_name, ''), NULLIF(s.channel_name, ''), ''),
                CASE WHEN p.deleted = 0 THEN p.body ELSE '' END,
                CASE WHEN p.deleted = 0 THEN p.tags ELSE '[]' END,
                COALESCE(m.n, 0),
                MAX(CASE WHEN p.deleted = 0 THEN p.updated_at ELSE 0 END, COALESCE(m.last, 0)) AS edited
         FROM ids
         LEFT JOIN video_note_pages p ON p.video_id = ids.video_id
         LEFT JOIN moments m ON m.video_id = ids.video_id
         LEFT JOIN history h ON h.video_id = ids.video_id
         LEFT JOIN saved s ON s.video_id = ids.video_id
         ORDER BY edited DESC, ids.video_id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(NotedVideo {
            video: NoteVideo {
                video_id: row.get(0)?,
                title: row.get(1)?,
                channel_id: row.get(2)?,
                channel_name: row.get(3)?,
            },
            body: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            tags: crate::notes::tags_from_db(&row.get::<_, Option<String>>(5)?.unwrap_or_default()),
            moments: row.get(6)?,
            edited_at: row.get(7)?,
        })
    })?;
    rows.collect()
}

// -------------------------------------------------------------- AI summaries

pub fn load_summary(conn: &Connection, video_id: &str) -> Option<String> {
    conn.query_row(
        "SELECT text FROM summaries WHERE video_id = ?1",
        params![video_id],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
    .filter(|text: &String| !text.trim().is_empty())
}

pub fn save_summary(
    conn: &Connection,
    video_id: &str,
    text: &str,
    model: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO summaries(video_id, text, model, created_at)
         VALUES(?1, ?2, ?3, ?4)
         ON CONFLICT(video_id) DO UPDATE SET
            text       = excluded.text,
            model      = excluded.model,
            created_at = excluded.created_at",
        params![video_id, text, model, now_ms()],
    )?;
    Ok(())
}

// ---------------------------------------------------------------- video chats

/// One turn of a chat about a video: `role` is "user" or "assistant", as the
/// providers name them, and `provider` the AI provider it was asked of, so a
/// conversation is only ever sent back to that provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    pub provider: String,
    pub role: String,
    pub content: String,
}

pub fn chat_messages(conn: &Connection, video_id: &str) -> Vec<ChatMessage> {
    let Ok(mut statement) =
        conn.prepare("SELECT provider, role, content FROM video_chats WHERE video_id = ?1 ORDER BY id")
    else {
        return Vec::new();
    };
    statement
        .query_map(params![video_id], |row| {
            Ok(ChatMessage { provider: row.get(0)?, role: row.get(1)?, content: row.get(2)? })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

pub fn add_chat_message(conn: &Connection, video_id: &str, turn: &ChatMessage) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO video_chats(video_id, provider, role, content, created_at) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![video_id, turn.provider, turn.role, turn.content, now_ms()],
    )?;
    Ok(())
}

pub fn clear_chat(conn: &Connection, video_id: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM video_chats WHERE video_id = ?1", params![video_id])?;
    Ok(())
}

// ----------------------------------------------------------------- statistics

pub fn stats_overview(conn: &Connection) -> StatsOverview {
    let total_seconds: i64 = conn
        .query_row("SELECT COALESCE(SUM(seconds), 0) FROM watch_stats", [], |r| r.get(0))
        .unwrap_or(0);
    let total_videos: i64 = conn
        .query_row("SELECT COALESCE(SUM(videos), 0) FROM watch_stats", [], |r| r.get(0))
        .unwrap_or(0);
    let devices: i64 = conn
        .query_row("SELECT COUNT(DISTINCT device_id) FROM watch_stats", [], |r| r.get(0))
        .unwrap_or(0);

    let mut daily = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT day, COALESCE(SUM(seconds), 0), COALESCE(SUM(videos), 0)
             FROM watch_stats GROUP BY day",
        )
        .ok();
    let mut per_day: std::collections::HashMap<String, (i64, i64)> = std::collections::HashMap::new();
    if let Some(stmt) = stmt.as_mut() {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
        }) {
            for row in rows.flatten() {
                per_day.insert(row.0, (row.1, row.2));
            }
        }
    }

    let today = chrono::Local::now().date_naive();
    for offset in (0..30).rev() {
        let day = (today - chrono::Duration::days(offset)).format("%Y-%m-%d").to_string();
        let (seconds, videos) = per_day.get(&day).copied().unwrap_or((0, 0));
        daily.push(DayStat { day, seconds, videos });
    }

    let today_key = today.format("%Y-%m-%d").to_string();
    let today_seconds = per_day.get(&today_key).map(|v| v.0).unwrap_or(0);
    let week_seconds: i64 = daily.iter().rev().take(7).map(|d| d.seconds).sum();
    let month_seconds: i64 = daily.iter().map(|d| d.seconds).sum();

    // Watching streak: consecutive days with any watch time, anchored at today
    // or yesterday (so a streak is not lost before you watch anything today).
    let mut streak_days = 0;
    let mut probe = today;
    let mut allow_gap = true;
    loop {
        let key = probe.format("%Y-%m-%d").to_string();
        let seconds = per_day.get(&key).map(|v| v.0).unwrap_or(0);
        if seconds > 0 {
            streak_days += 1;
            probe -= chrono::Duration::days(1);
            allow_gap = false;
        } else if allow_gap && streak_days == 0 {
            probe -= chrono::Duration::days(1);
            allow_gap = false;
        } else {
            break;
        }
        if streak_days > 3650 {
            break;
        }
    }

    let mut top_channels = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT channel_id, MAX(channel_name), SUM(seconds), SUM(videos)
         FROM watch_stats WHERE channel_id <> ''
         GROUP BY channel_id ORDER BY SUM(seconds) DESC LIMIT 8",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok(ChannelStat {
                channel_id: row.get(0)?,
                channel_name: row.get(1)?,
                seconds: row.get(2)?,
                videos: row.get(3)?,
            })
        }) {
            top_channels = rows.flatten().collect();
        }
    }

    StatsOverview {
        total_seconds,
        today_seconds,
        week_seconds,
        month_seconds,
        total_videos,
        streak_days,
        devices,
        daily,
        top_channels,
    }
}

// ---------------------------------------------------------------------- sync

pub fn export_payload(conn: &Connection, generated_by: &str) -> SyncPayload {
    let subscriptions = match conn
        .prepare(
            "SELECT channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted FROM subscriptions",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(Subscription {
                    channel_id: row.get(0)?,
                    channel_name: row.get(1)?,
                    channel_avatar: row.get(2)?,
                    subscribed_at: row.get(3)?,
                    updated_at: row.get(4)?,
                    deleted: row.get::<_, i64>(5)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let history = match conn
        .prepare(
            "SELECT video_id, title, channel_id, channel_name, duration, watched_at, position, updated_at, deleted FROM history",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(HistoryEntry {
                    video_id: row.get(0)?,
                    title: row.get(1)?,
                    channel_id: row.get(2)?,
                    channel_name: row.get(3)?,
                    duration: row.get(4)?,
                    watched_at: row.get(5)?,
                    position: row.get(6)?,
                    updated_at: row.get(7)?,
                    deleted: row.get::<_, i64>(8)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let watch_stats = match conn
        .prepare("SELECT day, device_id, channel_id, channel_name, seconds, videos FROM watch_stats")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(WatchStat {
                    day: row.get(0)?,
                    device_id: row.get(1)?,
                    channel_id: row.get(2)?,
                    channel_name: row.get(3)?,
                    seconds: row.get(4)?,
                    videos: row.get(5)?,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let saved = match conn
        .prepare(
            "SELECT video_id, title, channel_id, channel_name, duration, saved_at, updated_at, deleted FROM saved",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(SavedEntry {
                    video_id: row.get(0)?,
                    title: row.get(1)?,
                    channel_id: row.get(2)?,
                    channel_name: row.get(3)?,
                    duration: row.get(4)?,
                    saved_at: row.get(5)?,
                    updated_at: row.get(6)?,
                    deleted: row.get::<_, i64>(7)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let playlists = match conn
        .prepare("SELECT playlist_id, name, created_at, updated_at, deleted FROM playlists")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(Playlist {
                    playlist_id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                    updated_at: row.get(3)?,
                    deleted: row.get::<_, i64>(4)? != 0,
                    item_count: 0,
                    watched_count: 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let searches = match conn
        .prepare("SELECT query, searched_at, updated_at, deleted FROM searches")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(SearchEntry {
                    query: row.get(0)?,
                    searched_at: row.get(1)?,
                    updated_at: row.get(2)?,
                    deleted: row.get::<_, i64>(3)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let playlist_items = match conn
        .prepare(
            "SELECT playlist_id, video_id, title, channel_id, channel_name, duration, added_at, updated_at, deleted FROM playlist_items",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(PlaylistItem {
                    playlist_id: row.get(0)?,
                    video_id: row.get(1)?,
                    title: row.get(2)?,
                    channel_id: row.get(3)?,
                    channel_name: row.get(4)?,
                    duration: row.get(5)?,
                    added_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    deleted: row.get::<_, i64>(8)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let feed_tabs = match conn
        .prepare("SELECT tab_id, name, position, created_at, updated_at, deleted FROM feed_tabs")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(FeedTab {
                    tab_id: row.get(0)?,
                    name: row.get(1)?,
                    position: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                    deleted: row.get::<_, i64>(5)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let feed_tab_channels = match conn
        .prepare(
            "SELECT tab_id, channel_id, channel_name, channel_avatar, added_at, updated_at, deleted FROM feed_tab_channels",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(FeedTabChannel {
                    tab_id: row.get(0)?,
                    channel_id: row.get(1)?,
                    channel_name: row.get(2)?,
                    channel_avatar: row.get(3)?,
                    added_at: row.get(4)?,
                    updated_at: row.get(5)?,
                    deleted: row.get::<_, i64>(6)? != 0,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let podcasts = match conn
        .prepare("SELECT playlist_id, title, channel_id, channel_name, cover, followed_at, updated_at, deleted FROM podcasts")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], read_podcast)?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let feed_hidden = match conn
        .prepare("SELECT channel_id, hidden, updated_at FROM feed_hidden")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |row| {
                Ok(FeedHidden {
                    channel_id: row.get(0)?,
                    hidden: row.get::<_, i64>(1)? != 0,
                    updated_at: row.get(2)?,
                })
            })?;
            Ok(rows.flatten().collect::<Vec<_>>())
        }) {
        Ok(list) => list,
        Err(_) => Vec::new(),
    };

    let mut settings = Vec::new();
    for key in SYNCED_SETTINGS {
        let updated_at: i64 = conn
            .query_row(
                "SELECT updated_at FROM settings_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0);
        if updated_at > 0 {
            if let Some(value) = get_setting(conn, key) {
                settings.push(SyncedSetting {
                    key: (*key).to_string(),
                    value,
                    updated_at,
                });
            }
        }
    }

    SyncPayload {
        version: SYNC_VERSION,
        generated_at: now_ms(),
        generated_by: generated_by.to_string(),
        subscriptions,
        history,
        watch_stats,
        saved,
        playlists,
        playlist_items,
        searches,
        settings,
        feed_tabs,
        feed_tab_channels,
        podcasts,
        feed_hidden,
    }
}

pub fn merge_payload(conn: &mut Connection, payload: &SyncPayload) -> Result<MergeReport, String> {
    if payload.version > SYNC_VERSION {
        return Err(format!(
            "The sync file was written by a newer version of UnlistD (format {}). Update this app instead of overwriting it.",
            payload.version
        ));
    }

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut report = MergeReport::default();

    for sub in &payload.subscriptions {
        let changed = tx
            .execute(
                "INSERT INTO subscriptions(channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(channel_id) DO UPDATE SET
                    channel_name   = excluded.channel_name,
                    channel_avatar = excluded.channel_avatar,
                    subscribed_at  = excluded.subscribed_at,
                    updated_at     = excluded.updated_at,
                    deleted        = excluded.deleted
                 WHERE excluded.updated_at > subscriptions.updated_at",
                params![
                    sub.channel_id,
                    sub.channel_name,
                    sub.channel_avatar,
                    sub.subscribed_at,
                    sub.updated_at,
                    sub.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.subscriptions += changed;
    }

    for item in &payload.history {
        let changed = tx
            .execute(
                "INSERT INTO history(video_id, title, channel_id, channel_name, duration, watched_at, position, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(video_id) DO UPDATE SET
                    title        = excluded.title,
                    channel_id   = excluded.channel_id,
                    channel_name = excluded.channel_name,
                    duration     = excluded.duration,
                    watched_at   = excluded.watched_at,
                    position     = excluded.position,
                    updated_at   = excluded.updated_at,
                    deleted      = excluded.deleted
                 WHERE excluded.updated_at > history.updated_at",
                params![
                    item.video_id,
                    item.title,
                    item.channel_id,
                    item.channel_name,
                    item.duration,
                    item.watched_at,
                    item.position,
                    item.updated_at,
                    item.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.history += changed;
    }

    for stat in &payload.watch_stats {
        // Per-device counters only ever grow, so max() is a safe idempotent merge.
        let changed = tx
            .execute(
                "INSERT INTO watch_stats(day, device_id, channel_id, channel_name, seconds, videos)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(day, device_id, channel_id) DO UPDATE SET
                    seconds      = MAX(watch_stats.seconds, excluded.seconds),
                    videos       = MAX(watch_stats.videos, excluded.videos),
                    channel_name = CASE WHEN excluded.channel_name <> '' THEN excluded.channel_name
                                        ELSE watch_stats.channel_name END
                 WHERE excluded.seconds > watch_stats.seconds
                    OR excluded.videos > watch_stats.videos
                    OR (watch_stats.channel_name = '' AND excluded.channel_name <> '')",
                params![
                    stat.day,
                    stat.device_id,
                    stat.channel_id,
                    stat.channel_name,
                    stat.seconds,
                    stat.videos
                ],
            )
            .map_err(|e| e.to_string())?;
        report.watch_stats += changed;
    }

    for item in &payload.saved {
        let changed = tx
            .execute(
                "INSERT INTO saved(video_id, title, channel_id, channel_name, duration, saved_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(video_id) DO UPDATE SET
                    title        = excluded.title,
                    channel_id   = excluded.channel_id,
                    channel_name = excluded.channel_name,
                    duration     = excluded.duration,
                    saved_at     = excluded.saved_at,
                    updated_at   = excluded.updated_at,
                    deleted      = excluded.deleted
                 WHERE excluded.updated_at > saved.updated_at",
                params![
                    item.video_id,
                    item.title,
                    item.channel_id,
                    item.channel_name,
                    item.duration,
                    item.saved_at,
                    item.updated_at,
                    item.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.saved += changed;
    }

    for playlist in &payload.playlists {
        let changed = tx
            .execute(
                "INSERT INTO playlists(playlist_id, name, created_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(playlist_id) DO UPDATE SET
                    name       = excluded.name,
                    created_at = excluded.created_at,
                    updated_at = excluded.updated_at,
                    deleted    = excluded.deleted
                 WHERE excluded.updated_at > playlists.updated_at",
                params![
                    playlist.playlist_id,
                    playlist.name,
                    playlist.created_at,
                    playlist.updated_at,
                    playlist.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.playlists += changed;
    }

    for item in &payload.playlist_items {
        let changed = tx
            .execute(
                "INSERT INTO playlist_items(playlist_id, video_id, title, channel_id, channel_name, duration, added_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(playlist_id, video_id) DO UPDATE SET
                    title        = excluded.title,
                    channel_id   = excluded.channel_id,
                    channel_name = excluded.channel_name,
                    duration     = excluded.duration,
                    added_at     = excluded.added_at,
                    updated_at   = excluded.updated_at,
                    deleted      = excluded.deleted
                 WHERE excluded.updated_at > playlist_items.updated_at",
                params![
                    item.playlist_id,
                    item.video_id,
                    item.title,
                    item.channel_id,
                    item.channel_name,
                    item.duration,
                    item.added_at,
                    item.updated_at,
                    item.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.playlist_items += changed;
    }

    for item in &payload.searches {
        let changed = tx
            .execute(
                "INSERT INTO searches(query, searched_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(query) DO UPDATE SET
                    searched_at = excluded.searched_at,
                    updated_at  = excluded.updated_at,
                    deleted     = excluded.deleted
                 WHERE excluded.updated_at > searches.updated_at",
                params![
                    item.query,
                    item.searched_at,
                    item.updated_at,
                    item.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.searches += changed;
    }

    for tab in &payload.feed_tabs {
        let changed = tx
            .execute(
                "INSERT INTO feed_tabs(tab_id, name, position, created_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(tab_id) DO UPDATE SET
                    name       = excluded.name,
                    position   = excluded.position,
                    created_at = excluded.created_at,
                    updated_at = excluded.updated_at,
                    deleted    = excluded.deleted
                 WHERE excluded.updated_at > feed_tabs.updated_at",
                params![
                    tab.tab_id,
                    tab.name,
                    tab.position,
                    tab.created_at,
                    tab.updated_at,
                    tab.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.feed_tabs += changed;
    }

    for item in &payload.feed_tab_channels {
        let changed = tx
            .execute(
                "INSERT INTO feed_tab_channels(tab_id, channel_id, channel_name, channel_avatar, added_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(tab_id, channel_id) DO UPDATE SET
                    channel_name   = excluded.channel_name,
                    channel_avatar = excluded.channel_avatar,
                    added_at       = excluded.added_at,
                    updated_at     = excluded.updated_at,
                    deleted        = excluded.deleted
                 WHERE excluded.updated_at > feed_tab_channels.updated_at",
                params![
                    item.tab_id,
                    item.channel_id,
                    item.channel_name,
                    item.channel_avatar,
                    item.added_at,
                    item.updated_at,
                    item.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.feed_tab_channels += changed;
    }

    for podcast in &payload.podcasts {
        let changed = tx
            .execute(
                "INSERT INTO podcasts(playlist_id, title, channel_id, channel_name, cover, followed_at, updated_at, deleted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(playlist_id) DO UPDATE SET
                    title        = excluded.title,
                    channel_id   = excluded.channel_id,
                    channel_name = excluded.channel_name,
                    cover        = excluded.cover,
                    followed_at  = excluded.followed_at,
                    updated_at   = excluded.updated_at,
                    deleted      = excluded.deleted
                 WHERE excluded.updated_at > podcasts.updated_at",
                params![
                    podcast.playlist_id,
                    podcast.title,
                    podcast.channel_id,
                    podcast.channel_name,
                    podcast.cover,
                    podcast.followed_at,
                    podcast.updated_at,
                    podcast.deleted as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        report.podcasts += changed;
    }

    for item in &payload.feed_hidden {
        let changed = tx
            .execute(
                "INSERT INTO feed_hidden(channel_id, hidden, updated_at) VALUES(?1, ?2, ?3)
                 ON CONFLICT(channel_id) DO UPDATE SET
                    hidden     = excluded.hidden,
                    updated_at = excluded.updated_at
                 WHERE excluded.updated_at > feed_hidden.updated_at",
                params![item.channel_id, item.hidden as i64, item.updated_at],
            )
            .map_err(|e| e.to_string())?;
        report.feed_hidden += changed;
    }

    for setting in &payload.settings {
        if !SYNCED_SETTINGS.contains(&setting.key.as_str()) {
            continue;
        }
        let local = tx
            .query_row(
                "SELECT updated_at FROM settings_meta WHERE key = ?1",
                params![setting.key],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        if setting.updated_at > local {
            tx.execute(
                "INSERT INTO settings(key, value) VALUES(?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![setting.key, setting.value],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO settings_meta(key, updated_at) VALUES(?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET updated_at = excluded.updated_at",
                params![setting.key, setting.updated_at],
            )
            .map_err(|e| e.to_string())?;
            report.settings += 1;
        }
    }

    tx.commit().map_err(|e| e.to_string())?;
    report.records_applied = report.subscriptions
        + report.history
        + report.watch_stats
        + report.saved
        + report.playlists
        + report.playlist_items
        + report.searches
        + report.settings
        + report.feed_tabs
        + report.feed_tab_channels
        + report.podcasts
        + report.feed_hidden;
    Ok(report)
}

// -------------------------------------------------------------- library file

/// A library file larger than this is not read. An export has no limit, so
/// this is several times what years of daily use write.
const MAX_LIBRARY_BYTES: u64 = 256 * 1024 * 1024;

/// The text of a library file: the sync snapshot, so a backup holds what a
/// sync would send and nothing else. Writing it to disk is left to the caller,
/// who can let go of the database first.
pub fn library_snapshot(conn: &Connection, generated_by: &str) -> Result<String, String> {
    serde_json::to_string_pretty(&export_payload(conn, generated_by)).map_err(|e| e.to_string())
}

/// Read a library file, to be handed to `merge_payload`. The error is one
/// line for the user.
pub fn read_library(path: &Path) -> Result<SyncPayload, String> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|e| format!("The file could not be opened: {e}"))?;
    let size = file.metadata().map_err(|e| format!("The file could not be read: {e}"))?.len();
    if size > MAX_LIBRARY_BYTES {
        return Err("This file is too large to be a UnlistD library.".into());
    }
    let mut text = String::new();
    // Bounded as well: the file can grow after its size was asked for.
    let read = file.take(MAX_LIBRARY_BYTES).read_to_string(&mut text);
    // Every field of a snapshot is optional, so any json object would pass
    // for an empty library. A real one always says which format it is.
    match serde_json::from_str::<SyncPayload>(&text) {
        Ok(payload) if read.is_ok() && payload.version > 0 => Ok(payload),
        _ => Err("This file is not a UnlistD library.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        init(&conn).expect("init");
        conn
    }

    #[test]
    fn subscription_roundtrip_and_tombstone() {
        let mut a = memory_db();
        assert!(!is_subscribed(&a, "UC1"));
        set_subscription(&a, "UC1", "Channel One", "avatar", true).unwrap();
        assert!(is_subscribed(&a, "UC1"));

        let payload = export_payload(&a, "dev-a");

        let mut b = memory_db();
        merge_payload(&mut b, &payload).unwrap();
        assert!(is_subscribed(&b, "UC1"));
        assert_eq!(list_subscriptions(&b).len(), 1);

        // Unsubscribe on B, then merge back into A: deletion must win.
        set_subscription(&b, "UC1", "Channel One", "avatar", false).unwrap();
        let payload_b = export_payload(&b, "dev-b");
        merge_payload(&mut a, &payload_b).unwrap();
        assert!(!is_subscribed(&a, "UC1"), "tombstone should propagate");
    }

    #[test]
    fn older_records_do_not_overwrite_newer() {
        let mut a = memory_db();
        set_subscription(&a, "UC1", "New Name", "avatar", true).unwrap();
        let mut payload = export_payload(&a, "dev-a");
        payload.subscriptions[0].updated_at -= 60_000;
        payload.subscriptions[0].channel_name = "Stale Name".into();
        merge_payload(&mut a, &payload).unwrap();
        assert_eq!(list_subscriptions(&a)[0].channel_name, "New Name");
    }

    #[test]
    fn watch_stats_merge_without_double_counting() {
        let a = memory_db();
        let mut b = memory_db();
        record_watch(
            &a,
            &WatchUpdate {
                video_id: "v1",
                title: "One",
                channel_id: "UC1",
                channel_name: "Chan",
                duration: 100,
                position: 30,
                seconds: 30,
                new_view: true,
            },
        )
        .unwrap();
        record_watch(
            &b,
            &WatchUpdate {
                video_id: "v2",
                title: "Two",
                channel_id: "UC1",
                channel_name: "Chan",
                duration: 100,
                position: 20,
                seconds: 20,
                new_view: true,
            },
        )
        .unwrap();

        let payload_a = export_payload(&a, "dev-a");
        merge_payload(&mut b, &payload_a).unwrap();
        // Merging the same payload twice must not inflate totals.
        merge_payload(&mut b, &payload_a).unwrap();

        let overview = stats_overview(&b);
        assert_eq!(overview.total_seconds, 50);
        assert_eq!(overview.total_videos, 2);
        assert_eq!(overview.devices, 2);
        assert_eq!(overview.today_seconds, 50);
    }

    #[test]
    fn reset_watch_stats_clears_totals() {
        let conn = memory_db();
        record_watch(
            &conn,
            &WatchUpdate {
                video_id: "v1",
                title: "One",
                channel_id: "UC1",
                channel_name: "Chan",
                duration: 100,
                position: 30,
                seconds: 30,
                new_view: true,
            },
        )
        .unwrap();
        assert_eq!(stats_overview(&conn).total_seconds, 30);
        reset_watch_stats(&conn).unwrap();
        assert_eq!(stats_overview(&conn).total_seconds, 0);
        assert_eq!(stats_overview(&conn).total_videos, 0);
    }

    #[test]
    fn history_position_and_clear() {
        let conn = memory_db();
        record_watch(
            &conn,
            &WatchUpdate {
                video_id: "v1",
                title: "One",
                channel_id: "UC1",
                channel_name: "Chan",
                duration: 100,
                position: 45,
                seconds: 45,
                new_view: true,
            },
        )
        .unwrap();
        assert_eq!(history_position(&conn, "v1"), 45);
        assert_eq!(list_history(&conn, 10).len(), 1);
        clear_history(&conn).unwrap();
        assert_eq!(list_history(&conn, 10).len(), 0);
        assert_eq!(history_position(&conn, "v1"), 0);
    }

    #[test]
    fn rejects_future_payload_versions() {
        let mut conn = memory_db();
        let payload = SyncPayload { version: SYNC_VERSION + 1, ..Default::default() };
        assert!(merge_payload(&mut conn, &payload).is_err());
    }

    #[test]
    fn recent_searches_sync_and_clear() {
        let a = memory_db();
        record_search(&a, "zelda walkthrough").unwrap();
        record_search(&a, "hollow knight").unwrap();
        let recent = list_searches(&a, 8);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].query, "hollow knight");

        let mut b = memory_db();
        merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert_eq!(list_searches(&b, 8).len(), 2);

        clear_searches(&a).unwrap();
        merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert!(list_searches(&b, 8).is_empty(), "clears must propagate");
        record_search(&a, "hollow knight").unwrap();
        assert_eq!(list_searches(&a, 8).len(), 1);
    }

    #[test]
    fn notes_and_summaries_stay_local() {
        let conn = memory_db();
        add_note(&conn, "v1", 125.0, "key behind the waterfall").unwrap();
        let notes = list_notes(&conn, "v1");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].seconds, 125.0);
        delete_note(&conn, &notes[0].id).unwrap();
        assert!(list_notes(&conn, "v1").is_empty());

        save_summary(&conn, "v1", "A compact guide.", "test-model").unwrap();
        assert_eq!(load_summary(&conn, "v1").as_deref(), Some("A compact guide."));
        assert!(export_payload(&conn, "dev-a").searches.is_empty());
    }

    #[test]
    fn a_chat_keeps_its_turns_in_order_per_video_until_cleared() {
        let conn = memory_db();
        let turn = |role: &str, content: &str| ChatMessage { provider: "groq".into(), role: role.into(), content: content.into() };
        add_chat_message(&conn, "v1", &turn("user", "What tools?")).unwrap();
        add_chat_message(&conn, "v2", &turn("user", "Elsewhere")).unwrap();
        add_chat_message(&conn, "v1", &turn("assistant", "A hammer [1:02].")).unwrap();
        let turns = chat_messages(&conn, "v1");
        assert_eq!(turns, [turn("user", "What tools?"), turn("assistant", "A hammer [1:02].")]);
        clear_chat(&conn, "v1").unwrap();
        assert!(chat_messages(&conn, "v1").is_empty());
        assert_eq!(chat_messages(&conn, "v2").len(), 1);
    }

    fn note_video(id: &str, title: &str) -> NoteVideo {
        NoteVideo {
            video_id: id.into(),
            title: title.into(),
            channel_id: "UC1".into(),
            channel_name: "Chan".into(),
        }
    }

    fn tags(list: &[&str]) -> Vec<String> {
        list.iter().map(|tag| tag.to_string()).collect()
    }

    #[test]
    fn a_markdown_note_is_written_and_read_back() {
        let conn = memory_db();
        assert_eq!(load_note_page(&conn, "v1").unwrap(), None);
        let write = save_note_page(&conn, &note_video("v1", "One"), "# Plan\n- [ ] boss", &tags(&["rust"]));
        assert_eq!(write.unwrap(), NoteWrite::Stored);
        let page = load_note_page(&conn, "v1").unwrap().unwrap();
        assert_eq!(page.body, "# Plan\n- [ ] boss");
        assert_eq!(page.tags, tags(&["rust"]));
        assert!(page.created_at > 0);
        assert_eq!(page.created_at, page.updated_at);
    }

    #[test]
    fn rewriting_a_note_keeps_when_it_was_first_written() {
        let conn = memory_db();
        save_note_page(&conn, &note_video("v1", "One"), "first", &[]).unwrap();
        conn.execute("UPDATE video_note_pages SET created_at = 5, updated_at = 5", []).unwrap();
        // The Notes page does not know the title; the kept one stays.
        save_note_page(&conn, &note_video("v1", ""), "second", &[]).unwrap();
        let page = load_note_page(&conn, "v1").unwrap().unwrap();
        assert_eq!(page.body, "second");
        assert_eq!(page.created_at, 5);
        assert!(page.updated_at > 5);
        assert_eq!(list_noted_videos(&conn).unwrap()[0].video.title, "One");
    }

    #[test]
    fn an_emptied_note_is_removed_and_leaves_a_tombstone_without_its_text() {
        let conn = memory_db();
        save_note_page(&conn, &note_video("v1", "One"), "secret plan", &tags(&["a"])).unwrap();
        let write = save_note_page(&conn, &note_video("v1", "One"), "  \n ", &[]).unwrap();
        assert_eq!(write, NoteWrite::Removed);
        assert_eq!(load_note_page(&conn, "v1").unwrap(), None);
        assert!(list_noted_videos(&conn).unwrap().is_empty());
        let (body, tags_kept, deleted): (String, String, i64) = conn
            .query_row("SELECT body, tags, deleted FROM video_note_pages WHERE video_id = 'v1'", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!((body.as_str(), tags_kept.as_str(), deleted), ("", "[]", 1));

        // An empty note that was never written stores nothing to show.
        assert_eq!(save_note_page(&conn, &note_video("v2", "Two"), "", &[]).unwrap(), NoteWrite::Removed);
        assert_eq!(load_note_page(&conn, "v2").unwrap(), None);

        // Writing again after the tombstone starts a new note.
        save_note_page(&conn, &note_video("v1", "One"), "again", &[]).unwrap();
        assert_eq!(load_note_page(&conn, "v1").unwrap().unwrap().body, "again");
    }

    #[test]
    fn tags_alone_keep_a_note_and_are_normalised_when_written() {
        let conn = memory_db();
        let write = save_note_page(&conn, &note_video("v1", "One"), "", &tags(&[" Boss ", "boss", "guide"]));
        assert_eq!(write.unwrap(), NoteWrite::Stored);
        assert_eq!(load_note_page(&conn, "v1").unwrap().unwrap().tags, tags(&["Boss", "guide"]));
    }

    #[test]
    fn the_notes_list_holds_videos_with_only_moment_notes_newest_edit_first() {
        let conn = memory_db();
        // Moment notes written before Markdown notes existed: the title comes
        // from history, then Saved, else stays empty.
        add_note(&conn, "hist", 10.0, "a").unwrap();
        add_note(&conn, "hist", 20.0, "b").unwrap();
        conn.execute(
            "INSERT INTO history(video_id, title, channel_id, channel_name) VALUES('hist', 'From history', 'UC9', 'Hist chan')",
            [],
        )
        .unwrap();
        add_note(&conn, "saved", 5.0, "c").unwrap();
        set_saved(&conn, "saved", "From saved", "UC8", "Saved chan", 60, true).unwrap();
        add_note(&conn, "bare", 1.0, "d").unwrap();
        save_note_page(&conn, &note_video("md", "Markdown"), "body", &tags(&["x"])).unwrap();
        add_note(&conn, "md", 3.0, "e").unwrap();
        conn.execute("UPDATE video_notes SET created_at = 100 WHERE video_id = 'hist'", []).unwrap();
        conn.execute("UPDATE video_notes SET created_at = 300 WHERE video_id = 'saved'", []).unwrap();
        conn.execute("UPDATE video_notes SET created_at = 50 WHERE video_id = 'bare'", []).unwrap();
        conn.execute("UPDATE video_notes SET created_at = 200 WHERE video_id = 'md'", []).unwrap();
        conn.execute("UPDATE video_note_pages SET updated_at = 400 WHERE video_id = 'md'", []).unwrap();

        let list = list_noted_videos(&conn).unwrap();
        let ids: Vec<&str> = list.iter().map(|row| row.video.video_id.as_str()).collect();
        assert_eq!(ids, ["md", "saved", "hist", "bare"]);
        assert_eq!(list[0].moments, 1);
        assert_eq!(list[0].body, "body");
        assert_eq!(list[0].tags, tags(&["x"]));
        assert_eq!(list[0].edited_at, 400);
        assert_eq!(list[1].video.title, "From saved");
        assert_eq!(list[2].video.title, "From history");
        assert_eq!(list[2].video.channel_name, "Hist chan");
        assert_eq!(list[2].moments, 2);
        assert_eq!(list[2].edited_at, 100);
        assert_eq!(list[3].video.title, "");
        assert!(list[3].body.is_empty() && list[3].tags.is_empty());
    }

    #[test]
    fn a_moment_note_keeps_the_title_it_was_written_with() {
        let conn = memory_db();
        remember_note_video(&conn, &note_video("v1", "Kept title")).unwrap();
        // Remembering alone is not a note.
        assert!(list_noted_videos(&conn).unwrap().is_empty());
        add_note(&conn, "v1", 1.0, "x").unwrap();
        remember_note_video(&conn, &note_video("v1", "")).unwrap();
        assert_eq!(list_noted_videos(&conn).unwrap()[0].video.title, "Kept title");
    }

    #[test]
    fn deleting_a_videos_notes_removes_the_note_tags_and_moments() {
        let conn = memory_db();
        save_note_page(&conn, &note_video("v1", "One"), "body", &tags(&["a"])).unwrap();
        add_note(&conn, "v1", 1.0, "x").unwrap();
        add_note(&conn, "v2", 1.0, "y").unwrap();
        delete_video_notes(&conn, "v1").unwrap();
        assert_eq!(load_note_page(&conn, "v1").unwrap(), None);
        assert!(list_notes(&conn, "v1").is_empty());
        assert_eq!(list_notes(&conn, "v2").len(), 1);
        let ids: Vec<String> = list_noted_videos(&conn).unwrap().into_iter().map(|row| row.video.video_id).collect();
        assert_eq!(ids, ["v2"]);
    }

    #[test]
    fn markdown_notes_stay_out_of_sync_and_the_library_file() {
        let conn = memory_db();
        save_note_page(&conn, &note_video("v1", "One"), "private words", &tags(&["t"])).unwrap();
        let snapshot = library_snapshot(&conn, "dev-a").unwrap();
        assert!(!snapshot.contains("private words"));
        assert!(!snapshot.contains("video_note"));
    }

    #[test]
    fn saved_and_playlists_roundtrip_through_sync() {
        let a = memory_db();
        set_saved(&a, "v1", "One", "UC1", "Chan", 100, true).unwrap();
        assert!(is_saved(&a, "v1"));
        let list = create_playlist(&a, "Watch later").unwrap();
        add_to_playlist(&a, &list, "v1", "One", "UC1", "Chan", 100).unwrap();

        let mut b = memory_db();
        merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert!(is_saved(&b, "v1"));
        assert_eq!(list_playlists(&b)[0].item_count, 1);
        assert_eq!(list_playlist_items(&b, &list).len(), 1);

        // Removals propagate as tombstones instead of being resurrected.
        set_saved(&a, "v1", "", "", "", 0, false).unwrap();
        remove_from_playlist(&a, &list, "v1").unwrap();
        delete_playlist(&a, &list).unwrap();
        merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert!(!is_saved(&b, "v1"));
        assert!(list_playlists(&b).is_empty());
        assert!(list_playlist_items(&b, &list).is_empty());
    }

    #[test]
    fn deleting_history_removes_its_watch_time() {
        let conn = memory_db();
        for (id, title, seconds) in [("v1", "One", 30), ("v2", "Two", 20)] {
            record_watch(
                &conn,
                &WatchUpdate {
                    video_id: id,
                    title,
                    channel_id: "UC1",
                    channel_name: "Chan",
                    duration: 100,
                    position: seconds,
                    seconds,
                    new_view: true,
                },
            )
            .unwrap();
        }
        assert_eq!(stats_overview(&conn).total_seconds, 50);
        assert_eq!(stats_overview(&conn).total_videos, 2);

        delete_history_item(&conn, "v1").unwrap();
        let overview = stats_overview(&conn);
        assert_eq!(overview.total_seconds, 20);
        assert_eq!(overview.total_videos, 1);
    }

    #[test]
    fn only_changed_settings_travel_to_other_devices() {
        let a = memory_db();
        set_setting(&a, "sidebar_hover", "1").unwrap();
        let payload = export_payload(&a, "dev-a");
        assert!(payload
            .settings
            .iter()
            .any(|s| s.key == "sidebar_hover" && s.value == "1"));

        let mut b = memory_db();
        merge_payload(&mut b, &payload).unwrap();
        assert_eq!(get_setting(&b, "sidebar_hover").as_deref(), Some("1"));

        // A newer local edit is not rolled back by an older snapshot.
        set_setting(&b, "sidebar_hover", "0").unwrap();
        merge_payload(&mut b, &payload).unwrap();
        assert_eq!(get_setting(&b, "sidebar_hover").as_deref(), Some("0"));
    }

    /// A video opened from a list that knows little about it, or from nothing
    /// but its id, must not wipe what an earlier watch stored.
    #[test]
    fn a_sparse_card_does_not_blank_what_history_already_knows() {
        let conn = memory_db();
        let full = WatchUpdate {
            video_id: "v1",
            title: "One",
            channel_id: "UC1",
            channel_name: "Chan",
            duration: 100,
            position: 45,
            seconds: 45,
            new_view: true,
        };
        record_watch(&conn, &full).unwrap();
        let sparse = WatchUpdate {
            title: "",
            channel_id: "",
            channel_name: "",
            duration: 0,
            position: 60,
            seconds: 15,
            new_view: false,
            ..full
        };
        record_watch(&conn, &sparse).unwrap();

        let history = list_history(&conn, 10);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "One");
        assert_eq!(history[0].channel_id, "UC1");
        assert_eq!(history[0].channel_name, "Chan");
        assert_eq!(history[0].duration, 100);
        assert_eq!(history[0].position, 60);

        // What a later watch does know still replaces the stored values.
        let renamed = WatchUpdate { title: "One, remastered", duration: 120, ..full };
        record_watch(&conn, &renamed).unwrap();
        let history = list_history(&conn, 10);
        assert_eq!(history[0].title, "One, remastered");
        assert_eq!(history[0].duration, 120);
    }

    /// Nothing reads the Trending region any more. It stays in the table and
    /// still travels, so that installs of the older version keep syncing it
    /// among themselves.
    #[test]
    fn the_region_of_the_removed_trending_page_still_syncs() {
        let a = memory_db();
        set_setting(&a, "region", "DE").unwrap();
        let payload = export_payload(&a, "dev-a");
        assert!(payload.settings.iter().any(|s| s.key == "region" && s.value == "DE"));

        let mut b = memory_db();
        merge_payload(&mut b, &payload).unwrap();
        assert_eq!(get_setting(&b, "region").as_deref(), Some("DE"));
    }

    fn feed_video(id: &str, channel: &str, published: i64) -> FeedVideo {
        FeedVideo {
            video_id: id.into(),
            channel_id: channel.into(),
            title: format!("Video {id}"),
            channel_name: "Chan".into(),
            published,
            published_exact: true,
            views: 10,
            duration: 0,
            live: false,
        }
    }

    #[test]
    fn a_feed_video_is_cached_once_with_its_newest_numbers() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "Chan", "", true).unwrap();
        upsert_feed_videos(&conn, &[feed_video("v1", "UC1", 1_000)], 5).unwrap();
        let mut again = feed_video("v1", "UC1", 1_000);
        again.views = 25;
        again.title = "Renamed".into();
        upsert_feed_videos(&conn, &[again], 6).unwrap();

        let feed = list_feed(&conn, 200);
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].video_id, "v1");
        assert_eq!(feed[0].channel_id, "UC1");
        assert_eq!(feed[0].channel_name, "Chan");
        assert_eq!(feed[0].views, 25);
        assert_eq!(feed[0].title, "Renamed");
        assert_eq!(feed[0].published, 1_000);
        assert!(feed[0].published_exact);
    }

    /// The Videos tab only says "3 weeks ago", but it does know how long a
    /// video is, which the feed with the exact time does not.
    #[test]
    fn an_approximate_age_never_replaces_an_exact_time() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "Chan", "", true).unwrap();
        upsert_feed_videos(&conn, &[feed_video("v1", "UC1", 1_000)], 5).unwrap();
        let from_tab = FeedVideo {
            published: 900,
            published_exact: false,
            views: 30,
            duration: 213,
            ..feed_video("v1", "UC1", 0)
        };
        upsert_feed_videos(&conn, &[from_tab.clone()], 6).unwrap();
        let feed = list_feed(&conn, 200);
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].published, 1_000);
        assert!(feed[0].published_exact);
        assert_eq!(feed[0].views, 30);
        assert_eq!(feed[0].duration, 213);

        // The feed again: it does not forget the length it never knew.
        upsert_feed_videos(&conn, &[feed_video("v1", "UC1", 1_000)], 7).unwrap();
        assert_eq!(list_feed(&conn, 200)[0].duration, 213);

        // An approximate time gives way to a later one, and to an exact one.
        upsert_feed_videos(&conn, &[FeedVideo { video_id: "v2".into(), ..from_tab.clone() }], 7).unwrap();
        upsert_feed_videos(&conn, &[FeedVideo { video_id: "v2".into(), published: 880, ..from_tab }], 8).unwrap();
        let second = |conn: &Connection| list_feed(conn, 200).into_iter().find(|video| video.video_id == "v2").unwrap();
        assert_eq!(second(&conn).published, 880);
        assert!(!second(&conn).published_exact);
        upsert_feed_videos(&conn, &[feed_video("v2", "UC1", 910)], 9).unwrap();
        assert_eq!(second(&conn).published, 910);
        assert!(second(&conn).published_exact);
    }

    #[test]
    fn the_feed_is_newest_first_across_channels_and_capped() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        // 205 videos, alternating between the channels, each a second newer.
        let videos: Vec<FeedVideo> = (1..=205)
            .map(|n| feed_video(&format!("v{n}"), if n % 2 == 0 { "UC2" } else { "UC1" }, 1_000 + n))
            .collect();
        upsert_feed_videos(&conn, &videos, 5).unwrap();

        let feed = list_feed(&conn, 200);
        assert_eq!(feed.len(), 200);
        assert_eq!(feed[0].video_id, "v205");
        assert_eq!(feed[1].video_id, "v204");
        assert_eq!(feed[199].video_id, "v6");
        assert!(feed.windows(2).all(|pair| pair[0].published > pair[1].published));
        assert_eq!(list_feed(&conn, 3).len(), 3);
    }

    #[test]
    fn a_channel_is_stale_after_thirty_minutes() {
        let conn = memory_db();
        for id in ["UC1", "UC2", "UC3", "UC4"] {
            set_subscription(&conn, id, id, "", true).unwrap();
        }
        set_subscription(&conn, "UC5", "Gone", "", true).unwrap();
        set_subscription(&conn, "UC5", "Gone", "", false).unwrap();

        let minute = 60_000;
        let now = 1_795_990_000_000;
        stamp_feed_channel(&conn, "UC1", "ok", now - 10 * minute).unwrap();
        stamp_feed_channel(&conn, "UC2", "ok", now - 31 * minute).unwrap();
        // A channel that failed or had nothing was still asked.
        stamp_feed_channel(&conn, "UC4", "YouTube answered HTTP 500", now - 5 * minute).unwrap();

        // Never asked comes first, then the one asked longest ago.
        assert_eq!(stale_feed_channels(&conn, now), ["UC3", "UC2"]);
        assert_eq!(unfetched_feed_channels(&conn), ["UC3"]);

        stamp_feed_channel(&conn, "UC3", "empty", now).unwrap();
        stamp_feed_channel(&conn, "UC2", "ok", now).unwrap();
        assert!(stale_feed_channels(&conn, now).is_empty());
        assert!(unfetched_feed_channels(&conn).is_empty());
        // Half an hour on, all four are due again.
        assert_eq!(stale_feed_channels(&conn, now + 31 * minute).len(), 4);
    }

    #[test]
    fn an_unsubscribe_from_another_device_hides_the_channel() {
        let mut conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        upsert_feed_videos(&conn, &[feed_video("v1", "UC1", 1_000), feed_video("v2", "UC2", 2_000)], 5).unwrap();
        assert_eq!(list_feed(&conn, 200).len(), 2);

        let mut payload = export_payload(&conn, "dev-b");
        let gone = payload.subscriptions.iter_mut().find(|sub| sub.channel_id == "UC2").unwrap();
        gone.deleted = true;
        gone.updated_at += 1_000;
        merge_payload(&mut conn, &payload).unwrap();

        let feed = list_feed(&conn, 200);
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].video_id, "v1");
    }

    #[test]
    fn pruning_drops_only_what_is_no_longer_followed() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        upsert_feed_videos(&conn, &[feed_video("v1", "UC1", 1_000), feed_video("v2", "UC2", 2_000)], 5).unwrap();
        stamp_feed_channel(&conn, "UC1", "ok", 5).unwrap();
        stamp_feed_channel(&conn, "UC2", "ok", 5).unwrap();
        set_subscription(&conn, "UC2", "Two", "", false).unwrap();
        prune_feed(&conn).unwrap();

        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0)).unwrap()
        };
        assert_eq!(count("feed_videos"), 1);
        assert_eq!(count("feed_channels"), 1);
        assert_eq!(list_feed(&conn, 200)[0].video_id, "v1");

        // Followed again, the channel has no cache and is asked at once.
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        assert_eq!(unfetched_feed_channels(&conn), ["UC2"]);
    }

    #[test]
    fn the_feed_cache_stays_on_this_device() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        upsert_feed_videos(&conn, &[feed_video("cachedvideo", "UC1", 1_000)], 5).unwrap();
        stamp_feed_channel(&conn, "UC1", "a stamp that stays here", 5).unwrap();
        set_setting(&conn, "feed_cooldown_until", "123456789").unwrap();

        let payload = export_payload(&conn, "dev-a");
        assert_eq!(payload.version, 2);
        let written = serde_json::to_string(&payload).unwrap();
        for local in ["cachedvideo", "a stamp that stays here", "feed_cooldown_until", "123456789"] {
            assert!(!written.contains(local), "{local}");
        }
    }

    fn tab_names(conn: &Connection) -> Vec<String> {
        list_feed_tabs(conn).into_iter().map(|tab| tab.name).collect()
    }

    fn tab_channel_ids(conn: &Connection, tab_id: &str) -> Vec<String> {
        list_feed_tab_channels(conn, tab_id).into_iter().map(|row| row.channel_id).collect()
    }

    #[test]
    fn a_tab_is_made_renamed_moved_and_deleted_without_touching_subscriptions() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        let tech = create_feed_tab(&conn, "Tech").unwrap();
        let music = create_feed_tab(&conn, "Music").unwrap();
        let cars = create_feed_tab(&conn, "Detailing").unwrap();
        assert_eq!(tab_names(&conn), ["Tech", "Music", "Detailing"]);

        rename_feed_tab(&conn, &cars.tab_id, "Cars").unwrap();
        assert_eq!(tab_names(&conn), ["Tech", "Music", "Cars"]);

        move_feed_tab(&conn, &cars.tab_id, -1).unwrap();
        assert_eq!(tab_names(&conn), ["Tech", "Cars", "Music"]);
        move_feed_tab(&conn, &tech.tab_id, 1).unwrap();
        assert_eq!(tab_names(&conn), ["Cars", "Tech", "Music"]);
        // At an end, a move does nothing.
        move_feed_tab(&conn, &music.tab_id, 1).unwrap();
        move_feed_tab(&conn, &cars.tab_id, -1).unwrap();
        assert_eq!(tab_names(&conn), ["Cars", "Tech", "Music"]);

        set_feed_tab_channel(&conn, &tech.tab_id, "UC1", "One", "", true).unwrap();
        set_feed_tab_channel(&conn, &tech.tab_id, "UC9", "Not followed", "", true).unwrap();
        delete_feed_tab(&conn, &tech.tab_id).unwrap();
        assert_eq!(tab_names(&conn), ["Cars", "Music"]);
        // Its channels went with it, and the subscription stayed.
        assert!(tab_channel_ids(&conn, &tech.tab_id).is_empty());
        assert!(feed_tabs_of_channel(&conn, "UC1").is_empty());
        assert!(is_subscribed(&conn, "UC1"));
        assert!(!is_subscribed(&conn, "UC9"));
        // A tab made after a delete goes at the end.
        create_feed_tab(&conn, "News").unwrap();
        assert_eq!(tab_names(&conn), ["Cars", "Music", "News"]);
    }

    #[test]
    fn a_tab_name_is_trimmed_capped_and_unique_ignoring_case() {
        let conn = memory_db();
        assert_eq!(create_feed_tab(&conn, "   ").unwrap_err(), "Give the tab a name");
        let tech = create_feed_tab(&conn, "  Tech  ").unwrap();
        assert_eq!(tech.name, "Tech");
        assert_eq!(create_feed_tab(&conn, "tECH").unwrap_err(), "There is already a tab called tECH");
        assert_eq!(create_feed_tab(&conn, "Über").unwrap().name, "Über");
        assert!(create_feed_tab(&conn, "über").is_err(), "case is folded beyond ASCII");

        let longest = "x".repeat(FEED_TAB_NAME_MAX);
        assert!(create_feed_tab(&conn, &longest).is_ok());
        assert_eq!(
            create_feed_tab(&conn, &"y".repeat(FEED_TAB_NAME_MAX + 1)).unwrap_err(),
            "Keep the name to 40 characters"
        );

        // A tab may keep its own name, in another case, but not take another's.
        rename_feed_tab(&conn, &tech.tab_id, "TECH").unwrap();
        assert!(rename_feed_tab(&conn, &tech.tab_id, "über").is_err());
        assert!(rename_feed_tab(&conn, &tech.tab_id, "").is_err());
        assert_eq!(tab_names(&conn)[0], "TECH");

        // The name of a deleted tab is free again.
        delete_feed_tab(&conn, &tech.tab_id).unwrap();
        assert!(create_feed_tab(&conn, "Tech").is_ok());
    }

    #[test]
    fn a_channel_goes_in_and_out_of_a_tab_whether_subscribed_or_not() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        let other = create_feed_tab(&conn, "Other").unwrap();

        set_feed_tab_channel(&conn, &tab.tab_id, "UC1", "One", "", true).unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Two", "https://yt3.ggpht.com/two", true).unwrap();
        set_feed_tab_channel(&conn, &other.tab_id, "UC2", "Two", "", true).unwrap();
        assert_eq!(tab_channel_ids(&conn, &tab.tab_id), ["UC1", "UC2"]);
        assert_eq!(feed_tabs_of_channel(&conn, "UC2"), [tab.tab_id.clone(), other.tab_id.clone()]);
        // Putting a channel in a tab does not subscribe to it.
        assert!(!is_subscribed(&conn, "UC2"));
        assert_eq!(list_subscriptions(&conn).len(), 1);

        // Adding it again keeps one row and the avatar it has.
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Two", "", true).unwrap();
        let rows = list_feed_tab_channels(&conn, &tab.tab_id);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].channel_avatar, "https://yt3.ggpht.com/two");

        set_feed_tab_channel(&conn, &tab.tab_id, "UC1", "One", "", false).unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Two", "", false).unwrap();
        assert!(tab_channel_ids(&conn, &tab.tab_id).is_empty());
        assert_eq!(feed_tabs_of_channel(&conn, "UC2"), [other.tab_id.clone()]);
        // Taking it out of a tab does not unsubscribe either.
        assert!(is_subscribed(&conn, "UC1"));

        // An avatar is filled in where it is missing only.
        assert_eq!(set_feed_tab_channel_avatar(&conn, "UC2", "https://yt3.ggpht.com/new").unwrap(), 1);
        assert_eq!(list_feed_tab_channels(&conn, &other.tab_id)[0].channel_avatar, "https://yt3.ggpht.com/new");
        assert_eq!(set_feed_tab_channel_avatar(&conn, "UC2", "https://yt3.ggpht.com/other").unwrap(), 0);
    }

    #[test]
    fn all_shows_only_subscriptions_and_a_tab_only_its_own_channels_newest_first() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Two", "", true).unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC3", "Tab only", "", true).unwrap();
        upsert_feed_videos(
            &conn,
            &[
                feed_video("one", "UC1", 1_000),
                feed_video("two-old", "UC2", 2_000),
                feed_video("two-new", "UC2", 4_000),
                feed_video("three", "UC3", 3_000),
            ],
            5,
        )
        .unwrap();

        let ids = |rows: Vec<FeedVideo>| rows.into_iter().map(|row| row.video_id).collect::<Vec<_>>();
        assert_eq!(ids(list_feed(&conn, 200)), ["two-new", "two-old", "one"]);
        assert_eq!(ids(list_tab_feed(&conn, &tab.tab_id, 200)), ["two-new", "three", "two-old"]);
        assert!(list_tab_feed(&conn, "no-such-tab", 200).is_empty());
    }

    #[test]
    fn a_quiet_tab_still_shows_its_newest_videos_among_busy_channels() {
        let conn = memory_db();
        set_subscription(&conn, "UCbusy", "Busy", "", true).unwrap();
        let tab = create_feed_tab(&conn, "Quiet").unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UCquiet", "Quiet", "", true).unwrap();
        // The busy channel's 300 videos are all newer than the quiet one's 3.
        let mut videos: Vec<FeedVideo> =
            (1..=300).map(|n| feed_video(&format!("busy{n}"), "UCbusy", 10_000 + n)).collect();
        videos.extend((1..=3).map(|n| feed_video(&format!("quiet{n}"), "UCquiet", 100 + n)));
        upsert_feed_videos(&conn, &videos, 5).unwrap();

        let quiet = list_tab_feed(&conn, &tab.tab_id, 200);
        let ids: Vec<&str> = quiet.iter().map(|row| row.video_id.as_str()).collect();
        assert_eq!(ids, ["quiet3", "quiet2", "quiet1"]);
        assert_eq!(list_tab_feed(&conn, &tab.tab_id, 2).len(), 2);
        assert!(list_feed(&conn, 200).iter().all(|row| row.channel_id == "UCbusy"));
    }

    #[test]
    fn the_feed_follows_subscriptions_and_every_channel_in_a_tab() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC1", "One", "", true).unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Tab only", "", true).unwrap();
        let gone = create_feed_tab(&conn, "Gone").unwrap();
        set_feed_tab_channel(&conn, &gone.tab_id, "UC3", "Deleted tab", "", true).unwrap();
        delete_feed_tab(&conn, &gone.tab_id).unwrap();
        let out = create_feed_tab(&conn, "Out").unwrap();
        set_feed_tab_channel(&conn, &out.tab_id, "UC4", "Taken out", "", true).unwrap();
        set_feed_tab_channel(&conn, &out.tab_id, "UC4", "Taken out", "", false).unwrap();

        // Each channel once, though UC1 is both subscribed and in a tab.
        assert_eq!(followed_feed_channels(&conn), ["UC1", "UC2"]);
        assert_eq!(unfetched_feed_channels(&conn), ["UC1", "UC2"]);

        let minute = 60_000;
        let now = 1_795_990_000_000;
        stamp_feed_channel(&conn, "UC1", "ok", now - 40 * minute).unwrap();
        stamp_feed_channel(&conn, "UC2", "ok", now - 10 * minute).unwrap();
        assert!(unfetched_feed_channels(&conn).is_empty());
        assert_eq!(stale_feed_channels(&conn, now), ["UC1"]);
        assert_eq!(stale_feed_channels(&conn, now + 31 * minute), ["UC1", "UC2"]);
    }

    #[test]
    fn pruning_keeps_a_tab_only_channel_and_drops_one_followed_nowhere() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Two", "", true).unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC3", "Tab only", "", true).unwrap();
        upsert_feed_videos(
            &conn,
            &[feed_video("v1", "UC1", 1_000), feed_video("v2", "UC2", 2_000), feed_video("v3", "UC3", 3_000)],
            5,
        )
        .unwrap();
        for id in ["UC1", "UC2", "UC3"] {
            stamp_feed_channel(&conn, id, "ok", 5).unwrap();
        }

        // UC1 is followed nowhere now; UC2 is still in a tab.
        set_subscription(&conn, "UC1", "One", "", false).unwrap();
        set_subscription(&conn, "UC2", "Two", "", false).unwrap();
        prune_feed(&conn).unwrap();
        let cached: Vec<String> = read_ids(&conn, "SELECT video_id FROM feed_videos ORDER BY video_id", []);
        assert_eq!(cached, ["v2", "v3"]);
        let stamped: Vec<String> = read_ids(&conn, "SELECT channel_id FROM feed_channels ORDER BY channel_id", []);
        assert_eq!(stamped, ["UC2", "UC3"]);
        // "All" shows neither, the tab both.
        assert!(list_feed(&conn, 200).is_empty());
        assert_eq!(list_tab_feed(&conn, &tab.tab_id, 200).len(), 2);

        // Deleting the tab lets the next prune drop them too.
        delete_feed_tab(&conn, &tab.tab_id).unwrap();
        prune_feed(&conn).unwrap();
        assert!(read_ids(&conn, "SELECT video_id FROM feed_videos", []).is_empty());
    }

    #[test]
    fn selecting_a_tab_asks_only_for_its_channels_never_fetched() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        stamp_feed_channel(&conn, "UC1", "ok", 5).unwrap();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        assert!(unfetched_tab_channels(&conn, &tab.tab_id).is_empty());
        set_feed_tab_channel(&conn, &tab.tab_id, "UC1", "One", "", true).unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "New", "", true).unwrap();
        // UC1 was fetched for "All" already; only UC2 is asked for.
        assert_eq!(unfetched_tab_channels(&conn, &tab.tab_id), ["UC2"]);
        assert_eq!(unfetched_feed_channels(&conn), ["UC2"]);
        stamp_feed_channel(&conn, "UC2", "empty", 6).unwrap();
        assert!(unfetched_tab_channels(&conn, &tab.tab_id).is_empty());
    }

    #[test]
    fn tabs_and_their_channels_sync_with_tombstones_and_the_newer_edit_wins() {
        let mut a = memory_db();
        let tech = create_feed_tab(&a, "Tech").unwrap();
        let music = create_feed_tab(&a, "Music").unwrap();
        set_feed_tab_channel(&a, &tech.tab_id, "UC1", "One", "https://yt3.ggpht.com/one", true).unwrap();
        set_feed_tab_channel(&a, &music.tab_id, "UC2", "Two", "", true).unwrap();

        let mut b = memory_db();
        let report = merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert_eq!((report.feed_tabs, report.feed_tab_channels), (2, 2));
        assert_eq!(tab_names(&b), ["Tech", "Music"]);
        assert_eq!(list_feed_tab_channels(&b, &tech.tab_id)[0].channel_avatar, "https://yt3.ggpht.com/one");
        assert_eq!(followed_feed_channels(&b), ["UC1", "UC2"]);

        // B renames and reorders, A deletes Music and takes UC1 out of Tech.
        rename_feed_tab(&b, &tech.tab_id, "Gadgets").unwrap();
        move_feed_tab(&b, &music.tab_id, -1).unwrap();
        // A's edits come later: a tie in the same millisecond would keep both.
        std::thread::sleep(std::time::Duration::from_millis(5));
        delete_feed_tab(&a, &music.tab_id).unwrap();
        set_feed_tab_channel(&a, &tech.tab_id, "UC1", "One", "", false).unwrap();
        merge_payload(&mut a, &export_payload(&b, "dev-b")).unwrap();
        merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        for conn in [&a, &b] {
            assert_eq!(tab_names(conn), ["Gadgets"]);
            assert!(tab_channel_ids(conn, &tech.tab_id).is_empty());
            assert!(tab_channel_ids(conn, &music.tab_id).is_empty());
            assert!(followed_feed_channels(conn).is_empty());
        }

        // Merging an old copy again brings nothing back.
        let mut old = memory_db();
        merge_payload(&mut old, &export_payload(&a, "dev-a")).unwrap();
        let again = merge_payload(&mut a, &export_payload(&old, "dev-old")).unwrap();
        assert_eq!((again.feed_tabs, again.feed_tab_channels), (0, 0));
    }

    #[test]
    fn a_sync_file_from_before_tabs_reads_and_leaves_the_tabs_here_alone() {
        let mut conn = memory_db();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC1", "One", "", true).unwrap();
        let old = r#"{"version":2,"generated_at":1,"generated_by":"old","subscriptions":[
            {"channel_id":"UC2","channel_name":"Two","updated_at":5}]}"#;
        let payload: SyncPayload = serde_json::from_str(old).unwrap();
        assert!(payload.feed_tabs.is_empty() && payload.feed_tab_channels.is_empty());
        merge_payload(&mut conn, &payload).unwrap();
        assert_eq!(tab_names(&conn), ["Tech"]);
        assert_eq!(tab_channel_ids(&conn, &tab.tab_id), ["UC1"]);
        assert!(is_subscribed(&conn, "UC2"));

        // A file with tabs keeps the format an older build accepts, and the
        // library file carries them.
        let written = library_snapshot(&conn, "dev-a").unwrap();
        let read: SyncPayload = serde_json::from_str(&written).unwrap();
        assert_eq!(read.version, 2);
        assert_eq!(read.feed_tabs.len(), 1);
        assert_eq!(read.feed_tab_channels.len(), 1);
    }

    fn podcast(id: &str, title: &str) -> Podcast {
        Podcast {
            playlist_id: id.into(),
            title: title.into(),
            channel_id: format!("UC{id}"),
            channel_name: format!("{title} channel"),
            cover: format!("https://i.ytimg.com/pl_c/{id}/studio_square_thumbnail.jpg"),
            ..Default::default()
        }
    }

    fn episode(podcast: &str, video: &str, published: i64, position: i64) -> PodcastEpisode {
        PodcastEpisode {
            playlist_id: podcast.into(),
            video_id: video.into(),
            title: format!("Episode {video}"),
            published,
            published_exact: true,
            position,
            ..Default::default()
        }
    }

    fn followed_ids(conn: &Connection) -> Vec<String> {
        list_podcasts(conn).into_iter().map(|podcast| podcast.playlist_id).collect()
    }

    fn feed_ids(conn: &Connection) -> Vec<String> {
        list_podcast_feed(conn, 100).into_iter().map(|episode| episode.video_id).collect()
    }

    #[test]
    fn follow_unfollow_and_follow_again_keep_one_row_with_a_tombstone_between() {
        let conn = memory_db();
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        set_podcast_follow(&conn, &podcast("PLb", "Beta"), true).unwrap();
        // The newest follow first.
        assert_eq!(followed_ids(&conn), ["PLb", "PLa"]);
        let first = &list_podcasts(&conn)[1];
        assert_eq!((first.title.as_str(), first.channel_name.as_str()), ("Alpha", "Alpha channel"));

        set_podcast_follow(&conn, &podcast("PLa", ""), false).unwrap();
        assert_eq!(followed_ids(&conn), ["PLb"]);
        let tombstone: (i64, String) = conn
            .query_row("SELECT deleted, title FROM podcasts WHERE playlist_id = 'PLa'", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(tombstone, (1, "Alpha".into()));

        // Following again comes back to the top, keeping what it knew.
        std::thread::sleep(std::time::Duration::from_millis(3));
        let mut again = podcast("PLa", "");
        again.cover.clear();
        set_podcast_follow(&conn, &again, true).unwrap();
        assert_eq!(followed_ids(&conn), ["PLa", "PLb"]);
        assert_eq!(list_podcasts(&conn)[0].title, "Alpha");
        assert!(list_podcasts(&conn)[0].cover.ends_with("studio_square_thumbnail.jpg"));
    }

    #[test]
    fn following_a_podcast_does_not_subscribe_to_its_channel() {
        let conn = memory_db();
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), true).unwrap();
        assert!(list_subscriptions(&conn).is_empty());
        assert!(!is_subscribed(&conn, "UCPLa"));
        assert!(followed_feed_channels(&conn).is_empty());
        // And unfollowing leaves a subscription to the channel alone.
        set_subscription(&conn, "UCPLa", "Alpha channel", "", true).unwrap();
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), false).unwrap();
        assert!(is_subscribed(&conn, "UCPLa"));
    }

    #[test]
    fn the_episode_feed_is_newest_first_across_podcasts() {
        let conn = memory_db();
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), true).unwrap();
        set_podcast_follow(&conn, &podcast("PLb", "Beta"), true).unwrap();
        upsert_podcast_episodes(&conn, &[episode("PLa", "a1", 300, 0), episode("PLa", "a2", 100, 1)], 9).unwrap();
        // Two without a date, after every dated one, in their fetched order.
        let undated = [episode("PLb", "b0", 0, 1), episode("PLb", "b1", 200, 0), episode("PLb", "bx", 0, 2)];
        upsert_podcast_episodes(&conn, &undated, 9).unwrap();
        assert_eq!(feed_ids(&conn), ["a1", "b1", "a2", "b0", "bx"]);
        let first = &list_podcast_feed(&conn, 1)[0];
        assert_eq!(first.podcast_title, "Alpha");

        // Seen again with an approximate time: the exact one stays.
        let mut approximate = episode("PLa", "a2", 900, 3);
        approximate.published_exact = false;
        approximate.duration = 0;
        upsert_podcast_episodes(&conn, &[approximate], 10).unwrap();
        assert_eq!(feed_ids(&conn), ["a1", "b1", "a2", "b0", "bx"]);
    }

    #[test]
    fn pruning_forgets_an_unfollowed_podcast_and_keeps_the_newest_episodes() {
        let conn = memory_db();
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), true).unwrap();
        set_podcast_follow(&conn, &podcast("PLb", "Beta"), true).unwrap();
        let many: Vec<PodcastEpisode> =
            (0..60).map(|n| episode("PLa", &format!("a{n:02}"), 1_000 + n, 59 - n)).collect();
        upsert_podcast_episodes(&conn, &many, 5).unwrap();
        upsert_podcast_episodes(&conn, &[episode("PLb", "b1", 50, 0)], 5).unwrap();
        stamp_podcast(&conn, "PLa", "ok", 5).unwrap();
        stamp_podcast(&conn, "PLb", "ok", 5).unwrap();

        set_podcast_follow(&conn, &podcast("PLb", "Beta"), false).unwrap();
        // Hidden at once, before any pruning.
        assert!(!feed_ids(&conn).contains(&"b1".to_string()));
        prune_podcast_episodes(&conn).unwrap();
        let left: i64 = conn.query_row("SELECT COUNT(*) FROM podcast_episodes", [], |row| row.get(0)).unwrap();
        assert_eq!(left, PODCAST_EPISODES_KEPT);
        assert_eq!(feed_ids(&conn)[0], "a59");
        assert!(!feed_ids(&conn).contains(&"a09".to_string()));
        // Following it again asks for it at once.
        set_podcast_follow(&conn, &podcast("PLb", "Beta"), true).unwrap();
        assert_eq!(unfetched_podcasts(&conn), ["PLb"]);
    }

    #[test]
    fn a_podcast_is_due_half_an_hour_after_it_was_asked() {
        let conn = memory_db();
        let now = 10 * 60 * 60_000;
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), true).unwrap();
        set_podcast_follow(&conn, &podcast("PLb", "Beta"), true).unwrap();
        set_podcast_follow(&conn, &podcast("PLc", "Gamma"), true).unwrap();
        stamp_podcast(&conn, "PLa", "ok", now - FEED_FRESH_MS - 1).unwrap();
        stamp_podcast(&conn, "PLb", "ok", now - FEED_FRESH_MS + 1).unwrap();
        // Never asked first, then the one asked longest ago; a failure waits too.
        assert_eq!(stale_podcasts(&conn, now), ["PLc", "PLa"]);
        stamp_podcast(&conn, "PLc", "HTTP 500", now).unwrap();
        assert_eq!(stale_podcasts(&conn, now), ["PLa"]);
        assert_eq!(followed_podcasts(&conn), ["PLa", "PLb", "PLc"]);
        // An unfollowed podcast is never due.
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), false).unwrap();
        assert!(stale_podcasts(&conn, now).is_empty());
    }

    #[test]
    fn followed_podcasts_sync_with_tombstones_and_the_newer_edit_wins() {
        let mut a = memory_db();
        set_podcast_follow(&a, &podcast("PLa", "Alpha"), true).unwrap();
        set_podcast_follow(&a, &podcast("PLb", "Beta"), true).unwrap();
        let mut b = memory_db();
        let report = merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert_eq!(report.podcasts, 2);
        assert_eq!(report.records_applied, 2);
        let mut ids = followed_ids(&b);
        ids.sort();
        assert_eq!(ids, ["PLa", "PLb"]);
        assert!(list_subscriptions(&b).is_empty());

        // B unfollows Beta, then A follows Gamma; both reach both.
        set_podcast_follow(&b, &podcast("PLb", "Beta"), false).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        set_podcast_follow(&a, &podcast("PLc", "Gamma"), true).unwrap();
        merge_payload(&mut a, &export_payload(&b, "dev-b")).unwrap();
        merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        for conn in [&a, &b] {
            let mut ids = followed_ids(conn);
            ids.sort();
            assert_eq!(ids, ["PLa", "PLc"]);
        }

        // An old copy brings nothing back.
        let mut old = memory_db();
        set_podcast_follow(&old, &podcast("PLb", "Beta"), true).unwrap();
        conn_set_updated(&old, "PLb", 1);
        let again = merge_payload(&mut a, &export_payload(&old, "dev-old")).unwrap();
        assert_eq!(again.podcasts, 0);
        assert!(!followed_ids(&a).contains(&"PLb".to_string()));
        // The episode cache is not part of it.
        upsert_podcast_episodes(&a, &[episode("PLa", "a1", 5, 0)], 1).unwrap();
        merge_payload(&mut old, &export_payload(&a, "dev-a")).unwrap();
        let cached: i64 = old.query_row("SELECT COUNT(*) FROM podcast_episodes", [], |row| row.get(0)).unwrap();
        assert_eq!(cached, 0);
    }

    fn conn_set_updated(conn: &Connection, id: &str, updated_at: i64) {
        conn.execute("UPDATE podcasts SET updated_at = ?2 WHERE playlist_id = ?1", params![id, updated_at]).unwrap();
    }

    #[test]
    fn a_sync_file_from_before_podcasts_reads_and_leaves_the_follows_here_alone() {
        let mut conn = memory_db();
        set_podcast_follow(&conn, &podcast("PLa", "Alpha"), true).unwrap();
        let old = r#"{"version":2,"generated_at":1,"generated_by":"old","subscriptions":[
            {"channel_id":"UC2","channel_name":"Two","updated_at":5}]}"#;
        let payload: SyncPayload = serde_json::from_str(old).unwrap();
        assert!(payload.podcasts.is_empty());
        merge_payload(&mut conn, &payload).unwrap();
        assert_eq!(followed_ids(&conn), ["PLa"]);
        assert!(is_subscribed(&conn, "UC2"));

        // The library file carries the follows, in the format an older build
        // accepts.
        let written = library_snapshot(&conn, "dev-a").unwrap();
        let read: SyncPayload = serde_json::from_str(&written).unwrap();
        assert_eq!(read.version, 2);
        assert_eq!(read.podcasts.len(), 1);
        assert_eq!(read.podcasts[0].title, "Alpha");
        let mut fresh = memory_db();
        merge_payload(&mut fresh, &read).unwrap();
        assert_eq!(list_podcasts(&fresh)[0].cover, podcast("PLa", "Alpha").cover);
    }

    #[test]
    fn a_hidden_subscription_leaves_all_and_stays_subscribed_and_in_its_tabs() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_subscription(&conn, "UC2", "Two", "", true).unwrap();
        let tab = create_feed_tab(&conn, "Tech").unwrap();
        set_feed_tab_channel(&conn, &tab.tab_id, "UC2", "Two", "", true).unwrap();
        upsert_feed_videos(
            &conn,
            &[feed_video("one", "UC1", 1_000), feed_video("two-old", "UC2", 2_000), feed_video("two-new", "UC2", 4_000)],
            5,
        )
        .unwrap();
        let ids = |rows: Vec<FeedVideo>| rows.into_iter().map(|row| row.video_id).collect::<Vec<_>>();

        set_feed_hidden(&conn, "UC2", true).unwrap();
        assert_eq!(ids(list_feed(&conn, 200)), ["one"]);
        // Left out before the limit, so the page still fills.
        assert_eq!(ids(list_feed(&conn, 1)), ["one"]);
        assert_eq!(feed_hidden_channels(&conn), HashSet::from(["UC2".to_string()]));
        assert!(is_subscribed(&conn, "UC2"));
        assert_eq!(list_subscriptions(&conn).len(), 2);
        assert_eq!(ids(list_tab_feed(&conn, &tab.tab_id, 200)), ["two-new", "two-old"]);
        // Its feed is still asked for, so showing it again needs no refresh.
        assert!(followed_feed_channels(&conn).contains(&"UC2".to_string()));
        prune_feed(&conn).unwrap();

        set_feed_hidden(&conn, "UC2", false).unwrap();
        assert_eq!(ids(list_feed(&conn, 200)), ["two-new", "two-old", "one"]);
        assert!(feed_hidden_channels(&conn).is_empty());
    }

    #[test]
    fn subscribing_afresh_shows_a_channel_that_was_hidden() {
        let conn = memory_db();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        set_feed_hidden(&conn, "UC1", true).unwrap();
        set_subscription(&conn, "UC1", "One", "", false).unwrap();
        set_subscription(&conn, "UC1", "One", "", true).unwrap();
        assert!(feed_hidden_channels(&conn).is_empty());
    }

    #[test]
    fn hidden_channels_sync_and_the_newer_choice_wins() {
        let mut a = memory_db();
        set_subscription(&a, "UC1", "One", "", true).unwrap();
        set_feed_hidden(&a, "UC1", true).unwrap();
        let mut b = memory_db();
        let report = merge_payload(&mut b, &export_payload(&a, "dev-a")).unwrap();
        assert_eq!(report.feed_hidden, 1);
        assert_eq!(report.records_applied, 2);
        assert_eq!(feed_hidden_channels(&b), HashSet::from(["UC1".to_string()]));

        // B shows the channel again; that reaches A, and A's older copy of
        // the hide brings nothing back.
        let old = export_payload(&a, "dev-a");
        std::thread::sleep(std::time::Duration::from_millis(3));
        set_feed_hidden(&b, "UC1", false).unwrap();
        merge_payload(&mut a, &export_payload(&b, "dev-b")).unwrap();
        assert!(feed_hidden_channels(&a).is_empty());
        let again = merge_payload(&mut a, &old).unwrap();
        assert_eq!(again.feed_hidden, 0);
        assert!(feed_hidden_channels(&a).is_empty());

        // A file from a build before this has no such field.
        let before = r#"{"version":2,"generated_at":1,"generated_by":"old","subscriptions":[]}"#;
        let payload: SyncPayload = serde_json::from_str(before).unwrap();
        assert!(payload.feed_hidden.is_empty());
        set_feed_hidden(&a, "UC1", true).unwrap();
        merge_payload(&mut a, &payload).unwrap();
        assert_eq!(feed_hidden_channels(&a), HashSet::from(["UC1".to_string()]));
    }

    fn download(conn: &Connection, video_id: &str) -> Download {
        list_downloads(conn)
            .into_iter()
            .find(|row| row.video_id == video_id)
            .expect("the video has a row")
    }

    #[test]
    fn a_video_has_one_download_row_and_a_finished_one_is_queued_again_in_it() {
        let conn = memory_db();
        assert!(queue_download(&conn, "dQw4w9WgXcQ", "Title", "Channel", 100).unwrap());
        // Already waiting: nothing is added and nothing changes.
        assert!(!queue_download(&conn, "dQw4w9WgXcQ", "Title", "Channel", 200).unwrap());
        let rows = list_downloads(&conn);
        assert_eq!(rows.len(), 1);
        let id = rows[0].id;
        assert_eq!(rows[0].state, DownloadState::Queued);
        assert_eq!((rows[0].created_at, rows[0].updated_at), (100, 100));
        assert_eq!((rows[0].title.as_str(), rows[0].channel_name.as_str()), ("Title", "Channel"));

        set_download_state(&conn, id, DownloadState::Running, "", "", 300).unwrap();
        assert!(!queue_download(&conn, "dQw4w9WgXcQ", "Title", "Channel", 400).unwrap());
        assert_eq!(download(&conn, "dQw4w9WgXcQ").state, DownloadState::Running);

        set_download_state(&conn, id, DownloadState::Done, "D:/Videos/Title.mp4", "", 500).unwrap();
        let done = download(&conn, "dQw4w9WgXcQ");
        assert_eq!((done.state, done.file_path.as_str()), (DownloadState::Done, "D:/Videos/Title.mp4"));

        // "Download again" reuses the row.
        assert!(queue_download(&conn, "dQw4w9WgXcQ", "Title", "Channel", 600).unwrap());
        let rows = list_downloads(&conn);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].state), (id, DownloadState::Queued));
        assert_eq!(rows[0].file_path, "");
        assert_eq!((rows[0].created_at, rows[0].updated_at), (100, 600));
    }

    #[test]
    fn an_interrupted_cloud_upload_keeps_the_completed_local_file() {
        let conn = memory_db();
        let video = "running0001";
        assert!(queue_download(&conn, video, "Title", "Channel", 100).unwrap());
        let id = download(&conn, video).id;
        set_download_state(&conn, id, DownloadState::Running, "D:/Videos/Done.mp4", "", 200).unwrap();

        interrupt_downloads(&conn, 900).unwrap();

        let row = download(&conn, video);
        assert_eq!(row.state, DownloadState::Done);
        assert_eq!(row.file_path, "D:/Videos/Done.mp4");
        assert_eq!(row.error, "Cloud upload was interrupted.");
    }

    #[test]
    fn downloads_cut_short_by_a_shutdown_load_as_interrupted_and_retry_queues_them() {
        let conn = memory_db();
        for (n, video) in ["running0001", "queued00001", "done0000001", "failed00001"].iter().enumerate() {
            assert!(queue_download(&conn, video, "Title", "Channel", 100 + n as i64).unwrap());
        }
        let id = |video: &str| download(&conn, video).id;
        set_download_state(&conn, id("running0001"), DownloadState::Running, "", "", 200).unwrap();
        set_download_state(&conn, id("done0000001"), DownloadState::Done, "D:/Videos/Done.mp4", "", 200).unwrap();
        set_download_state(&conn, id("failed00001"), DownloadState::Failed, "", "This video is unavailable", 200)
            .unwrap();

        // What the next launch does before it shows the list.
        interrupt_downloads(&conn, 900).unwrap();
        assert_eq!(download(&conn, "running0001").state, DownloadState::Interrupted);
        assert_eq!(download(&conn, "queued00001").state, DownloadState::Interrupted);
        // No partial file is reported as finished, and what did finish stays.
        assert_eq!(download(&conn, "running0001").file_path, "");
        let done = download(&conn, "done0000001");
        assert_eq!((done.state, done.file_path.as_str()), (DownloadState::Done, "D:/Videos/Done.mp4"));
        let failed = download(&conn, "failed00001");
        assert_eq!((failed.state, failed.error.as_str()), (DownloadState::Failed, "This video is unavailable"));

        // Retry.
        assert!(queue_download(&conn, "running0001", "Title", "Channel", 950).unwrap());
        assert_eq!(download(&conn, "running0001").state, DownloadState::Queued);
        assert!(queue_download(&conn, "failed00001", "Title", "Channel", 960).unwrap());
        let retried = download(&conn, "failed00001");
        assert_eq!((retried.state, retried.error.as_str()), (DownloadState::Queued, ""));
    }

    #[test]
    fn downloads_list_newest_first_and_only_a_finished_one_leaves_the_list() {
        let conn = memory_db();
        queue_download(&conn, "oldest00001", "Oldest", "Channel", 100).unwrap();
        queue_download(&conn, "middle00001", "Middle", "Channel", 200).unwrap();
        queue_download(&conn, "newest00001", "Newest", "Channel", 300).unwrap();
        let order = |conn: &Connection| -> Vec<String> {
            list_downloads(conn).into_iter().map(|row| row.video_id).collect()
        };
        assert_eq!(order(&conn), ["newest00001", "middle00001", "oldest00001"]);

        // Waiting and running entries have work attached; they are cancelled
        // first, never dropped from the list.
        let middle = download(&conn, "middle00001").id;
        remove_download(&conn, middle).unwrap();
        set_download_state(&conn, middle, DownloadState::Running, "", "", 400).unwrap();
        remove_download(&conn, middle).unwrap();
        assert_eq!(order(&conn), ["newest00001", "middle00001", "oldest00001"]);

        set_download_state(&conn, middle, DownloadState::Cancelled, "", "", 500).unwrap();
        remove_download(&conn, middle).unwrap();
        assert_eq!(order(&conn), ["newest00001", "oldest00001"]);
    }

    #[test]
    fn the_download_list_and_its_folder_stay_on_this_device() {
        let conn = memory_db();
        queue_download(&conn, "localvideo1", "a title that stays here", "a channel that stays here", 5).unwrap();
        set_setting(&conn, "download_folder", "D:/a folder that stays here").unwrap();
        assert!(!SYNCED_SETTINGS.contains(&"download_folder"));

        let payload = export_payload(&conn, "dev-a");
        assert_eq!(payload.version, 2);
        let written = serde_json::to_string(&payload).unwrap();
        for local in [
            "localvideo1",
            "a title that stays here",
            "a channel that stays here",
            "download_folder",
            "a folder that stays here",
        ] {
            assert!(!written.contains(local), "{local}");
        }
    }

    /// A made-up, well-formed channel id with its title, as a Takeout file
    /// lists it.
    fn takeout_channel(n: usize) -> (String, String) {
        (format!("UC{n:022}"), format!("Channel {n}"))
    }

    /// Every column of every subscription row, tombstones included.
    fn subscription_rows(conn: &Connection) -> Vec<(String, String, String, i64, i64, i64)> {
        let mut stmt = conn
            .prepare(
                "SELECT channel_id, channel_name, channel_avatar, subscribed_at, updated_at, deleted
                 FROM subscriptions ORDER BY channel_id",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
            })
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    /// A file in the temporary folder that no other test uses.
    fn temp_file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("unlistd-db-test-{}-{name}", std::process::id()))
    }

    /// Covers AE2: 250 channels in the file, 30 of them already followed.
    #[test]
    fn a_takeout_import_adds_what_is_new_and_leaves_the_rest_alone() {
        let mut conn = memory_db();
        let channels: Vec<_> = (0..250).map(takeout_channel).collect();
        for (n, (id, _)) in channels.iter().enumerate().take(30) {
            set_subscription(&conn, id, &format!("Name Here {n}"), &format!("https://yt3.ggpht.com/a{n}"), true)
                .unwrap();
            // Followed long ago, each at its own moment.
            conn.execute(
                "UPDATE subscriptions SET subscribed_at = ?2, updated_at = ?3 WHERE channel_id = ?1",
                params![id, 1_000 + n as i64, 2_000 + n as i64],
            )
            .unwrap();
        }
        let before = subscription_rows(&conn);
        assert_eq!(before.len(), 30);
        assert_eq!(before[7].1, "Name Here 7");
        assert_eq!(before[7].2, "https://yt3.ggpht.com/a7");
        assert_eq!((before[7].3, before[7].4), (1_007, 2_007));

        let report = import_subscriptions(&mut conn, &channels).unwrap();
        assert_eq!(report, SubscriptionImport { added: 220, already: 30 });
        assert_eq!(report.summary(), "220 added, 30 already subscribed");

        // The 30 kept their name, avatar and both stamps.
        let after = subscription_rows(&conn);
        assert_eq!(after.len(), 250);
        assert_eq!(after[..30], before[..]);
        // A new one is live under the title of the file, stamped now.
        let added = &after[249];
        assert_eq!((added.0.as_str(), added.1.as_str(), added.2.as_str()), ("UC0000000000000000000249", "Channel 249", ""));
        assert!(added.3 > 2_100 && added.3 == added.4 && added.5 == 0, "{added:?}");
        assert_eq!(list_subscriptions(&conn).len(), 250);

        // The same file again changes nothing at all.
        let again = import_subscriptions(&mut conn, &channels).unwrap();
        assert_eq!(again, SubscriptionImport { added: 0, already: 250 });
        assert_eq!(again.summary(), "0 added, 250 already subscribed");
        assert_eq!(subscription_rows(&conn), after);
    }

    #[test]
    fn a_takeout_import_brings_back_an_unsubscribed_channel_for_good() {
        let mut conn = memory_db();
        let (id, title) = takeout_channel(1);
        set_subscription(&conn, &id, "Old Name", "https://yt3.ggpht.com/kept", true).unwrap();
        set_subscription(&conn, &id, "", "", false).unwrap();
        // The unsubscribe is stamped later than this device's clock reads now,
        // as one that arrived from a device with a fast clock is.
        let tombstone_at = now_ms() + 60_000;
        conn.execute("UPDATE subscriptions SET updated_at = ?1", params![tombstone_at]).unwrap();
        assert!(!is_subscribed(&conn, &id));
        // What the other device still holds, and sends at the next sync.
        let other_device = export_payload(&conn, "dev-b");
        assert!(other_device.subscriptions[0].deleted);

        let before = now_ms();
        let report = import_subscriptions(&mut conn, &[(id.clone(), title)]).unwrap();
        assert_eq!(report, SubscriptionImport { added: 1, already: 0 });
        let rows = subscription_rows(&conn);
        let (_, name, avatar, subscribed_at, updated_at, deleted) = rows[0].clone();
        assert_eq!((name.as_str(), avatar.as_str(), deleted), ("Channel 1", "https://yt3.ggpht.com/kept", 0));
        assert!(subscribed_at >= before, "{subscribed_at}");
        assert!(updated_at > tombstone_at, "{updated_at} is not after {tombstone_at}");

        merge_payload(&mut conn, &other_device).unwrap();
        assert!(is_subscribed(&conn, &id), "the old unsubscribe must not win the next sync");
    }

    #[test]
    fn a_failed_takeout_import_adds_nothing() {
        let mut conn = memory_db();
        let channels: Vec<_> = (0..3).map(takeout_channel).collect();
        // The second insert fails, after the first has run.
        conn.execute_batch(
            "CREATE TRIGGER refuse_one BEFORE INSERT ON subscriptions
             WHEN NEW.channel_id = 'UC0000000000000000000001'
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
        assert!(import_subscriptions(&mut conn, &channels).is_err());
        assert!(subscription_rows(&conn).is_empty());
    }

    #[test]
    fn a_library_file_carries_the_whole_library_to_an_empty_install() {
        let a = memory_db();
        set_subscription(&a, "UC0000000000000000000001", "Followed", "https://yt3.ggpht.com/f", true).unwrap();
        set_subscription(&a, "UC0000000000000000000002", "Dropped", "", true).unwrap();
        set_subscription(&a, "UC0000000000000000000002", "", "", false).unwrap();
        record_watch(
            &a,
            &WatchUpdate {
                video_id: "watchedvid1",
                title: "Watched",
                channel_id: "UC0000000000000000000001",
                channel_name: "Followed",
                duration: 600,
                position: 240,
                seconds: 240,
                new_view: true,
            },
        )
        .unwrap();
        set_saved(&a, "savedvideo1", "Saved", "UC0000000000000000000001", "Followed", 300, true).unwrap();
        let list = create_playlist(&a, "Cooking").unwrap();
        add_to_playlist(&a, &list, "listvideo01", "Listed", "UC0000000000000000000001", "Followed", 120).unwrap();

        let path = temp_file("library.json");
        std::fs::write(&path, library_snapshot(&a, "dev-a").unwrap()).unwrap();
        let read = read_library(&path);
        std::fs::remove_file(&path).unwrap();

        let mut b = memory_db();
        merge_payload(&mut b, &read.unwrap()).unwrap();

        let subs = list_subscriptions(&b);
        assert_eq!(subs.len(), 1);
        assert_eq!(
            (subs[0].channel_id.as_str(), subs[0].channel_name.as_str(), subs[0].channel_avatar.as_str()),
            ("UC0000000000000000000001", "Followed", "https://yt3.ggpht.com/f")
        );
        let history = list_history(&b, 10);
        assert_eq!(history.len(), 1);
        assert_eq!((history[0].video_id.as_str(), history[0].title.as_str(), history[0].position), ("watchedvid1", "Watched", 240));
        assert_eq!(stats_overview(&b).total_seconds, 240);
        let saved = list_saved(&b, 10);
        assert_eq!(saved.len(), 1);
        assert_eq!((saved[0].video_id.as_str(), saved[0].title.as_str()), ("savedvideo1", "Saved"));
        let playlists = list_playlists(&b);
        assert_eq!(playlists.len(), 1);
        assert_eq!((playlists[0].name.as_str(), playlists[0].item_count), ("Cooking", 1));
        assert_eq!(list_playlist_items(&b, &list)[0].video_id, "listvideo01");
    }

    /// A backup is a snapshot, so what it holds is merged like a sync: a
    /// deletion made after it was written is newer and stays.
    #[test]
    fn a_library_import_does_not_bring_back_what_was_deleted_since() {
        let mut conn = memory_db();
        set_subscription(&conn, "UC0000000000000000000001", "Kept", "", true).unwrap();
        set_subscription(&conn, "UC0000000000000000000002", "Dropped Later", "", true).unwrap();
        let path = temp_file("backup.json");
        std::fs::write(&path, library_snapshot(&conn, "dev-a").unwrap()).unwrap();
        set_subscription(&conn, "UC0000000000000000000002", "", "", false).unwrap();

        let read = read_library(&path);
        std::fs::remove_file(&path).unwrap();
        merge_payload(&mut conn, &read.unwrap()).unwrap();
        let subs = list_subscriptions(&conn);
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].channel_name, "Kept");
    }

    #[test]
    fn a_file_that_is_not_a_library_is_refused_in_one_line() {
        let path = temp_file("not-a-library");
        let read = |content: &str| {
            std::fs::write(&path, content).unwrap();
            read_library(&path).err()
        };
        let refusal = Some("This file is not a UnlistD library.".to_string());
        assert_eq!(read("Channel Id,Channel Url,Channel Title\n"), refusal);
        assert_eq!(read(""), refusal);
        assert_eq!(read("[1, 2, 3]"), refusal);
        // Some other program's json, which has none of a library's fields.
        assert_eq!(read(r#"{"subscriptions": "none", "app": "other"}"#), refusal);
        assert_eq!(read(r#"{"app": "other", "items": []}"#), refusal);

        // A library from a newer UnlistD is read, and refused by the merge.
        std::fs::write(&path, r#"{"version": 3, "subscriptions": []}"#).unwrap();
        let newer = read_library(&path).unwrap();
        assert!(merge_payload(&mut memory_db(), &newer).is_err());

        // Larger than any library: refused by its size, before it is read.
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(256 * 1024 * 1024 + 1).unwrap();
        drop(file);
        let too_large = read_library(&path).err();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(too_large, Some("This file is too large to be a UnlistD library.".to_string()));

        let missing = read_library(&path).err().unwrap();
        assert!(missing.starts_with("The file could not be opened"), "{missing}");
    }

    /// The library file is the sync snapshot, so the same synced preferences
    /// travel in it and nothing else from the settings table does. A key
    /// added to the list would start leaving the device in both.
    #[test]
    fn a_library_file_holds_only_the_synced_preferences() {
        let synced = [
            "region",
            "playback",
            "wide_player",
            "playback_speed",
            "quality",
            "previews",
            "sidebar_visible",
            "sidebar_hover",
            "top_bar_pinned",
            "watch_zoom",
            "anim_speed",
            "history_enabled",
            "autoplay_next",
            "view_watch_up_next",
            "view_watch_description",
            "view_watch_comments",
            "view_search_titles",
        ];
        assert_eq!(SYNCED_SETTINGS, synced);

        let conn = memory_db();
        for key in synced {
            set_setting(&conn, key, "1").unwrap();
        }
        let local = [
            ("ai_key", "local-ai-secret"),
            ("sync_webdav_pass", "local-webdav-secret"),
            ("sync_webdav_user", "local-webdav-user"),
            ("sync_folder", "local-sync-folder"),
            ("mpv_path", "local-mpv-path"),
            ("queue_json", "local-queue"),
            ("feed_cooldown_until", "987654321"),
        ];
        for (key, value) in local {
            set_setting(&conn, key, value).unwrap();
        }

        let written = library_snapshot(&conn, "generated-by-this").unwrap();
        let library: serde_json::Value = serde_json::from_str(&written).unwrap();
        let keys: Vec<&str> =
            library["settings"].as_array().unwrap().iter().map(|setting| setting["key"].as_str().unwrap()).collect();
        assert_eq!(keys, synced);
        for (key, value) in local {
            assert!(!written.contains(key), "{key}");
            assert!(!written.contains(value), "{value}");
        }
        assert_eq!(library["version"], 2);
    }

    fn imported(n: usize) -> ImportedVideo {
        ImportedVideo {
            video_id: format!("vid{n:08}"),
            title: format!("Video {n}"),
            channel_id: "UCaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            channel_name: "A channel".to_string(),
            duration: 60,
        }
    }

    fn account_channel(id: &str, name: &str, avatar: &str) -> (String, String, String) {
        (id.to_string(), name.to_string(), avatar.to_string())
    }

    #[test]
    fn an_account_import_adds_channels_fills_blanks_and_never_follows_a_removed_one_again() {
        let mut conn = memory_db();
        set_subscription(&conn, "UCkept", "Named here", "https://yt3.ggpht.com/here", true).unwrap();
        set_subscription(&conn, "UCblank", "", "", true).unwrap();
        set_subscription(&conn, "UCremoved", "Removed", "", true).unwrap();
        set_subscription(&conn, "UCremoved", "Removed", "", false).unwrap();
        let before = subscription_rows(&conn);

        let account = [
            account_channel("UCkept", "Named there", "https://yt3.ggpht.com/there"),
            account_channel("UCblank", "A channel", "https://yt3.ggpht.com/a"),
            account_channel("UCremoved", "Removed", "https://yt3.ggpht.com/r"),
            account_channel("UCnew", "New", "https://yt3.ggpht.com/n"),
        ];
        assert_eq!(import_account_subscriptions(&mut conn, &account).unwrap(), 1);

        let rows = subscription_rows(&conn);
        let row = |id: &str| rows.iter().find(|row| row.0 == id).cloned().unwrap();
        let was = |id: &str| before.iter().find(|row| row.0 == id).cloned().unwrap();
        assert_eq!(row("UCkept"), was("UCkept"), "a row with a name and an avatar is left exactly as it was");
        assert_eq!((row("UCblank").1.as_str(), row("UCblank").2.as_str()), ("A channel", "https://yt3.ggpht.com/a"));
        assert_eq!(row("UCremoved"), was("UCremoved"), "an unsubscribe stays");
        assert_eq!((row("UCnew").1.as_str(), row("UCnew").5), ("New", 0));

        // The same account a second time changes nothing at all.
        let after_first = subscription_rows(&conn);
        assert_eq!(import_account_subscriptions(&mut conn, &account).unwrap(), 0);
        assert_eq!(subscription_rows(&conn), after_first);
    }

    #[test]
    fn watch_later_goes_into_saved_in_order_without_touching_or_restoring_anything() {
        let mut conn = memory_db();
        set_saved(&conn, "vid00000001", "Saved here", "", "", 0, true).unwrap();
        set_saved(&conn, "vid00000002", "Removed here", "", "", 0, true).unwrap();
        set_saved(&conn, "vid00000002", "Removed here", "", "", 0, false).unwrap();
        // Saved a minute before the import.
        conn.execute("UPDATE saved SET saved_at = saved_at - 60000", []).unwrap();

        let videos: Vec<ImportedVideo> = (1..=4).map(imported).collect();
        assert_eq!(import_saved(&mut conn, &videos).unwrap(), 2);
        let saved = list_saved(&conn, 10);
        let ids: Vec<&str> = saved.iter().map(|entry| entry.video_id.as_str()).collect();
        // Watch later's order on top, the video saved here before below them.
        assert_eq!(ids, ["vid00000003", "vid00000004", "vid00000001"]);
        assert_eq!(saved[2].title, "Saved here");
        assert!(!is_saved(&conn, "vid00000002"));

        assert_eq!(import_saved(&mut conn, &videos).unwrap(), 0);
        assert_eq!(list_saved(&conn, 10).len(), 3);
    }

    #[test]
    fn an_imported_playlist_keeps_its_id_and_is_added_to_never_duplicated() {
        let mut conn = memory_db();
        let id = imported_playlist_id("PLaaaaaaaaaaaaaaaa");
        assert_eq!(id, "yt-PLaaaaaaaaaaaaaaaa");
        let first: Vec<ImportedVideo> = (1..=3).map(imported).collect();
        assert_eq!(import_playlist(&mut conn, &id, "A playlist", &first).unwrap(), Some(3));

        // The user removes one video here; the list on YouTube gains one.
        remove_from_playlist(&conn, &id, "vid00000002").unwrap();
        let second: Vec<ImportedVideo> = (1..=4).map(imported).collect();
        assert_eq!(import_playlist(&mut conn, &id, "A playlist", &second).unwrap(), Some(1));

        let playlists = list_playlists(&conn);
        assert_eq!(playlists.len(), 1);
        assert_eq!((playlists[0].playlist_id.as_str(), playlists[0].name.as_str()), (id.as_str(), "A playlist"));
        let items: Vec<String> = list_playlist_items(&conn, &id).into_iter().map(|item| item.video_id).collect();
        assert_eq!(items, ["vid00000001", "vid00000003", "vid00000004"]);

        // A third time: nothing new, nothing doubled.
        assert_eq!(import_playlist(&mut conn, &id, "A playlist", &second).unwrap(), Some(0));
        assert_eq!(list_playlists(&conn).len(), 1);
        assert_eq!(list_playlist_items(&conn, &id).len(), 3);

        // Synced to another device, the playlist is found there by its id.
        let mut other = memory_db();
        merge_payload(&mut other, &export_payload(&conn, "dev-a")).unwrap();
        assert_eq!(import_playlist(&mut other, &id, "A playlist", &second).unwrap(), Some(0));
        assert_eq!(list_playlists(&other).len(), 1);
    }

    #[test]
    fn a_playlist_deleted_here_stays_deleted_through_an_import() {
        let mut conn = memory_db();
        let id = imported_playlist_id("LL");
        let videos: Vec<ImportedVideo> = (1..=2).map(imported).collect();
        import_playlist(&mut conn, &id, "Liked videos", &videos).unwrap();
        delete_playlist(&conn, &id).unwrap();

        assert_eq!(import_playlist(&mut conn, &id, "Liked videos", &videos).unwrap(), None);
        assert!(list_playlists(&conn).is_empty());
        assert!(list_playlist_items(&conn, &id).is_empty());
    }

    #[test]
    fn imported_history_adds_new_videos_and_leaves_existing_rows_exactly_as_they_are() {
        let mut conn = memory_db();
        let update = |video_id, position| WatchUpdate {
            video_id,
            title: "Watched here",
            channel_id: "",
            channel_name: "",
            duration: 600,
            position,
            seconds: 0,
            new_view: false,
        };
        record_watch(&conn, &update("vid00000001", 120)).unwrap();
        record_watch(&conn, &update("vid00000002", 30)).unwrap();
        delete_history_item(&conn, "vid00000002").unwrap();
        let history_rows = |conn: &Connection| -> Vec<(String, String, i64, i64, i64, i64)> {
            let mut stmt = conn
                .prepare("SELECT video_id, title, watched_at, position, updated_at, deleted FROM history ORDER BY video_id")
                .unwrap();
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)))
                .unwrap();
            rows.map(Result::unwrap).collect()
        };
        let before = history_rows(&conn);

        let watched_at = 1_795_996_800_000; // 2026-11-29 00:00 UTC
        let entries: Vec<(ImportedVideo, i64)> = (1..=3).map(|n| (imported(n), watched_at - n as i64)).collect();
        assert_eq!(import_history(&mut conn, &entries).unwrap(), 1);

        let after = history_rows(&conn);
        assert_eq!(after[0], before[0], "a video in the local history is untouched");
        assert_eq!(after[1], before[1], "a video removed from the history stays removed");
        let (id, title, at, position, _, deleted) = after[2].clone();
        assert_eq!((id.as_str(), title.as_str(), at, position, deleted), ("vid00000003", "Video 3", watched_at - 3, 0, 0));
        // No watch time is made up for it.
        assert_eq!(stats_overview(&conn).total_seconds, 0);

        assert_eq!(import_history(&mut conn, &entries).unwrap(), 0);
        assert_eq!(history_rows(&conn), after);
    }
}
