//! The whole interface, drawn with egui.
//!
//! Layout mirrors the native music-client look this app is modelled on: a
//! sidebar for navigation and subscriptions, a top bar with search, a scrolling
//! content area, and a persistent player bar at the bottom once something is
//! playing.

use crate::account_import;
use crate::db::{self, DownloadState, HistoryEntry, StatsOverview, Subscription};
use crate::downloads;
use crate::notes::{self, LinkAction};
use crate::signin;
use crate::stream::{self, Resolved, Streams};
use crate::sync::{self, SyncReport, SyncSettings};
use crate::theme::{self as t, Hint};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Rect, RichText, Sense, Stroke,
    Ui, Vec2,
};
use futures::StreamExt;
use rusqlite::Connection;
use unlistd_youtube::{
    ChannelCard, ChannelFeed, ChannelPage, ChannelSummary, Chapter, Comment, CommentSection, FeedError, FeedSource,
    Page, PlaylistPage, PodcastCard, PodcastFeed, RemotePlaylist, SearchPage, SearchResults, SessionState, VideoCard,
    VideoDetail, Watch, YouTube,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::update::{self, Release};

mod away;
mod cast;
mod projects;

/// Left inset shared by the sidebar heading, nav labels and channel rows, so
/// their text and icons all start on the same edge.
const SUB_ROW_INDENT: i8 = 12;

#[derive(Clone, PartialEq, Eq)]
enum Route {
    Search(String),
    Subscriptions,
    Saved,
    Playlists,
    Playlist(String),
    RemotePlaylist(String),
    /// The Podcasts page. Which of its tabs is shown is the page's own state.
    Podcasts,
    /// A podcast's page: the YouTube playlist page, with the podcast's cover
    /// and a Follow button.
    Podcast(String),
    Channel(String),
    Watch(String),
    History,
    Downloads,
    /// Every video with a note. Which one is open is the page's own state.
    Notes,
    Projects,
    Stats,
    Settings,
    /// Google's sign-in page, in a web view over the content area.
    SignIn,
}

impl Route {
    fn nav_key(&self) -> &'static str {
        match self {
            Route::Search(..) => "search",
            Route::Subscriptions => "subscriptions",
            Route::Saved => "saved",
            Route::Playlists | Route::Playlist(_) => "playlists",
            Route::RemotePlaylist(_) => "search",
            Route::Podcasts | Route::Podcast(_) => "podcasts",
            Route::Channel(_) => "channel",
            Route::Watch(_) => "watch",
            Route::History => "history",
            Route::Downloads => "downloads",
            Route::Notes => "notes",
            Route::Projects => "projects",
            Route::Stats => "stats",
            Route::Settings | Route::SignIn => "settings",
        }
    }

    /// Keep each page's scroll state separate so opening a new page starts at
    /// the top instead of inheriting the previous page's scroll offset.
    fn scroll_key(&self) -> String {
        match self {
            Route::Search(query) => format!("search:{query}"),
            Route::Channel(id) => format!("channel:{id}"),
            Route::Playlist(id) => format!("playlist:{id}"),
            Route::RemotePlaylist(id) => format!("remote-playlist:{id}"),
            Route::Podcast(id) => format!("podcast:{id}"),
            Route::Watch(id) => format!("watch:{id}"),
            other => other.nav_key().to_string(),
        }
    }
}

enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(value) => Some(value),
            _ => None,
        }
    }

    fn is_idle(&self) -> bool {
        matches!(self, Load::Idle)
    }
}

fn loaded<T>(result: Result<T, String>) -> Load<T> {
    match result {
        Ok(value) => Load::Ready(value),
        Err(err) => Load::Failed(err),
    }
}

enum Msg {
    Search(String, Result<SearchPage, String>),
    SearchMore(String, Page<VideoCard>),
    Suggestions(String, (Vec<String>, Vec<ChannelCard>)),
    RemotePlaylist(u64, Result<PlaylistPage, String>),
    RemotePlaylistMore(u64, Result<Page<VideoCard>, String>),
    Summary(String, Result<String, String>),
    Transcript(String, Result<(String, String), String>),
    TranscriptIndexed(String, Result<(), String>),
    Sponsor(String, Result<Vec<crate::sponsor::Segment>, String>),
    Recommendations(Vec<String>),
    AiTest(Result<String, String>),
    AiAuthOpen(String),
    AiAuthFinished(Result<String, String>),
    ChatGptAuthFinished(Result<crate::summary_auth::ChatGptSession, String>),
    ChatGptRevoked(Result<(), String>),
    /// What to keep of ChatGPT sign-in `Uuid` after a refresh: the refresh
    /// token OpenAI replaced the last one with, or None once OpenAI no
    /// longer accepts the sign-in.
    ChatGptKept(uuid::Uuid, Option<crate::summary_auth::SavedChatGpt>),
    GpuVendors(bool, bool),
    PopOutAction(Arc<str>, away::Action),
    SyncOptions(Vec<sync::CloudMount>, PathBuf, bool, Vec<String>),
    /// The models a provider listed for the model picker.
    AiModels(uuid::Uuid, Result<Vec<crate::summary::ModelInfo>, String>),
    /// The answer in a video's chat; it is already stored when it arrives.
    /// The video, the conversation that asked, who answered (as
    /// `summary::SummaryConfig::chat_owner` names it), and the answer.
    ChatReply(String, u64, String, Result<String, String>),
    ChatDelta(String, u64, String),
    Stream(String, u32, Result<Resolved, stream::NoStream>),
    /// What some of the channels of a feed refresh answered.
    FeedBatch(Vec<(String, Result<ChannelFeed, String>)>),
    /// The feed refresh ended. True when YouTube turned it away.
    FeedDone(bool),
    /// The answer to the podcast search with this number. More of the same
    /// search comes as `PodcastSearchMore`.
    PodcastSearch(u64, Result<Page<PodcastCard>, String>),
    PodcastSearchMore(u64, Result<Page<PodcastCard>, String>),
    /// What some of the podcasts of an episodes refresh answered.
    PodcastBatch(Vec<(String, Result<PodcastFeed, String>)>),
    /// The episodes refresh ended. True when YouTube turned it away.
    PodcastDone(bool),
    Channel(String, Result<ChannelPage, String>),
    ChannelMore(String, Page<VideoCard>),
    /// The podcasts of this channel's Podcasts tab.
    ChannelPodcasts(String, Result<Vec<PodcastCard>, String>),
    /// A watch page that came back from YouTube, for a hover or for an open.
    /// It is kept for the next open, and shown when an open is waiting for it.
    DetailFetched(String, Result<Box<Watch>, String>),
    Detail(String, u64, Result<Box<Watch>, String>),
    Description(String, u64, Result<Box<VideoDetail>, String>),
    /// A page of the comments under a video, or of the replies to the comment
    /// whose id comes second, with the token it was asked for. The page is
    /// `None` when comments are turned off.
    Comments(String, Option<String>, String, Result<Option<Page<Comment>>, String>),
    SubAvatar(String, Option<String>),
    /// The avatar backfill ended. True when YouTube turned it away.
    AvatarsDone(bool),
    Sync(Result<SyncReport, String>),
    /// An action of the Library card ended. `None` when its file dialog was
    /// closed without a file; otherwise the line to show, or why it failed.
    Library(LibraryJob, Option<Result<String, String>>),
    /// What `YouTube::sign_in` answered for the cookies of the sign-in view.
    /// Which attempt asked, and what YouTube said to its cookies. Nothing is
    /// stored until the app takes the answer.
    SignedIn(u64, Result<unlistd_youtube::VerifiedSignIn, String>),
    /// The import from the YouTube account started this step.
    AccountImportStep(account_import::Step),
    /// The import from the YouTube account ended.
    AccountImported(account_import::Report),
    /// The sign-in view's profile folder was deleted, or why it was not.
    SignInProfileRemoved(Result<(), String>),
    /// What the worker of the download with this row id reports.
    Download(i64, downloads::Event),
    /// The folder chosen for downloads, or `None` when the dialog was closed
    /// without one.
    DownloadFolder(Option<PathBuf>),
    UpdateCheck(Result<update::Found, String>),
    UpdateInstalled(Release, Result<(), String>),
    UpdateDownloaded(Release, Result<PathBuf, String>),
}

/// A list of comments that arrives a page at a time: the comments under a
/// video, or the replies to one of them.
#[derive(Default)]
struct CommentList {
    items: Vec<Comment>,
    /// The token of the next page; `None` once every comment is here.
    next: Option<String>,
    /// The next page was asked for and has not arrived.
    loading: bool,
    /// Why the next page did not arrive. Asking again uses the same token.
    failed: Option<String>,
}

impl CommentList {
    /// A list whose first page is behind `token`.
    fn starting(token: String) -> Self {
        Self { next: Some(token), ..Default::default() }
    }

    /// The token to send now: the list has a next page and is not already
    /// waiting for it.
    fn ask(&mut self) -> Option<String> {
        if self.loading {
            return None;
        }
        let token = self.next.clone()?;
        self.loading = true;
        self.failed = None;
        Some(token)
    }

    /// Takes the answer to `token`. One the list is not waiting for is
    /// dropped: when a video is opened again while its comments load, the
    /// answer to the first request is still on its way.
    fn receive(&mut self, token: &str, result: Result<Page<Comment>, String>) {
        if !self.loading || self.next.as_deref() != Some(token) {
            return;
        }
        self.loading = false;
        match result {
            Ok(page) => {
                self.items.extend(page.items);
                self.next = page.next;
            }
            Err(error) => self.failed = Some(error),
        }
    }
}

/// How long a watch page that was fetched answers the next open from memory.
const DETAIL_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// The most watch pages kept at once. Resting on one video after another
/// across a long list replaces the oldest instead of growing without end.
const DETAIL_CAP: usize = 32;

/// The watch pages fetched in the last few minutes, and the ones being
/// fetched now. Resting the pointer on a video fetches its page, so opening
/// it shortly after is answered from here and YouTube is asked once. The
/// clock is an argument so the rules can be tested without waiting.
#[derive(Default)]
struct DetailCache {
    kept: HashMap<String, (Instant, Watch)>,
    in_flight: HashSet<String>,
}

impl DetailCache {
    /// The page kept for a video, while it is younger than five minutes.
    fn get(&self, id: &str, now: Instant) -> Option<&Watch> {
        let (stored, watch) = self.kept.get(id)?;
        (now.duration_since(*stored) < DETAIL_LIFETIME).then_some(watch)
    }

    /// Whether to fetch a video's page now: no fresh one is kept and none is
    /// on its way. A caller told yes owes a `store` or a `release`.
    fn claim(&mut self, id: &str, now: Instant) -> bool {
        self.get(id, now).is_none() && self.in_flight.insert(id.to_string())
    }

    /// Keeps the page a fetch brought back, in place of the oldest one when
    /// the cache is full.
    fn store(&mut self, id: &str, watch: Watch, now: Instant) {
        self.in_flight.remove(id);
        self.kept.remove(id);
        // A stream or premiere that has not started will start while a kept
        // page still says it has not, and an open would stop it for that.
        if watch.upcoming {
            return;
        }
        if self.kept.len() >= DETAIL_CAP {
            let oldest = self.kept.iter().min_by_key(|(_, (stored, _))| *stored).map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.kept.remove(&oldest);
            }
        }
        self.kept.insert(id.to_string(), (now, watch));
    }

    /// Ends a fetch that failed. Nothing is kept, so the next ask fetches.
    fn release(&mut self, id: &str) {
        self.in_flight.remove(id);
    }
}

/// The tabs of the Settings page, in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsTab {
    Playback,
    Interface,
    Views,
    Account,
    Library,
    Ai,
}

impl SettingsTab {
    const ALL: [SettingsTab; 6] =
        [Self::Playback, Self::Interface, Self::Views, Self::Account, Self::Library, Self::Ai];

    /// The name `UNLISTD_START=settings:<id>` uses.
    fn id(self) -> &'static str {
        match self {
            Self::Playback => "playback",
            Self::Interface => "interface",
            Self::Views => "views",
            Self::Account => "account",
            Self::Library => "library",
            Self::Ai => "ai",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.id() == id)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::Interface => "Interface",
            Self::Views => "Views",
            Self::Account => "Account",
            Self::Library => "Library",
            Self::Ai => "AI summaries",
        }
    }

    /// Whether the tab holds settings that wait for "Save settings". The
    /// Account and Views tabs act at once, so they have no Save action.
    fn shows_save(self) -> bool {
        !matches!(self, Self::Account | Self::Views)
    }
}

/// A switch of the Views tab: a part of a page that can be left out. Each
/// acts at once and syncs like the other interface preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewSwitch {
    /// The watch page's column of related videos.
    UpNext,
    /// The watch page's description box.
    Description,
    /// The watch page's comments, and the request for them.
    Comments,
    /// The titles under the search results' thumbnails.
    SearchTitles,
}

impl ViewSwitch {
    const ALL: [ViewSwitch; 4] = [Self::UpNext, Self::Description, Self::Comments, Self::SearchTitles];

    /// The settings key. "0" stores off; anything else, or nothing, is the
    /// default.
    fn key(self) -> &'static str {
        match self {
            Self::UpNext => "view_watch_up_next",
            Self::Description => "view_watch_description",
            Self::Comments => "view_watch_comments",
            Self::SearchTitles => "view_search_titles",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::UpNext => "Up next",
            Self::Description => "Description",
            Self::Comments => "Comments",
            Self::SearchTitles => "Video titles",
        }
    }

    /// Every part is shown until it is turned off.
    fn default_on(self) -> bool {
        true
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// One card of the Views tab: a page and the parts of it that can be left
/// out. A new page is a new entry here, not a new layout.
struct ViewCard {
    title: &'static str,
    help: &'static str,
    switches: &'static [ViewSwitch],
}

const VIEW_CARDS: &[ViewCard] = &[
    ViewCard {
        title: "Watch page",
        help: "Turn a part off and the page closes up around what is left. Autoplay, the queue and Next keep working without Up next; comments that are off are never fetched.",
        switches: &[ViewSwitch::UpNext, ViewSwitch::Description, ViewSwitch::Comments],
    },
    ViewCard {
        title: "Search results",
        help: "Without titles a result shows its picture, length and channel; hover the picture to read its title.",
        switches: &[ViewSwitch::SearchTitles],
    },
];

/// Which parts of the pages are shown, as the Views tab set them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewPrefs {
    on: [bool; ViewSwitch::ALL.len()],
}

impl Default for ViewPrefs {
    fn default() -> Self {
        let mut on = [true; ViewSwitch::ALL.len()];
        for switch in ViewSwitch::ALL {
            on[switch.index()] = switch.default_on();
        }
        Self { on }
    }
}

impl ViewPrefs {
    fn read(conn: &Connection) -> Self {
        let mut prefs = Self::default();
        for switch in ViewSwitch::ALL {
            if let Some(value) = db::get_setting(conn, switch.key()) {
                prefs.set(switch, value.trim() != "0");
            }
        }
        prefs
    }

    fn shows(&self, switch: ViewSwitch) -> bool {
        self.on[switch.index()]
    }

    fn set(&mut self, switch: ViewSwitch, on: bool) {
        self.on[switch.index()] = on;
    }

    /// Whether a grid card carries its title. Only the search results can
    /// lose theirs; every other grid keeps them.
    fn grid_titles(&self, grid: Grid) -> bool {
        match grid {
            Grid::Search => self.shows(ViewSwitch::SearchTitles),
            Grid::Other => true,
        }
    }
}

/// Which page a video grid is on, for what the Views tab changes in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grid {
    Search,
    Other,
}

/// A card's views and upload date, as far as they are known. Live cards carry
/// no meaningful publish date; they used to show "0 seconds ago" instead of
/// saying what they are.
fn card_meta(card: &VideoCard) -> String {
    if card.live {
        return "Live now".to_string();
    }
    let published = card.published.trim();
    let dated = !published.is_empty() && !published.starts_with("0 seconds");
    match (card.views > 0, dated) {
        (true, true) => format!("{} views · {published}", t::format_compact(card.views)),
        (true, false) => format!("{} views", t::format_compact(card.views)),
        (false, true) => published.to_string(),
        (false, false) => "New".to_string(),
    }
}

/// Whether the first page of a video's comments should be asked for now:
/// the comments are shown, the list has a first page, and nothing has been
/// asked for or has failed yet. With comments off no request is made, and
/// turning them on asks then.
fn first_comments_due(show: bool, list: Option<&CommentList>) -> bool {
    show && list.is_some_and(|list| {
        list.items.is_empty() && !list.loading && list.failed.is_none() && list.next.is_some()
    })
}

/// How wide the bookmark's menu is, and how tall its list of playlists may
/// grow before it scrolls.
const BOOKMARK_MENU_WIDTH: f32 = 360.0;
const BOOKMARK_PLAYLISTS_HEIGHT: f32 = 280.0;
/// The height under that list: the new-playlist field and the space above it.
const BOOKMARK_NEW_PLAYLIST_HEIGHT: f32 = 50.0;
/// What egui's popup frame, its margin and hairline, adds around a menu's
/// own content, in each direction together.
const POPUP_FRAME_ALLOWANCE: f32 = 14.0;
/// The bookmark's menu at its least: the heading, the video's title, the two
/// rows, the Playlists heading, one playlist and the new-playlist field,
/// popup frame included. Below this the title line goes first.
const BOOKMARK_MENU_MIN_HEIGHT: f32 = 300.0;
/// The menu's whole width on screen: its content, its margin and egui's frame.
const BOOKMARK_MENU_OUTER_WIDTH: f32 = BOOKMARK_MENU_WIDTH + 34.0;
/// The space a menu keeps from what it opens from: the control bar, the
/// button or the point that was right-clicked.
const MENU_CLEARANCE: f32 = 8.0;

/// What the save menu keeps below the projects list: the projects' new-name
/// field, the Playlists heading and separator, and the new-playlist field.
const BOOKMARK_PROJECTS_RESERVE: f32 = 2.0 * BOOKMARK_NEW_PLAYLIST_HEIGHT + 40.0;
/// The projects list's tallest.
const BOOKMARK_PROJECTS_HEIGHT: f32 = 120.0;
/// One row of a list in the save menu: a name with its Add or Remove button.
const BOOKMARK_ROW_HEIGHT: f32 = 36.0;

/// The projects list's height from what the menu has `left` for both lists:
/// at most two fifths of it, so the playlists under it always keep the most.
/// Zero when that is less than a row: the projects then fold into one button.
fn project_list_height(left: f32) -> f32 {
    let height = (left * 0.4).min(BOOKMARK_PROJECTS_HEIGHT);
    if height < BOOKMARK_ROW_HEIGHT {
        0.0
    } else {
        height
    }
}

/// Where the bookmark's menu opens, and the most height it may take.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MenuPlace {
    align: egui::RectAlign,
    /// From the button to the menu's near edge.
    gap: f32,
    /// The height left for the menu's content, the popup frame taken off.
    room: f32,
}

/// How tall the bookmark menu's list of playlists is drawn, given the height
/// `left` under its heading once the field below has its share: never taller
/// than its most and never more than is left, so the field under it stays on
/// screen. The menu is placed so that a row fits; in a window too small for
/// that the list scrolls in what there is.
fn playlist_list_height(left: f32) -> f32 {
    left.min(BOOKMARK_PLAYLISTS_HEIGHT).max(0.0)
}

/// Where the bookmark's menu goes inside `area`, the page below the top bar.
/// It keeps clear of `clear_of` (the control bar, or the button itself, or
/// the point right-clicked) and is aligned to `button`. It opens above when
/// the menu at its least fits there, as from a player's bar at the bottom
/// of a large window; otherwise on the side with more room, as from a short
/// player at the top of a small one. Its right edge lines up with the
/// button's unless that would take it past the page's left edge.
fn bookmark_menu_place(area: Rect, clear_of: Rect, button: Rect) -> MenuPlace {
    let above = clear_of.top() - area.top() - MENU_CLEARANCE;
    let below = area.bottom() - clear_of.bottom() - MENU_CLEARANCE;
    let up = above >= BOOKMARK_MENU_MIN_HEIGHT || above >= below;
    let end = button.right() - BOOKMARK_MENU_OUTER_WIDTH >= area.left()
        || button.left() + BOOKMARK_MENU_OUTER_WIDTH > area.right();
    let align = match (up, end) {
        (true, true) => egui::RectAlign::TOP_END,
        (true, false) => egui::RectAlign::TOP_START,
        (false, true) => egui::RectAlign::BOTTOM_END,
        (false, false) => egui::RectAlign::BOTTOM_START,
    };
    let (gap, room) = if up {
        (button.top() - clear_of.top() + MENU_CLEARANCE, above)
    } else {
        (clear_of.bottom() - button.bottom() + MENU_CLEARANCE, below)
    };
    MenuPlace { align, gap, room: (room - POPUP_FRAME_ALLOWANCE).max(0.0) }
}

/// The playlists listed in the bookmark's menu for one video, and whether
/// the video is in each, with the pass they were last shown on.
struct MenuPlaylists {
    video_id: String,
    pass: u64,
    rows: Vec<(db::Playlist, bool)>,
}

/// Puts a video in a local playlist.
fn add_card_to_playlist(conn: &Connection, playlist_id: &str, card: &VideoCard) -> rusqlite::Result<()> {
    db::add_to_playlist(
        conn,
        playlist_id,
        &card.id,
        &card.title,
        &card.channel_id,
        &card.channel_name,
        card.duration,
    )
}

/// Saves or unsaves a video in the local library and keeps the in-memory set
/// of saved ids in step, so cards learn their state without a query each.
/// Nothing leaves the machine. Returns whether the video is now saved.
fn store_saved(
    conn: &Connection,
    ids: &mut HashSet<String>,
    card: &VideoCard,
    save: bool,
) -> Result<bool, String> {
    let saved = db::set_saved(
        conn,
        &card.id,
        &card.title,
        &card.channel_id,
        &card.channel_name,
        card.duration,
        save,
    )
    .map_err(|err| err.to_string())?;
    if saved {
        ids.insert(card.id.clone());
    } else {
        ids.remove(&card.id);
    }
    Ok(saved)
}

/// What sent the user to Settings, for the tab the page opens on. The sidebar
/// is not one of these: it opens the tab last on show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsLink {
    /// The sync chip in the top bar.
    Sync,
    /// The Update pill in the top bar.
    Update,
    /// The watch page's AI summary line and its errors.
    AiSummaries,
    /// The way back from the sign-in page.
    Account,
}

impl SettingsLink {
    fn tab(self) -> SettingsTab {
        match self {
            Self::Sync | Self::Update => SettingsTab::Library,
            Self::AiSummaries => SettingsTab::Ai,
            Self::Account => SettingsTab::Account,
        }
    }
}

#[derive(Clone, Default)]
struct SettingsDraft {
    playback: String,
    wide_player: bool,
    playback_speed: f32,
    quality: String,
    previews: bool,
    mpv_path: String,
    history_enabled: bool,
    ai_enabled: bool,
    /// Whose API summaries are asked of. The model and the key below are
    /// that provider's; the endpoint is the custom provider's.
    ai_provider: crate::summary::Provider,
    ai_endpoint: String,
    ai_model: String,
    ai_effort: String,
    ai_key: String,
    has_ai_key: bool,
    autoplay_next: bool,
    sponsor_enabled: bool,
    sponsor_categories: String,
    gamepad_enabled: bool,
    sync_mode: String,
    sync_cloud: String,
    sync_folder: String,
    sync_rclone: String,
    webdav_url: String,
    webdav_user: String,
    webdav_pass: String,
    has_password: bool,
    sync_auto: bool,
    /// Whether the rclone binary answered when this page opened.
    rclone_ok: bool,
    /// Remote names from `rclone listremotes`, read once per settings open.
    rclone_remotes: Vec<String>,
    auto_update: bool,
    sidebar_hover: bool,
    top_bar_pinned: bool,
    watch_zoom: bool,
    anim_speed: String,
    icon_skin: String,
    appearance: t::Appearance,
}

/// The card-to-player opening motion. The route only changes when this ends,
/// so the finished watch page is never painted underneath the animation.
#[derive(Clone)]
struct OpenAnim {
    card: VideoCard,
    from: Rect,
    target: Rect,
    started: Instant,
    /// The best still available at the click: maxres when it was prefetched,
    /// otherwise the card's 320 px thumb.
    texture: egui::TextureHandle,
    /// This opening started the playback, rather than finding the video
    /// already playing, so cancelling it stops what it started.
    started_playback: bool,
}

/// Leaving a video: the player shrinks back toward the card that opened it
/// while the watch page is covered, then the route swaps.
#[derive(Clone)]
struct CloseAnim {
    id: String,
    from: Rect,
    to: Rect,
    started: Instant,
}

/// Width of the left-edge strip that reveals the sidebar in hover mode. It is
/// deliberately generous: macOS' rounded window edge eats the first pixels.
const SIDEBAR_HOT_ZONE: f32 = 24.0;
/// Sidebar slide duration at normal speed, in seconds.
const SIDEBAR_DURATION: f32 = 0.26;
/// How close to the end of a channel or search grid triggers the next page,
/// in pixels.
const CHANNEL_PREFETCH_DISTANCE: f32 = 900.0;
/// Duration of the thumbnail-to-player expand.
const REVEAL_DURATION: f32 = 0.32;
/// How many videos the Subscriptions page shows.
const FEED_LIMIT: i64 = 200;
/// How many channels of a feed refresh answer before the page is drawn again.
const FEED_BATCH: usize = 20;
/// How many channels have their RSS feeds asked for at once. Each is two
/// requests, so eight are in flight.
const FEED_RSS_CHANNELS: usize = 4;
/// How many Videos tabs are asked for at once, by the feed refresh and by the
/// avatar backfill each. One is thirty times the size of a feed.
const FEED_TAB_CHANNELS: usize = 3;
/// How long nothing is refreshed after YouTube turned a refresh away.
const FEED_COOLDOWN_MS: i64 = 30 * 60_000;
/// The setting that holds when that pause ends. It stays on this device, and
/// the podcast episodes refresh keeps to it too, so that the two feeds
/// together never ask YouTube more than one of them would.
const FEED_COOLDOWN_KEY: &str = "feed_cooldown_until";
/// The setting behind "Play as me when YouTube asks for a sign-in".
const ACCOUNT_PLAYBACK_KEY: &str = "account_playback";
/// How long hovers ask YouTube for no streams after it asked for a sign-in.
const BOT_CHECK_PAUSE: Duration = Duration::from_secs(30 * 60);
/// How long a start may sit on "Starting…" before a click on the poster ends
/// it and begins a fresh one. A lookup younger than this is left to finish:
/// it is already under way, and asking again would only queue behind it.
const START_WAIT: Duration = Duration::from_secs(20);

/// What the user reads when YouTube asks for a sign-in and the video cannot
/// be asked for as them: they are not signed in, or have turned that off.
fn bot_check_message(signed_in: bool) -> &'static str {
    if signed_in {
        "YouTube is asking this network to sign in before it plays videos. Turn on \u{201c}Play as me when YouTube asks for a sign-in\u{201d} under Settings > Account, or try again later."
    } else {
        "YouTube is asking this network to sign in before it plays videos. Sign in under Settings > Account, or try again later."
    }
}

/// How many episodes the New episodes tab of the Podcasts page shows.
const PODCAST_FEED_LIMIT: i64 = 120;
/// How many podcasts have their episodes asked for at once. Each is one RSS
/// request, or a playlist page when the feed fails.
const PODCAST_FETCHES: usize = 3;

/// The tabs of the Podcasts page, in the order of the row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PodcastTab {
    Episodes,
    Following,
    Search,
}

impl PodcastTab {
    const ALL: [PodcastTab; 3] = [PodcastTab::Episodes, PodcastTab::Following, PodcastTab::Search];

    fn label(self) -> &'static str {
        match self {
            PodcastTab::Episodes => "New episodes",
            PodcastTab::Following => "Following",
            PodcastTab::Search => "Search",
        }
    }
}

/// The tabs of a channel's page. A channel without podcasts has no tab row
/// and shows its videos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ChannelTab {
    #[default]
    Videos,
    Podcasts,
}

impl ChannelTab {
    const ALL: [ChannelTab; 2] = [ChannelTab::Videos, ChannelTab::Podcasts];

    fn label(self) -> &'static str {
        match self {
            ChannelTab::Videos => "Videos",
            ChannelTab::Podcasts => "Podcasts",
        }
    }
}

/// Which podcasts an episodes refresh asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PodcastRefresh {
    /// Those not asked in the last half hour: opening the page.
    Stale,
    /// Those never asked: a new follow, or ones that arrived by sync.
    Missing,
    /// Every followed one: the Refresh button.
    All,
}

/// The podcast search of the Podcasts page: its own field and results,
/// never mixed with the app's search, kept while the app runs.
#[derive(Default)]
struct PodcastSearch {
    input: String,
    /// The query the results are for.
    query: String,
    results: Vec<PodcastCard>,
    /// Where more results are; `None` at the end.
    next: Option<String>,
    /// The number of the search that is running; answers to an older one are
    /// dropped.
    request: u64,
    /// The first page is on its way.
    loading: bool,
    /// More results are on their way.
    more_loading: bool,
    /// Why the search, or the last Load more, failed.
    failed: Option<String>,
    /// The field takes the keyboard on its next frame.
    focus: bool,
}

/// Which channels a feed refresh asks. "Followed" means subscribed to or in
/// one of the page's tabs.
#[derive(Clone, PartialEq)]
enum FeedRefresh {
    /// Those not asked in the last half hour: opening the page.
    Stale,
    /// Those never asked: a new subscription or tab channel, or ones that
    /// arrived by sync.
    Missing,
    /// Every followed one: the refresh button on "All".
    All,
    /// The channels of one tab: the refresh button on that tab.
    Tab(String),
}

/// The device-local setting that remembers the Subscriptions tab last shown.
/// Not synced: each device keeps its own place.
const FEED_TAB_KEY: &str = "feed_tab";
/// The height of a row of the tab editor's channel list, which draws only the
/// rows in view.
const TAB_PICKER_ROW: f32 = 30.0;

/// A tab name being typed: the "+" of the tab row, a rename, or "New tab…"
/// in a channel's menu.
#[derive(Default)]
struct TabNameField {
    text: String,
    /// Why the last name was refused.
    error: Option<String>,
    /// The field takes the keyboard on its next frame.
    focus: bool,
}

impl TabNameField {
    fn focused(text: &str) -> Self {
        TabNameField { text: text.to_string(), error: None, focus: true }
    }
}

/// One channel of the tab editor's list.
#[derive(Clone, Debug, PartialEq)]
struct PickerRow {
    channel_id: String,
    name: String,
    avatar: String,
    /// The name in lower case, for the filter, worked out once.
    key: String,
    subscribed: bool,
    inside: bool,
}

/// The editor of one tab: its name, its place, deleting it, and its channels.
/// The list is read when the editor opens and filtered in memory, so typing
/// in the filter asks the database nothing.
struct TabEditor {
    tab_id: String,
    rename: TabNameField,
    /// Delete was pressed once; the next press deletes.
    confirm_delete: bool,
    filter: String,
    rows: Vec<PickerRow>,
    /// The rows the filter lets through, as indices into `rows`.
    shown: Vec<usize>,
}

/// The editor of what "All" shows: every subscription with a tick, where a
/// tick means shown. Read and filtered as the tab editor's list is.
struct AllEditor {
    filter: String,
    rows: Vec<PickerRow>,
    /// The rows the filter lets through, as indices into `rows`.
    shown: Vec<usize>,
}

/// What a button of the Library card does.
#[derive(Clone, Copy)]
enum LibraryJob {
    /// Follow the channels of a Google Takeout export.
    Takeout,
    /// Write the library to a file.
    Export,
    /// Merge a library file into this install.
    Import,
}

/// A download that has a worker.
struct RunningDownload {
    handle: downloads::Handle,
    /// The last progress line; `None` until yt-dlp has written one.
    progress: Option<downloads::Progress>,
    /// Cancel was clicked, and the worker has not said it is done yet.
    cancelling: bool,
}

/// How long the window may take to go fullscreen before the app fills the
/// monitor itself.
const FULLSCREEN_FALLBACK_AFTER: Duration = Duration::from_secs(2);

/// The room "10:00 / 10:00" takes in the player's controls; with less, the
/// clock shows the time without the length.
const HUD_CLOCK_WIDTH: f32 = 84.0;

/// How long the pointer rests over a fullscreen video before it hides.
const CURSOR_HIDE_AFTER: Duration = Duration::from_millis(1500);

/// The player's controls show the volume rail beside the mute button from
/// this width; narrower, the clock needs the room.
const HUD_VOLUME_WIDTH: f32 = 456.0;

/// How quickly the top bar slides in and out. It is chrome rather than a page,
/// so it moves faster than the sidebar slide.
const CHROME_DURATION: f32 = 0.16;
/// Extra slack beyond the top bar that still counts as "near the chrome", so
/// the bar does not flicker while the pointer is over it.
const CHROME_HOT_MARGIN: f32 = 14.0;
/// Height of the top strip that reveals the bar while it is hidden. It stays
/// tight so browsing near the top of a page does not keep popping it open.
const TOP_BAR_EDGE: f32 = 16.0;
/// Width of the top-left hotspot that reveals the macOS traffic lights.
const TRAFFIC_HOT_WIDTH: f32 = 110.0;
/// Room left of the Windows caption buttons that still counts as near them.
const CAPTION_HOT_PAD: f32 = 48.0;

#[cfg(target_os = "macos")]
extern "C" {
    /// Hides or shows the close, minimize and zoom buttons of the app window.
    fn unlistd_set_traffic_lights_visible(visible: std::os::raw::c_int);
}

/// What the updater is doing right now; drives the Settings card and the
/// top-bar notice.
#[derive(Clone, Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    Current,
    /// GitHub shows no release, so there is nothing to compare this copy with.
    Unpublished,
    Available(Release),
    Installing,
    Downloading,
    Ready,
    Downloaded(PathBuf),
    /// The install failed. `retry` keeps the release it was trying, so the
    /// update button stays put and trying again is one click rather than a
    /// fresh check first.
    Failed { err: String, retry: Option<Release> },
}

impl UpdateState {
    /// The release this state can install right now: one that is available, or
    /// the one a failed install was trying.
    fn installable(&self) -> Option<&Release> {
        match self {
            UpdateState::Available(release) => Some(release),
            UpdateState::Failed {
                retry: Some(release),
                ..
            } => Some(release),
            _ => None,
        }
    }
}

#[derive(Clone, Default)]
struct SyncStatus {
    mode: String,
    enabled: bool,
    target: String,
    last_at: i64,
    last_error: String,
}

/// How many downloaded thumbnails stay cached. Past this, the oldest are
/// evicted: dropping the handle lets egui free the GPU texture, so browsing
/// a large library cannot grow the cache without bound.
const THUMB_CACHE_MAX: usize = 512;

#[derive(Clone)]
struct Thumbs {
    /// key -> texture (`None` while a download is pending), plus the keys in
    /// download order for eviction. One lock guards both halves.
    map: Arc<Mutex<(HashMap<String, Option<egui::TextureHandle>>, std::collections::VecDeque<String>)>>,
    client: reqwest::Client,
    rt: tokio::runtime::Handle,
    requests: Arc<tokio::sync::Semaphore>,
}

/// Drops the oldest downloaded textures until the cache is back under the
/// cap. A key still downloading is rotated to the back instead: its slot
/// must not be lost, and it is retried on the next pass.
fn evict_thumbs(
    map: &mut HashMap<String, Option<egui::TextureHandle>>,
    order: &mut std::collections::VecDeque<String>,
) {
    while order.len() > THUMB_CACHE_MAX {
        let Some(key) = order.pop_front() else { break };
        match map.get(&key) {
            Some(Some(_)) => {
                map.remove(&key);
            }
            Some(None) => {
                order.push_back(key);
                break;
            }
            // A failed download: the map already dropped it, the order entry
            // is stale and can go.
            None => {}
        }
    }
}

impl Thumbs {
    fn new(rt: tokio::runtime::Handle) -> Self {
        Self {
            map: Arc::new(Mutex::new((HashMap::new(), std::collections::VecDeque::new()))),
            client: reqwest::Client::builder()
                .user_agent("UnlistD/0.2")
                .timeout(Duration::from_secs(12))
                .build()
                .unwrap_or_default(),
            rt,
            requests: Arc::new(tokio::sync::Semaphore::new(8)),
        }
    }

    /// Returns the texture if cached, otherwise starts a download and returns None.
    fn get(&self, ctx: &egui::Context, key: &str, url: String) -> Option<egui::TextureHandle> {
        let permit = {
            let mut cache = self.map.lock().ok()?;
            if let Some(entry) = cache.0.get(key) {
                return entry.clone();
            }
            // Only visible widgets retry when an active request wakes egui.
            // Avoid queueing thousands of tasks on large library pages.
            let permit = Arc::clone(&self.requests).try_acquire_owned().ok()?;
            let (map, order) = &mut *cache;
            map.insert(key.to_string(), None);
            order.push_back(key.to_string());
            evict_thumbs(map, order);
            permit
        };

        let map = Arc::clone(&self.map);
        let key = key.to_string();
        let ctx = ctx.clone();
        let client = self.client.clone();
        self.rt.spawn(async move {
            let url = url.strip_prefix("//").map(|rest| format!("https://{rest}")).unwrap_or(url);
            let image = async {
                let response = client.get(url).send().await.ok()?.error_for_status().ok()?;
                let bytes = response.bytes().await.ok()?;
                tokio::task::spawn_blocking(move || {
                    let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    Some(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
                }).await.ok().flatten()
            }.await;
            drop(permit);
            let Some(pixels) = image else {
                // Release a slot even if this particular URL is cooling down.
                ctx.request_repaint();
                // Keep the pending marker during cooldown so redraws don't flood a failed host.
                tokio::time::sleep(Duration::from_secs(60)).await;
                if let Ok(mut cache) = map.lock() {
                    let (map, order) = &mut *cache;
                    map.remove(&key);
                    evict_thumbs(map, order);
                }
                ctx.request_repaint();
                return;
            };
            let handle = ctx.load_texture(key.clone(), pixels, egui::TextureOptions::LINEAR);
            if let Ok(mut cache) = map.lock() {
                let (map, order) = &mut *cache;
                map.insert(key, Some(handle));
                evict_thumbs(map, order);
            }
            ctx.request_repaint();
        });
        None
    }

    /// Cached texture only; never starts a download. The reveal overlay must
    /// not fire requests for thumbnails it merely wants to fly across.
    fn peek(&self, key: &str) -> Option<egui::TextureHandle> {
        let map = self.map.lock().ok()?;
        map.0.get(key).cloned().flatten()
    }
}

struct PendingPlay {
    card: VideoCard,
    start_at: f64,
    height: u32,
    /// The video is already playing and is being reopened (a quality change,
    /// a stalled picture): it goes on from where it is when the new stream
    /// arrives, not from `start_at`.
    reopen: bool,
    /// When this start was set up, so a start whose lookup never answers can
    /// be recognised as stale and a click can begin a fresh one.
    started_at: Instant,
}

struct LoadProbe {
    id: String,
    clicked_at: Instant,
    loaded_at: Option<Instant>,
    reported: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Quality {
    #[default]
    Auto,
    P2160,
    P1440,
    P1080,
    P720,
    P480,
    P360,
}

impl Quality {
    const ALL: [Quality; 7] = [
        Quality::Auto,
        Quality::P2160,
        Quality::P1440,
        Quality::P1080,
        Quality::P720,
        Quality::P480,
        Quality::P360,
    ];

    fn height(self) -> u32 {
        match self {
            Quality::Auto | Quality::P1080 => crate::stream::DEFAULT_MAX_HEIGHT,
            Quality::P2160 => 2160,
            Quality::P1440 => 1440,
            Quality::P720 => 720,
            Quality::P480 => 480,
            Quality::P360 => 360,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Quality::Auto => "Auto (1080p)",
            Quality::P2160 => "2160p",
            Quality::P1440 => "1440p",
            Quality::P1080 => "1080p",
            Quality::P720 => "720p",
            Quality::P480 => "480p",
            Quality::P360 => "360p",
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Quality::Auto => "auto",
            Quality::P2160 => "2160",
            Quality::P1440 => "1440",
            Quality::P1080 => "1080",
            Quality::P720 => "720",
            Quality::P480 => "480",
            Quality::P360 => "360",
        }
    }

    fn from_setting(value: &str) -> Self {
        match value.trim() {
            "2160" => Quality::P2160,
            "1440" => Quality::P1440,
            "1080" => Quality::P1080,
            "720" => Quality::P720,
            "480" => Quality::P480,
            "360" => Quality::P360,
            _ => Quality::Auto,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaybackMode {
    Embedded,
    External,
}

impl PlaybackMode {
    fn from_setting(value: &str) -> Self {
        if value == "mpv" {
            Self::External
        } else {
            Self::Embedded
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::External => "mpv",
        }
    }
}

/// One playback API over the libmpv renderer and the separate-mpv process.
/// The embedded player is always created because its OpenGL render context has
/// to exist before the first frame; it sits idle while external playback is on.
struct Backend {
    mode: PlaybackMode,
    embedded: crate::embed::Player,
    external: Option<crate::player::Player>,
    mpv: PathBuf,
    speed: f64,
    muted: bool,
    quality: Quality,
    /// The last seek sent since a stream was loaded. A stream reopened while
    /// it plays starts there when the user moved it during the lookup: the
    /// player may not have reported that position yet, and reports `0:00` as
    /// not started.
    last_seek: Option<f64>,
    /// The device the video plays on while casting. Every call below goes
    /// to it instead of to mpv, which stays idle meanwhile.
    cast: Option<cast::Remote>,
}

impl Backend {
    #[allow(clippy::too_many_arguments)]
    fn new(
        mode: PlaybackMode,
        volume: i32,
        speed: f64,
        muted: bool,
        quality: Quality,
        mpv: PathBuf,
        ctx: egui::Context,
        hardware_decoding: crate::embed::HardwareDecoding,
    ) -> Self {
        let mut backend = Self {
            mode,
            embedded: crate::embed::Player::new(volume, ctx, hardware_decoding),
            external: None,
            mpv,
            speed: speed.clamp(0.25, 4.0),
            muted,
            quality,
            last_seek: None,
            cast: None,
        };
        backend.embedded.set_speed(backend.speed);
        backend.embedded.set_muted(backend.muted);
        if mode == PlaybackMode::External {
            backend.ensure_external();
            backend.warm();
        }
        backend
    }

    /// Pick up mpv instances that finished their background init.
    fn poll(&mut self) {
        self.embedded.poll();
    }

    fn ensure_external(&mut self) {
        if self.external.is_none() {
            let mut external = crate::player::Player::new(
                self.embedded.volume,
                self.mpv.clone(),
            );
            external.set_speed(self.speed);
            external.set_muted(self.muted);
            self.external = Some(external);
        }
    }

    fn is_external(&self) -> bool {
        self.mode == PlaybackMode::External
    }

    fn is_casting(&self) -> bool {
        self.cast.is_some()
    }

    fn configure(&mut self, mode: PlaybackMode, mpv: PathBuf) {
        let path_changed = mpv != self.mpv;
        if self.mode == mode && !path_changed {
            return;
        }
        // A cast plays on: only the players on this computer change.
        self.stop_here();
        if path_changed {
            if let Some(mut external) = self.external.take() {
                external.quit();
            }
            self.mpv = mpv;
        }
        self.mode = mode;
        if mode == PlaybackMode::External {
            self.ensure_external();
            self.warm();
        }
        self.embedded.set_speed(self.speed);
        self.embedded.set_muted(self.muted);
    }

    fn snapshot(&self) -> crate::embed::Snapshot {
        if let Some(cast) = &self.cast {
            return cast.snapshot();
        }
        if self.is_external() {
            if let Some(external) = &self.external {
                return external.snapshot();
            }
        }
        self.embedded.snapshot()
    }

    fn now(&self) -> Option<&crate::embed::NowPlaying> {
        if let Some(cast) = &self.cast {
            return cast.now.as_ref();
        }
        if self.is_external() {
            if let Some(external) = &self.external {
                return external.now.as_ref();
            }
        }
        self.embedded.now.as_ref()
    }

    fn volume(&self) -> i32 {
        if let Some(cast) = &self.cast {
            return cast.volume();
        }
        if self.is_external() {
            if let Some(external) = &self.external {
                return external.volume;
            }
        }
        self.embedded.volume
    }

    /// The top of the volume range: mpv amplifies to 130%, a cast device's
    /// own volume stops at 100.
    fn volume_max(&self) -> i32 {
        if self.is_casting() { 100 } else { 130 }
    }

    fn is_muted(&self) -> bool {
        self.cast.as_ref().map_or(self.muted, cast::Remote::muted)
    }

    fn is_active(&self) -> bool {
        if let Some(cast) = &self.cast {
            return cast.now.is_some();
        }
        if self.is_external() {
            self.external
                .as_ref()
                .map(crate::player::Player::is_active)
                .unwrap_or(false)
        } else {
            self.embedded.is_active()
        }
    }

    fn begin(
        &mut self,
        video_id: &str,
        title: &str,
        channel_id: &str,
        channel_name: &str,
        duration_hint: i64,
    ) -> Result<(), String> {
        self.last_seek = None;
        if let Some(cast) = &mut self.cast {
            cast.begin(crate::embed::NowPlaying {
                video_id: video_id.to_owned(),
                title: title.to_owned(),
                channel_id: channel_id.to_owned(),
                channel_name: channel_name.to_owned(),
                duration_hint,
            });
            return Ok(());
        }
        if self.is_external() {
            self.ensure_external();
            if let Some(external) = &mut self.external {
                return external.begin(
                    video_id,
                    title,
                    channel_id,
                    channel_name,
                    duration_hint,
                );
            }
        }
        self.embedded
            .begin(video_id, title, channel_id, channel_name, duration_hint)
    }

    fn load(&mut self, video: &str, audio: Option<&str>, video_id: &str, start_at: f64) {
        self.last_seek = None;
        if self.is_external() {
            self.ensure_external();
            if let Some(external) = &mut self.external {
                external.set_speed(self.speed);
                external.set_muted(self.muted);
                external.load(video, audio, video_id, start_at);
            }
        } else {
            self.embedded.set_speed(self.speed);
            self.embedded.set_muted(self.muted);
            self.embedded.load(video, audio, video_id, start_at);
        }
    }

    fn warm(&mut self) {
        if self.is_casting() {
            return;
        }
        if self.is_external() {
            self.ensure_external();
            if let Some(external) = &mut self.external {
                external.warm();
            }
        } else {
            self.embedded.warm();
        }
    }

    fn toggle_pause(&mut self) {
        if let Some(cast) = &mut self.cast {
            cast.toggle_pause();
            return;
        }
        if self.is_external() {
            if let Some(external) = &mut self.external {
                external.toggle_pause();
            }
        } else {
            self.embedded.toggle_pause();
        }
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(cast) = &mut self.cast {
            cast.set_paused(paused);
            return;
        }
        if self.is_external() {
            if let Some(external) = &mut self.external {
                external.set_paused(paused);
            }
        } else {
            self.embedded.set_paused(paused);
        }
    }

    fn seek_to(&mut self, seconds: f64) {
        self.last_seek = Some(seconds);
        if let Some(cast) = &mut self.cast {
            cast.seek_to(seconds);
            return;
        }
        if self.is_external() {
            if let Some(external) = &mut self.external {
                external.seek_to(seconds);
            }
        } else {
            self.embedded.seek_to(seconds);
        }
    }

    fn set_volume(&mut self, volume: i32) {
        if let Some(cast) = &mut self.cast {
            cast.set_volume(volume);
            return;
        }
        self.embedded.set_volume(volume);
        if let Some(external) = &mut self.external {
            external.set_volume(volume);
        }
    }

    /// Only the built-in player has the setting; a separate mpv window keeps
    /// its own `--hwdec`.
    fn set_hardware_decoding(&mut self, setting: crate::embed::HardwareDecoding) {
        self.embedded.set_hardware_decoding(setting);
    }

    fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(0.25, 4.0);
        if let Some(cast) = &self.cast {
            cast.set_speed(self.speed);
        }
        self.embedded.set_speed(self.speed);
        if let Some(external) = &mut self.external {
            external.set_speed(self.speed);
        }
    }

    fn set_muted(&mut self, muted: bool) {
        if let Some(cast) = &self.cast {
            cast.set_muted(muted);
            return;
        }
        self.muted = muted;
        self.embedded.set_muted(muted);
        if let Some(external) = &mut self.external {
            external.set_muted(muted);
        }
    }

    fn set_quality(&mut self, quality: Quality) {
        self.quality = quality;
    }

    /// Stops the video. While casting the cast goes on, for the next video.
    fn stop(&mut self) {
        self.last_seek = None;
        if let Some(cast) = &mut self.cast {
            cast.stop();
            return;
        }
        self.stop_here();
    }

    /// Stops the player on this computer, the built-in one or mpv.
    fn stop_here(&mut self) {
        self.last_seek = None;
        if self.is_external() {
            if let Some(external) = &mut self.external {
                external.stop();
            }
        } else {
            self.embedded.stop();
        }
    }

    /// Where the embedded picture stalled, once. The external player's
    /// window is its own, so it has none.
    fn take_stall(&self) -> Option<f64> {
        if self.is_external() || self.is_casting() {
            None
        } else {
            self.embedded.take_stall()
        }
    }

    fn reopen(&self, position: f64) {
        if !self.is_external() && !self.is_casting() {
            self.embedded.reopen(position);
        }
    }

    fn take_error(&mut self) -> Option<String> {
        if self.is_external() {
            self.external
                .as_mut()
                .and_then(crate::player::Player::take_error)
        } else {
            self.embedded.take_error()
        }
    }

    fn quit(&mut self) {
        if let Some(cast) = self.cast.take() {
            cast.finish();
        }
        self.embedded.quit();
        if let Some(external) = &mut self.external {
            external.quit();
        }
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect) {
        if !self.is_external() && !self.is_casting() {
            self.embedded.paint(ui, rect);
        }
    }

    fn paint_surface(&self, ui: &egui::Ui, rect: Rect, radius: f32, resizing: bool) {
        if !self.is_external() && !self.is_casting() {
            self.embedded.paint_surface(ui, rect, radius, resizing);
        }
    }
}

struct ModelCatalog {
    request: uuid::Uuid,
    provider: crate::summary::Provider,
    endpoint: String,
    chatgpt: bool,
    models: Load<Vec<crate::summary::ModelInfo>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WatchPanel {
    Transcript,
    Chat,
}

struct TranscriptView {
    label: String,
    stamped: String,
    plain: String,
    cues: Vec<TranscriptCue>,
}

struct TranscriptCue {
    label: String,
    seconds: u64,
    offset: usize,
}

impl TranscriptView {
    fn new(label: String, stamped: String) -> Self {
        let mut plain = String::new();
        let mut cues = Vec::new();
        let mut offset = 0;
        for line in stamped.lines() {
            let caption = if let Some((stamp, caption)) = line.strip_prefix('[').and_then(|line| line.split_once("] ")) {
                if let Some(seconds) = projects::stamp_seconds(stamp) {
                    cues.push(TranscriptCue { label: stamp.to_owned(), seconds, offset });
                }
                caption
            } else {
                line
            };
            plain.push_str(caption);
            plain.push('\n');
            offset += caption.chars().count() + 1;
        }
        Self { label, stamped, plain, cues }
    }
}

pub struct App {
    rt: tokio::runtime::Runtime,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
    db: Arc<Mutex<Connection>>,
    youtube: YouTube,
    device: String,
    db_path: PathBuf,
    thumbs: Thumbs,
    player: Backend,
    preview: crate::embed::Player,
    streams: Streams,
    pending_play: Option<PendingPlay>,
    /// The card the last playback was started from. The watch page draws from
    /// it until the details arrive, so a video opens the same way from every
    /// list, including ones `find_card` does not search.
    opened: Option<VideoCard>,
    /// The video the pointer rests on, since when, and whether its watch
    /// page was asked for: once per rest, so a fetch that fails is not sent
    /// again on every frame.
    hover_card: Option<(String, Instant, bool)>,
    /// The video under the pointer in this frame, whether it is live, and
    /// where its preview starts when the pointer is on its thumbnail.
    hover_now: Option<(String, bool, Option<f64>)>,
    /// Watch pages fetched on hover or on open, kept for five minutes.
    details: DetailCache,
    preview_id: Option<String>,
    /// Channels the avatar backfill already asked about, so one that has no
    /// avatar to give is asked once per launch.
    avatar_requests: HashSet<String>,
    /// The avatar backfill is running. Only one runs at a time.
    avatar_backfill: bool,
    /// Hover prefetch runs at most once per video. Failed attempts are retried
    /// only when the user clicks, never every frame.
    prefetched: HashSet<(String, u32)>,
    /// First tile of the current grid, resolved before anyone clicks it.
    prefetch_top: Option<String>,
    load_probe: Option<LoadProbe>,

    route: Route,
    stack: Vec<Route>,
    forward_stack: Vec<Route>,
    /// The newest cached videos of the subscribed channels. Idle until the
    /// cache is first read; never loading or failed, because it is not fetched.
    feed: Load<Vec<VideoCard>>,
    /// A feed refresh is running. Only one runs at a time.
    feed_refreshing: bool,
    /// A subscription changed while a refresh was running, so the channels
    /// without a cache are asked when it ends.
    feed_again: bool,
    /// How many channels the running refresh asks, and how many failed so far.
    feed_asked: usize,
    feed_failed: usize,
    /// What the last refresh left to say, shown above the feed.
    feed_note: Option<String>,
    /// The Subscriptions page's own tabs, in the order of the row. Read at
    /// launch and whenever a tab or the library changes.
    feed_tabs: Vec<db::FeedTab>,
    /// The tab the page shows; `None` is "All". Remembered on this device.
    feed_tab: Option<String>,
    /// How many channels the shown tab has; 0 on "All". Read with the feed.
    feed_tab_size: usize,
    /// The "+" field of the tab row, while it is open.
    new_tab: Option<TabNameField>,
    /// The editor of the shown tab, while it is open.
    tab_editor: Option<TabEditor>,
    /// The subscriptions left out of "All". Read with the subscriptions.
    feed_hidden: HashSet<String>,
    /// The editor of what "All" shows, while it is open.
    all_editor: Option<AllEditor>,
    /// The tabs the open channel page's channel is in, read once per channel
    /// and kept in step by the Add to tab menu.
    channel_tabs: Option<(String, HashSet<String>)>,
    /// The name typed under "New tab…" in a channel's Add to tab menu.
    channel_tab_name: Option<TabNameField>,
    /// The tab the Podcasts page shows. Kept while the app runs.
    podcast_tab: PodcastTab,
    /// The podcasts followed, newest follow first. Read at launch and when a
    /// follow or the library changes.
    podcasts: Vec<db::Podcast>,
    /// The ids of `podcasts`, so a Follow button knows its state without a
    /// query each frame.
    podcast_ids: HashSet<String>,
    /// The cached episodes of the followed podcasts, newest first. Never
    /// loading or failed: it is read from the cache, not fetched.
    podcast_feed: Load<Vec<VideoCard>>,
    /// An episodes refresh is running. Only one runs at a time, and none
    /// while the subscriptions feed refreshes.
    podcast_refreshing: bool,
    /// A podcast was followed while a refresh ran; it is asked when that ends.
    podcast_again: bool,
    /// How many podcasts the running refresh asks, and how many failed so far.
    podcast_asked: usize,
    podcast_failed: usize,
    /// What the last episodes refresh left to say.
    podcast_note: Option<String>,
    podcast_search: PodcastSearch,
    /// The podcast whose Unfollow was pressed once; a second press unfollows.
    unfollow_armed: Option<String>,
    search: Load<SearchResults>,
    search_query: String,
    /// The token that loads more videos for this search; `None` at the end.
    search_next: Option<String>,
    search_more_loading: bool,
    search_rect: Option<Rect>,
    /// 0–1 reveal of the whole top bar, which is chrome: it only shows up
    /// while the pointer is near the top of the window.
    topbar_reveal: f32,
    topbar_from: f32,
    topbar_to: f32,
    topbar_started: Instant,
    /// Setting: keep the top bar and the window buttons shown instead of
    /// hiding them until the pointer comes near.
    top_bar_pinned: bool,
    /// Whether the search field had the keyboard last frame; the bar must not
    /// slide away from someone who is typing in it.
    search_focused: bool,
    /// Last traffic-light state applied on macOS. `None` forces a re-apply
    /// after fullscreen, where the titlebar is out of the app's hands.
    #[cfg(target_os = "macos")]
    traffic_lights: Option<bool>,
    suggestions: Vec<ChannelCard>,
    suggest_for: String,
    suggest_pending: Option<(String, Instant)>,
    suggest_visible: bool,
    /// Query the user already submitted; its suggestions must not reopen and
    /// paint over the results page.
    suggest_dismissed: Option<String>,
    channel: Load<ChannelSummary>,
    channel_id: String,
    channel_videos: Vec<VideoCard>,
    /// The token that loads older uploads; `None` once the channel has no more.
    channel_next: Option<String>,
    detail: Load<VideoDetail>,
    /// YouTube's own chapter list for the video in `detail`; empty when it
    /// has none.
    detail_chapters: Vec<Chapter>,
    /// The video in `detail` is a stream or premiere that has not started.
    detail_upcoming: bool,
    detail_id: String,
    detail_request: u64,
    description: Load<String>,
    /// The comments under the video `comments_for`, the one whose watch page
    /// arrived last. `None` when they are turned off, or when the page could
    /// not say, which `comments_changed` tells apart.
    comments: Option<CommentList>,
    /// The watch page had no comments section that could be read.
    comments_changed: bool,
    comments_for: String,
    /// The replies the user opened, by the id of the comment they answer.
    replies: HashMap<String, CommentList>,
    history: Load<Vec<HistoryEntry>>,
    stats: Load<StatsOverview>,
    saved: Load<Vec<db::SavedEntry>>,
    playlists: Load<Vec<db::Playlist>>,
    playlist_items: Load<Vec<db::PlaylistItem>>,
    playlist_id: String,
    new_playlist_name: String,
    /// The playlists the bookmark's menu lists, read when it opens.
    menu_playlists: Option<MenuPlaylists>,
    delete_playlist_armed: Option<String>,
    subs: Vec<Subscription>,
    skins: Vec<t::SkinInfo>,

    settings: SettingsDraft,
    /// The Settings tab on show. Kept while the app runs, not across restarts.
    settings_tab: SettingsTab,
    sync_status: SyncStatus,
    sync_busy: bool,
    /// A Library card action is running, its file dialog included.
    library_busy: bool,
    /// What the last Library card action did, or why it failed.
    library_note: Option<Result<String, String>>,
    /// The download list as the database has it, newest first.
    downloads: Vec<db::Download>,
    /// The finished downloads whose file Open may hand to the system, as of
    /// the last time the list was read.
    openable: HashSet<i64>,
    /// The downloads that are running, by row id.
    running: HashMap<i64, RunningDownload>,
    /// Where finished downloads go. Stays on this device.
    download_folder: PathBuf,
    download_cloud: String,
    /// The dialog that chooses the download folder is open.
    folder_picking: bool,
    /// Where ffmpeg is. The outer `None` means it has not been looked for in
    /// this session.
    ffmpeg: Option<Option<PathBuf>>,
    /// Live streams the user opens are resolved through Streamlink when it is
    /// installed. Stays on this device.
    streamlink_enabled: bool,
    /// The user's setting: a video they open may be asked for with their
    /// account when YouTube refuses to answer this network without a sign-in.
    account_playback: bool,
    /// Until when hovers ask YouTube for no streams, after it asked for a
    /// sign-in. `None` when it has not, this run.
    bot_check_until: Option<Instant>,
    /// Where Streamlink is, for the line in Settings. The outer `None` means
    /// it has not been looked for since Settings was last opened.
    streamlink_found: Option<Option<PathBuf>>,
    /// Whether the graphics card may decode video. Stays on this device,
    /// whose graphics card it is about.
    hardware_decoding: crate::embed::HardwareDecoding,
    gpu_vendors: Option<(bool, bool)>,
    /// The playing video away from its page: where its picture goes, the
    /// mini player and the pop-out window.
    away: away::AwayState,
    /// The search for cast devices and the relay casts are served through.
    cast: cast::CastState,
    /// Last background sync attempt, so auto-sync does not hammer the cloud
    /// client every frame.
    last_auto_sync: Instant,
    sync_clouds: Vec<sync::CloudMount>,
    sync_rclone_binary: Option<PathBuf>,
    sync_options_loading: bool,
    update: UpdateState,
    wide_player: bool,
    preview_enabled: bool,
    playback_menu_open: bool,
    bookmark_menu_open: bool,
    share_menu_open: bool,
    /// The window's size and the interface zoom as last seen, and as stored:
    /// written on this device only when the app closes.
    window_size: WindowSize,
    /// The video whose card save menu is open, if any, so that its save
    /// button stays shown while the menu is.
    card_picker: Option<String>,
    card_download_menu: Option<(String, egui::Id)>,
    /// Which parts of the pages the Views tab leaves in.
    views: ViewPrefs,
    /// The ids in Saved, kept in step by `store_saved`, so a card knows
    /// whether its video is saved without a query every frame.
    saved_ids: HashSet<String>,
    scrubbing: bool,
    sidebar_visible: bool,
    /// Optional hover-to-reveal behaviour for the sidebar.
    sidebar_hover: bool,
    /// Current 0–1 reveal amount; always 0 or 1 when hover mode is off.
    sidebar_reveal: f32,
    /// Time-based slide state, so a stale `dt` after an idle frame cannot make
    /// the drawer jump most of the way open on its first frame.
    sidebar_from: f32,
    sidebar_to: f32,
    sidebar_started: Instant,
    /// Animation speed preset: "slow", "normal" or "fast".
    anim_speed: String,
    /// Content rect of the page, used to keep the destination hidden while a
    /// transition is in flight.
    page_rect: Option<Rect>,
    /// Optional thumbnail-to-player expand animation.
    watch_zoom: bool,
    /// Close the drawer after navigating from it, and keep it closed until the
    /// pointer leaves, instead of it hovering over the new page.
    drawer_hold: bool,
    /// Card-to-player motion in flight; the route swaps when it ends.
    opening: Option<OpenAnim>,
    /// Player-to-card motion in flight before Back swaps the route.
    closing: Option<CloseAnim>,
    /// The player's rect on the watch page, for the close animation.
    last_poster: Option<Rect>,
    /// Where each video was opened from, with the route that showed the card.
    open_origins: HashMap<String, (Route, Rect)>,
    fullscreen: bool,
    fullscreen_pending: Option<bool>,
    /// When fullscreen was requested, to detect a refused native transition.
    fullscreen_toggled_at: Instant,
    fullscreen_fallback: bool,
    fullscreen_restore: Option<Vec2>,
    last_pointer_move: Instant,
    channel_more_loading: bool,
    /// The tab the open channel's page shows. A newly opened channel starts
    /// on its videos.
    channel_tab: ChannelTab,
    /// The open channel's podcasts, asked for when its Podcasts tab is first
    /// shown.
    channel_podcasts: Load<Vec<PodcastCard>>,
    search_input: String,
    toast: Option<(String, Instant)>,
    clear_armed: bool,
    stats_reset_armed: bool,
    /// Debug aid: when UNLISTD_SHOT is set, render once, save the viewport
    /// to that path and quit. Used to inspect the UI without a human.
    shot_path: Option<PathBuf>,
    shot_started: Instant,
    shot_delay: Duration,
    shot_requested: bool,

    watch_acc: f64,
    last_pos: f64,
    last_flush: Instant,
    attempted: Option<String>,
    /// The video that was last started, when it is live. Its card says so,
    /// or the player response or the watch page did afterwards: a card from
    /// history, the saved list or the queue cannot know. A length of 0 never
    /// means live; feed and library cards have that for ordinary videos.
    live_id: Option<String>,
    autoplay_first: bool,
    /// Last few submitted searches, newest first. Empty queries never land here.
    recent: Vec<db::SearchEntry>,
    /// Autocomplete terms from YouTube, shown above channel matches.
    suggest_terms: Vec<String>,
    remote_playlist: Load<RemotePlaylist>,
    remote_playlist_id: String,
    remote_playlist_request: u64,
    /// A playlist arrives a hundred videos at a time; true while the pages
    /// after the first are still on their way.
    remote_playlist_rest: bool,
    /// A podcast's episodes come a page at a time when asked for, rather than
    /// all at once: one can have a thousand. The token of the next page.
    remote_playlist_next: Option<String>,
    /// The next page of a podcast's episodes is on its way.
    remote_playlist_more_loading: bool,
    summary: Load<String>,
    summary_for: String,
    summary_open: bool,
    /// What the user asks of the video, typed under Summarize.
    ai_prompt: String,
    chat_drafts: HashMap<String, String>,
    projects: projects::Projects,
    chat_tasks: HashMap<String, tokio::task::AbortHandle>,
    chat_failed: HashMap<String, String>,
    chat_partial: HashMap<String, String>,
    watch_panel: Option<WatchPanel>,
    watch_panel_trigger: Option<egui::Id>,
    transcripts: HashMap<String, Load<TranscriptView>>,
    /// The conversation on screen: its video, its turns as stored, and why
    /// the last request failed.
    chat_for: String,
    chat: Vec<db::ChatMessage>,
    chat_error: Option<String>,
    /// Each video whose chat has an answer on its way, with the conversation
    /// it was asked in. A video's conversation number goes up at Clear, and
    /// an answer from an earlier one is neither shown nor stored. One answer
    /// at a time per video keeps the turns in the order they were asked.
    chat_waiting: HashMap<String, u64>,
    chat_conversation: HashMap<String, u64>,
    notes: Load<Vec<db::VideoNote>>,
    notes_for: String,
    note_draft: String,
    /// The Markdown note in the editor, on the watch page or the Notes page.
    note: Option<NoteEditor>,
    notes_page: NotesPage,
    /// Videos lined up to play after the current one, oldest first.
    queue: Vec<VideoCard>,
    autoplay_next: bool,
    continue_watching: Load<Vec<HistoryEntry>>,
    chapters: Vec<Chapter>,
    chapters_for: String,
    sponsor: HashMap<String, Load<Vec<crate::sponsor::Segment>>>,
    sleep_deadline: Option<Instant>,
    sleep_minutes: Option<u32>,
    sleep_end: bool,
    playlist_filter: String,
    /// Search terms suggested from the channels this device watches most.
    recommended: Vec<String>,
    recommended_loaded: bool,
    recommended_pending: bool,
    gamepad: Option<gilrs::Gilrs>,
    ai_test: Load<String>,
    ai_auth_busy: bool,
    openrouter_session_key: Option<String>,
    chatgpt_session: Option<Arc<crate::summary_auth::ChatGptSession>>,
    chatgpt_model: String,
    prefer_chatgpt: bool,
    router_model_efforts: HashMap<String, Vec<String>>,
    /// The model picker: the provider's list and what filters it.
    /// Keyed by the provider and, for a custom one, the address asked.
    ai_models: Option<ModelCatalog>,
    ai_model_search: String,
    /// Whose YouTube the app shows: what the session folder held at launch,
    /// as signing in and out changed it since.
    account: SessionState,
    /// `%LOCALAPPDATA%\UnlistD\session`, or why sign-in is refused.
    session_folder: Result<PathBuf, String>,
    /// What the last Account card action did, or why it failed.
    account_note: Option<Result<String, String>>,
    /// The sign-in page while it is open.
    sign_in: Option<SignInFlow>,
    /// How many times YouTube was asked about a sign-in's cookies. Each
    /// answer carries its number, so a late one is told apart.
    sign_in_attempts: u64,
    /// Where the sign-in view goes, in points: the content area below the
    /// sign-in page's bar, as the last frame laid it out.
    sign_in_rect: Option<Rect>,
    /// The view's profile folder is being deleted. No view opens until it is
    /// gone, so a new view never shares it with the one before.
    sign_in_profile_removing: bool,
    /// The step the import from the YouTube account is on; `None` when no
    /// import runs. Only one runs at a time.
    account_import: Option<account_import::Step>,
    /// When the last import from the account ran, in unix milliseconds, and
    /// what it said.
    account_import_last: Option<(i64, String)>,
    /// Frames drawn since launch, up to 2: the launch import waits for the
    /// first one, so it never delays the window.
    frames_drawn: u8,
}

/// The sign-in page while it is open: its view, and how far the sign-in got.
/// Whether the sign-in page is still waiting for the answer to `attempt`. It
/// is not once the person cancelled or left, or started over.
fn sign_in_awaits(flow: Option<&SignInFlow>, attempt: u64) -> bool {
    flow.and_then(|flow| flow.finishing) == Some(attempt)
}

struct SignInFlow {
    /// `None` until the page has had a frame to say where the view goes.
    view: Option<signin::View>,
    opened: Instant,
    last_read: Instant,
    /// When a sign-in first showed in the view, with the cookies then. They
    /// are read once more a little later, and these are the fallback.
    found: Option<(Instant, String)>,
    /// YouTube was asked about the cookies and has not answered yet: the
    /// number of that attempt.
    finishing: Option<u64>,
    first_page_logged: bool,
    bounds: [i32; 4],
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Startup stage timings under UNLISTD_TIMING: where the seconds go
        // before the first frame, counted from entering `new`.
        let t0 = Instant::now();
        macro_rules! stage {
            ($label:expr) => {
                if crate::stream::timing_enabled() {
                    eprintln!(
                        "[unlistd startup] {}: {:.3}s",
                        $label,
                        t0.elapsed().as_secs_f64()
                    );
                }
            };
        }
        let ctx = cc.egui_ctx.clone();
        t::apply(&ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = std::sync::mpsc::channel();

        let db_path = data_dir().join("unlistd.db");
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = db::open(&db_path).expect("Could not open the UnlistD database");
        let device = db::device_id(&conn).unwrap_or_else(|_| "unknown".to_string());
        // No download survives the app: what the last session left waiting or
        // running is listed as interrupted, with Retry.
        let _ = db::interrupt_downloads(&conn, db::now_ms());
        stage!("db_open");
        // Debug aid: UNLISTD_SET="quality=2160,hardware_decoding=off" stores
        // those settings before they are read, for a launch nobody can click in.
        if let Ok(pairs) = std::env::var("UNLISTD_SET") {
            for (key, value) in pairs.split(',').filter_map(|pair| pair.split_once('=')) {
                let _ = db::set_setting(&conn, key.trim(), value.trim());
            }
        }
        // The interface zoom (Ctrl/Cmd and + or -) as the app last closed with
        // it. The window's own size was given when it was made, in `main`.
        let window_size = WindowSize::read(&conn);
        ctx.set_zoom_factor(window_size.saved.zoom);
        // One pass over the settings table instead of a few dozen prepared
        // queries: startup reads everything below from this map.
        let settings = db::all_settings(&conn);
        let setting = |key: &str| settings.get(key).cloned();
        let download_folder = setting("download_folder")
            .filter(|folder| !folder.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(downloads::default_folder);
        let download_cloud = setting("download_cloud").unwrap_or_default();
        let volume = setting("volume")
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(80);
        let speed = setting("playback_speed")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(1.0)
            .clamp(0.25, 4.0);
        let muted = setting("muted")
            .map(|v| v == "1")
            .unwrap_or(false);
        let quality = Quality::from_setting(
            &setting("quality").unwrap_or_default(),
        );
        let preview_enabled = setting("previews")
            .map(|v| v != "0")
            .unwrap_or(true);
        let streamlink_enabled = setting("streamlink")
            .map(|v| v != "0")
            .unwrap_or(true);
        let account_playback = setting(ACCOUNT_PLAYBACK_KEY).map(|v| v != "0").unwrap_or(true);
        let hardware_decoding = crate::embed::HardwareDecoding::from_setting(
            &setting("hardware_decoding").unwrap_or_default(),
        );
        let mode = PlaybackMode::from_setting(
            &setting("playback").unwrap_or_default(),
        );
        let sidebar_visible = setting("sidebar_visible")
            .map(|v| v != "0")
            .unwrap_or(true);
        let sidebar_hover = setting("sidebar_hover")
            .map(|v| v == "1")
            .unwrap_or(false);
        let top_bar_pinned = setting("top_bar_pinned")
            .map(|v| v == "1")
            .unwrap_or(false);
        let anim_speed = anim_preset(&setting("anim_speed").unwrap_or_default())
            .to_string();
        let watch_zoom = setting("watch_zoom")
            .map(|v| v != "0")
            .unwrap_or(true);
        let mpv_path = crate::player::executable(
            &setting("mpv_path").unwrap_or_default(),
        );
        let recent = db::list_searches(&conn, 8);
        let autoplay_next = setting("autoplay_next")
            .map(|value| value != "0")
            .unwrap_or(true);
        let views = ViewPrefs::read(&conn);
        let saved_ids = match db::saved_ids(&conn) {
            Ok(ids) => ids.into_iter().collect(),
            Err(err) => {
                eprintln!("[saved] could not read the saved videos: {err}");
                HashSet::new()
            }
        };
        let queue: Vec<VideoCard> = setting("queue_json")
            .and_then(|json| serde_json::from_str::<Vec<VideoCard>>(&json).ok())
            .unwrap_or_default();
        stage!("settings_scan");
        let gamepad_enabled = setting("gamepad")
            .map(|value| value != "0")
            .unwrap_or(true);
        let gamepad = if gamepad_enabled {
            gilrs::Gilrs::new().ok()
        } else {
            None
        };
        stage!("gilrs");

        let away = away::AwayState::load(&conn);
        stage!("away_loaded");
        let player = Backend::new(
            mode,
            volume,
            speed,
            muted,
            quality,
            mpv_path,
            ctx.clone(),
            hardware_decoding,
        );
        stage!("backend_created");
        let preview = crate::embed::Player::new_preview(ctx.clone(), hardware_decoding);
        stage!("players_created");

        let router_model_efforts = setting("ai_router_model_efforts")
            .and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        // The AI sign-ins of the last launch, kept in the local database.
        let openrouter_session_key = crate::summary_auth::saved_openrouter_key(&conn);
        let chatgpt_session = crate::summary_auth::saved_chatgpt(&conn)
            .map(|saved| kept_chatgpt(&tx, &ctx, crate::summary_auth::ChatGptSession::restore(saved)));
        let prefer_chatgpt = chatgpt_session.is_some() && crate::summary_auth::chatgpt_in_use(&conn);
        let mut app = App {
            thumbs: Thumbs::new(rt.handle().clone()),
            rt,
            tx,
            rx,
            ctx,
            youtube: YouTube::new(),
            db: Arc::new(Mutex::new(conn)),
            device,
            db_path,
            player,
            preview,
            streams: Streams::default(),
            pending_play: None,
            opened: None,
            hover_card: None,
            hover_now: None,
            details: DetailCache::default(),
            preview_id: None,
            avatar_requests: HashSet::new(),
            avatar_backfill: false,
            prefetched: HashSet::new(),
            prefetch_top: None,
            load_probe: None,
            route: Route::Subscriptions,
            stack: Vec::new(),
            forward_stack: Vec::new(),
            feed: Load::Idle,
            feed_refreshing: false,
            feed_again: false,
            feed_asked: 0,
            feed_failed: 0,
            feed_note: None,
            feed_tabs: Vec::new(),
            feed_tab: None,
            feed_tab_size: 0,
            new_tab: None,
            tab_editor: None,
            feed_hidden: HashSet::new(),
            all_editor: None,
            channel_tabs: None,
            channel_tab_name: None,
            podcast_tab: PodcastTab::Episodes,
            podcasts: Vec::new(),
            podcast_ids: HashSet::new(),
            podcast_feed: Load::Idle,
            podcast_refreshing: false,
            podcast_again: false,
            podcast_asked: 0,
            podcast_failed: 0,
            podcast_note: None,
            podcast_search: PodcastSearch::default(),
            unfollow_armed: None,
            search: Load::Idle,
            search_query: String::new(),
            search_next: None,
            search_more_loading: false,
            channel: Load::Idle,
            channel_id: String::new(),
            channel_videos: Vec::new(),
            channel_next: None,
            detail: Load::Idle,
            detail_chapters: Vec::new(),
            detail_upcoming: false,
            detail_id: String::new(),
            detail_request: 0,
            description: Load::Idle,
            comments: None,
            comments_changed: false,
            comments_for: String::new(),
            replies: HashMap::new(),
            history: Load::Idle,
            stats: Load::Idle,
            saved: Load::Idle,
            playlists: Load::Idle,
            playlist_items: Load::Idle,
            playlist_id: String::new(),
            new_playlist_name: String::new(),
            menu_playlists: None,
            delete_playlist_armed: None,
            subs: Vec::new(),
            skins: Vec::new(),
            settings: SettingsDraft::default(),
            settings_tab: SettingsTab::Playback,
            sync_status: SyncStatus::default(),
            sync_busy: false,
            library_busy: false,
            library_note: None,
            downloads: Vec::new(),
            openable: HashSet::new(),
            running: HashMap::new(),
            download_folder,
            download_cloud,
            folder_picking: false,
            ffmpeg: None,
            streamlink_enabled,
            account_playback,
            bot_check_until: None,
            streamlink_found: None,
            hardware_decoding,
            gpu_vendors: None,
            away,
            cast: cast::CastState::default(),
            last_auto_sync: Instant::now(),
            sync_clouds: Vec::new(),
            sync_rclone_binary: None,
            sync_options_loading: false,
            update: UpdateState::Idle,
            wide_player: false,
            preview_enabled,
            playback_menu_open: false,
            bookmark_menu_open: false,
            share_menu_open: false,
            window_size,
            card_picker: None,
            card_download_menu: None,
            views,
            saved_ids,
            scrubbing: false,
            sidebar_visible,
            sidebar_hover,
            sidebar_reveal: if sidebar_visible { 1.0 } else { 0.0 },
            sidebar_from: if sidebar_visible { 1.0 } else { 0.0 },
            sidebar_to: if sidebar_visible { 1.0 } else { 0.0 },
            sidebar_started: Instant::now(),
            anim_speed,
            page_rect: None,
            watch_zoom,
            drawer_hold: false,
            opening: None,
            closing: None,
            last_poster: None,
            open_origins: HashMap::new(),
            fullscreen: false,
            fullscreen_pending: None,
            fullscreen_toggled_at: Instant::now(),
            fullscreen_fallback: false,
            fullscreen_restore: None,
            last_pointer_move: Instant::now(),
            channel_more_loading: false,
            channel_tab: ChannelTab::Videos,
            channel_podcasts: Load::Idle,
            search_input: String::new(),
            toast: None,
            clear_armed: false,
            stats_reset_armed: false,
            shot_path: std::env::var_os("UNLISTD_SHOT").map(PathBuf::from),
            shot_started: Instant::now(),
            shot_delay: std::env::var("UNLISTD_SHOT_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_millis)
                .unwrap_or(Duration::from_secs(4)),
            shot_requested: false,
            search_rect: None,
            topbar_reveal: if top_bar_pinned { 1.0 } else { 0.0 },
            topbar_from: if top_bar_pinned { 1.0 } else { 0.0 },
            topbar_to: if top_bar_pinned { 1.0 } else { 0.0 },
            topbar_started: Instant::now(),
            top_bar_pinned,
            search_focused: false,
            #[cfg(target_os = "macos")]
            traffic_lights: Some(false),
            suggestions: Vec::new(),
            suggest_for: String::new(),
            suggest_pending: None,
            suggest_visible: false,
            suggest_dismissed: None,
            watch_acc: 0.0,
            last_pos: 0.0,
            last_flush: Instant::now(),
            attempted: None,
            live_id: None,
            autoplay_first: std::env::var_os("UNLISTD_AUTOPLAY").is_some(),
            recent,
            suggest_terms: Vec::new(),
            remote_playlist: Load::Idle,
            remote_playlist_id: String::new(),
            remote_playlist_request: 0,
            remote_playlist_rest: false,
            remote_playlist_next: None,
            remote_playlist_more_loading: false,
            summary: Load::Idle,
            summary_for: String::new(),
            summary_open: false,
            ai_prompt: String::new(),
            chat_drafts: HashMap::new(),
            projects: projects::Projects::default(),
            chat_tasks: HashMap::new(),
            chat_failed: HashMap::new(),
            chat_partial: HashMap::new(),
            watch_panel: None,
            watch_panel_trigger: None,
            transcripts: HashMap::new(),
            chat_for: String::new(),
            chat: Vec::new(),
            chat_error: None,
            chat_waiting: HashMap::new(),
            chat_conversation: HashMap::new(),
            notes: Load::Idle,
            notes_for: String::new(),
            note_draft: String::new(),
            note: None,
            notes_page: NotesPage::default(),
            queue: queue.into_iter().take(200).collect(),
            autoplay_next,
            continue_watching: Load::Idle,
            chapters: Vec::new(),
            chapters_for: String::new(),
            sponsor: HashMap::new(),
            sleep_deadline: None,
            sleep_minutes: None,
            sleep_end: false,
            playlist_filter: String::new(),
            recommended: Vec::new(),
            recommended_loaded: false,
            recommended_pending: false,
            gamepad,
            ai_test: Load::Idle,
            ai_auth_busy: false,
            openrouter_session_key,
            chatgpt_session,
            chatgpt_model: String::new(),
            prefer_chatgpt,
            router_model_efforts,
            ai_models: None,
            ai_model_search: String::new(),
            account: SessionState::Private,
            session_folder: Err(String::new()),
            account_note: None,
            sign_in: None,
            sign_in_attempts: 0,
            sign_in_rect: None,
            sign_in_profile_removing: false,
            account_import: None,
            account_import_last: None,
            frames_drawn: 0,
        };
        app.load_session();
        stage!("struct_built");

        app.refresh_subs();
        app.feed_tabs = app.with_db(db::list_feed_tabs).unwrap_or_default();
        let stored = app.with_db(|conn| db::get_setting(conn, FEED_TAB_KEY)).flatten();
        app.feed_tab = remembered_feed_tab(stored.as_deref(), &app.feed_tabs);
        app.reload_podcasts();
        app.reload_downloads();
        app.load_settings_draft();
        app.settings.appearance.apply(&app.ctx);
        app.skins = t::scan_skins(&skins_dir());
        let skin_ctx = app.ctx.clone();
        app.apply_icon_skin(&skin_ctx, false);
        app.refresh_sync_status();
        app.adopt_cloud_if_unconfigured();
        app.maybe_sync_on_launch();
        app.ensure_loaded();
        stage!("ensure_loaded");
        // After the first page, so that a feed refresh it started goes first.
        app.backfill_avatars();
        app.check_updates_on_launch();
        if cfg!(windows) {
            app.spawn(async {
                let (amd, nvidia) = tokio::task::spawn_blocking(crate::embed::gpu_vendors)
                    .await.unwrap_or_default();
                Msg::GpuVendors(amd, nvidia)
            });
        }
        let start = std::env::var("UNLISTD_START").unwrap_or_default();
        let podcast_start = start_podcast_tab(&start);
        if let Ok(query) = std::env::var("UNLISTD_SHOT_QUERY") {
            // On the podcast search the query goes to that page's own field.
            if podcast_start == Some(PodcastTab::Search) && !query.trim().is_empty() {
                app.podcast_search.input = query;
                app.start_podcast_search();
            } else if !query.trim().is_empty() {
                app.search_input = query.clone();
                app.route = Route::Search(query.clone());
                // Mimic a submitted search, so the dropdown does not cover the
                // results in the capture.
                app.suggest_dismissed = Some(query);
                app.suggest_visible = false;
                app.ensure_loaded();
            }
        }
        // Debug aid for captures: open a page other than the first one.
        if let Ok(value) = std::env::var("UNLISTD_START") {
            if let Some(route) = start_route(&value) {
                app.route = route;
                if let Some(tab) = start_settings_tab(&value) {
                    app.settings_tab = tab;
                }
                // `feed:<tab>` opens that tab for this launch only; plain
                // `feed` opens "All", and `feed-edit` opens it with the list
                // of what it shows. None of them is remembered.
                if let Some(spec) = start_feed_tab(&value) {
                    let tab = find_feed_tab(&app.feed_tabs, spec).map(|tab| tab.tab_id.clone());
                    app.show_feed_tab(tab);
                } else if matches!(value.trim(), "feed" | "feed-edit") {
                    app.show_feed_tab(None);
                    if value.trim() == "feed-edit" {
                        app.open_all_editor();
                    }
                }
                app.notes_page.selected = start_notes_video(&value);
                if let Some(tab) = podcast_start {
                    app.podcast_tab = tab;
                }
                app.ensure_loaded();
                // After the load, which starts a channel on its videos.
                if value.trim().starts_with("channel-podcasts:") {
                    app.channel_tab = ChannelTab::Podcasts;
                }
            }
        }
        // Debug aid for captures: UNLISTD_TOAST="Saved" raises that toast.
        if app.shot_path.is_some() {
            if let Ok(message) = std::env::var("UNLISTD_TOAST") {
                app.toast(message);
            }
        }
        // Warm the public YouTube visitor context alongside the first screen,
        // so the first play request does not pay for it.
        app.rt.spawn(crate::stream::warm_visitor_data());
        // Warm mpv at launch so the first click never pays process startup.
        app.player.warm();
        stage!("new_done");
        app
    }

    /// Render one frame, capture it to `UNLISTD_SHOT`, then close. Returns true
    /// once the capture has been handled, so the frame is not drawn twice.
    fn capture_if_requested(&mut self, ctx: &egui::Context) -> bool {
        let Some(path) = self.shot_path.clone() else {
            return false;
        };
        let screenshot = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = screenshot {
            let [width, height] = image.size;
            let mut bytes = Vec::with_capacity(width * height * 4);
            for pixel in &image.pixels {
                bytes.extend_from_slice(&pixel.to_array());
            }
            if let Some(buffer) = image::RgbaImage::from_raw(width as u32, height as u32, bytes) {
                let _ = buffer.save(&path);
            }
            eprintln!("saved screenshot to {}", path.display());
            if stream::timing_enabled() {
                eprintln!(
                    "[unlistd startup] capture_done: {:.3}s since app built",
                    self.shot_started.elapsed().as_secs_f64()
                );
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return true;
        }
        // A still page draws no frames of its own: wake when the delay is up.
        let waited = self.shot_started.elapsed();
        if !self.shot_requested && waited <= self.shot_delay {
            ctx.request_repaint_after(self.shot_delay - waited + Duration::from_millis(10));
        }
        if !self.shot_requested && waited > self.shot_delay {
            if self.away.aids.shot_popout {
                // The pop-out window saves its own frame and closes the app;
                // until it is open there is nothing to capture.
                self.shot_requested = self.ask_pop_out_capture();
            } else {
                self.shot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        false
    }

    fn spawn<F>(&self, future: F)
    where
        F: std::future::Future<Output = Msg> + Send + 'static,
    {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let message = future.await;
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    /// Debug aid for captures: whether `UNLISTD_SHOT_MENU` names this
    /// menu or panel, to show it open in a frame nobody can click.
    fn shot_menu(&self, name: &str) -> bool {
        self.shot_path.is_some() && std::env::var("UNLISTD_SHOT_MENU").is_ok_and(|menu| menu.trim() == name)
    }

    fn toast(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
    }

    fn with_db<T>(&self, f: impl FnOnce(&Connection) -> T) -> Option<T> {
        let conn = self.db.lock().ok()?;
        Some(f(&conn))
    }

    fn record_search(&mut self, query: &str) {
        let query = query.trim().to_string();
        if query.is_empty() {
            return;
        }
        let _ = self.with_db(|conn| db::record_search(conn, &query));
        self.recent = self
            .with_db(|conn| db::list_searches(conn, 8))
            .unwrap_or_default();
    }

    fn persist_queue(&mut self) {
        self.queue.truncate(200);
        let json = serde_json::to_string(&self.queue).unwrap_or_default();
        let _ = self.with_db(|conn| db::set_setting(conn, "queue_json", &json));
    }

    /// SponsorBlock is a third-party request, so it stops when the user turns
    /// it off, and segments are fetched once per video per session.
    fn load_sponsor(&mut self, video_id: &str) {
        if !self.settings.sponsor_enabled || self.sponsor.contains_key(video_id) {
            return;
        }
        if self.sponsor.len() > 60 {
            self.sponsor.clear();
        }
        self.sponsor.insert(video_id.to_string(), Load::Loading);
        let categories = crate::sponsor::parse_categories(&self.settings.sponsor_categories);
        let id = video_id.to_string();
        self.spawn(async move {
            Msg::Sponsor(id.clone(), crate::sponsor::segments(&id, &categories).await)
        });
    }

    /// Seed search suggestions with the channels this device watches most.
    /// YouTube's own autocomplete supplies the actual terms; nothing more is
    /// inferred about the user.
    fn load_recommendations(&mut self) {
        if self.recommended_loaded || self.recommended_pending {
            return;
        }
        let seeds = self
            .with_db(|conn| {
                let mut seeds: Vec<String> = db::stats_overview(conn)
                    .top_channels
                    .iter()
                    .filter(|channel| !channel.channel_name.trim().is_empty())
                    .take(2)
                    .map(|channel| channel.channel_name.clone())
                    .collect();
                if seeds.is_empty() {
                    for entry in db::list_history(conn, 8) {
                        if !entry.channel_name.trim().is_empty() {
                            seeds.push(entry.channel_name.clone());
                        }
                        if seeds.len() >= 2 {
                            break;
                        }
                    }
                }
                seeds.sort();
                seeds.dedup();
                seeds.truncate(2);
                seeds
            })
            .unwrap_or_default();
        if seeds.is_empty() {
            self.recommended_loaded = true;
            return;
        }
        self.recommended_pending = true;
        let youtube = self.youtube.clone();
        self.spawn(async move {
            // The seeds are asked together; their answers are read in seed order.
            let answers = futures::future::join_all(seeds.iter().map(|seed| youtube.search_terms(seed))).await;
            let mut terms: Vec<String> = Vec::new();
            for found in answers.into_iter().flatten() {
                for term in found {
                    if !terms.iter().any(|existing| existing.eq_ignore_ascii_case(&term)) {
                        terms.push(term);
                    }
                }
            }
            terms.truncate(6);
            Msg::Recommendations(terms)
        });
    }

    /// Chooses the ChatGPT sign-in, or the saved API key, for OpenAI
    /// requests, and keeps the choice for the next launch.
    fn set_prefer_chatgpt(&mut self, prefer: bool) {
        self.prefer_chatgpt = prefer;
        let _ = self.with_db(|conn| crate::summary_auth::save_chatgpt_in_use(conn, prefer));
    }

    /// What a summary request needs, from the settings as they are shown: the
    /// chosen provider, its model, and the key typed in or else the one
    /// stored for that provider. `None` when there is no key.
    fn using_chatgpt(&self) -> bool {
        self.settings.ai_provider == crate::summary::Provider::OpenAi
            && self.prefer_chatgpt
            && self.chatgpt_session.is_some()
            && self.settings.ai_key.trim().is_empty()
    }

    /// The browser sign-in `provider` has, named as the AI settings show it,
    /// or None when it has none.
    fn ai_sign_in(&self, provider: crate::summary::Provider) -> Option<String> {
        use crate::summary::Provider;
        match provider {
            Provider::OpenAi => self.chatgpt_session.as_ref().map(|session| match session.email.trim() {
                "" => "ChatGPT".to_string(),
                email => format!("ChatGPT ({email})"),
            }),
            Provider::OpenRouter => self.openrouter_session_key.as_ref().map(|_| "OpenRouter".to_string()),
            _ => None,
        }
    }

    /// The shown provider's requests go through its browser sign-in rather
    /// than an API key: nothing is typed in the key field, and for OpenAI
    /// ChatGPT is the one chosen.
    fn ai_signed_in_use(&self) -> bool {
        use crate::summary::Provider;
        match self.settings.ai_provider {
            Provider::OpenAi => self.using_chatgpt(),
            Provider::OpenRouter => self.openrouter_session_key.is_some() && self.settings.ai_key.trim().is_empty(),
            _ => false,
        }
    }

    fn effective_ai_model(&self) -> &str {
        if self.using_chatgpt() {
            match self.chatgpt_model.trim() {
                "" => "gpt-6.2-sol",
                model => model,
            }
        } else {
            match self.settings.ai_model.trim() {
                "" => self.settings.ai_provider.default_model(),
                model => model,
            }
        }
    }

    fn ai_config(&self) -> Option<crate::summary::SummaryConfig> {
        let provider = self.settings.ai_provider;
        let typed = self.settings.ai_key.trim();
        let session_key = self.openrouter_session_key.as_deref()
            .filter(|_| provider == crate::summary::Provider::OpenRouter);
        let chatgpt = self.chatgpt_session.clone().filter(|_| self.using_chatgpt());
        let key = if chatgpt.is_some() {
            String::new()
        } else if !typed.is_empty() {
            typed.to_string()
        } else if let Some(key) = session_key {
            key.to_string()
        } else {
            self.with_db(|conn| crate::summary::stored_key(conn, provider)).unwrap_or_default()
        };
        if key.trim().is_empty() && chatgpt.is_none() {
            return None;
        }
        Some(crate::summary::SummaryConfig {
            provider,
            endpoint: self.settings.ai_endpoint.trim().to_string(),
            model: self.effective_ai_model().to_string(),
            key,
            effort: self.settings.ai_effort.clone(),
            router_efforts: self.router_model_efforts.get(&crate::summary::router_catalog_id(self.effective_ai_model())).cloned(),
            chatgpt,
        })
    }

    /// Shows another provider's model and whether it has a key. A key typed
    /// for the provider shown before is dropped rather than carried over.
    fn select_ai_provider(&mut self, provider: crate::summary::Provider) {
        let stored = self.with_db(|conn| {
            (
                crate::summary::stored_model(conn, provider),
                !crate::summary::stored_key(conn, provider).is_empty(),
                db::get_setting(conn, provider.effort_setting()).unwrap_or_default(),
            )
        });
        let (model, has_key, effort) = stored.unwrap_or_else(|| (provider.default_model().to_string(), false, String::new()));
        let settings = &mut self.settings;
        settings.ai_provider = provider;
        settings.ai_model = model;
        settings.ai_effort = effort;
        settings.has_ai_key = has_key;
        settings.ai_key.clear();
        self.ai_test = Load::Idle;
        self.ai_models = None;
    }

    /// Asks the provider in Settings for its models. OpenRouter answers without
    /// a key; the others need the one typed in or stored.
    fn browse_ai_models(&mut self) {
        let provider = self.settings.ai_provider;
        let config = self.ai_config().unwrap_or_else(|| crate::summary::SummaryConfig {
            provider,
            endpoint: self.settings.ai_endpoint.trim().to_string(),
            model: String::new(),
            key: String::new(),
            effort: String::new(),
            router_efforts: None,
            chatgpt: None,
        });
        let request = uuid::Uuid::new_v4();
        self.ai_models = Some(ModelCatalog {
            request,
            provider,
            endpoint: config.endpoint.clone(),
            chatgpt: config.chatgpt.is_some(),
            models: Load::Loading,
        });
        self.spawn(async move { Msg::AiModels(request, crate::summary::list_models(&config).await) });
    }

    fn test_ai_connection(&mut self) {
        let Some(config) = self.ai_config() else {
            self.ai_test = Load::Failed("Enter an API key first.".into());
            return;
        };
        self.ai_test = Load::Loading;
        self.spawn(async move { Msg::AiTest(crate::summary::test(&config).await) });
    }

    fn set_sleep(&mut self, choice: u32) {
        self.sleep_end = false;
        self.sleep_deadline = None;
        self.sleep_minutes = None;
        match choice {
            0 => {}
            999 => self.sleep_end = true,
            minutes => {
                self.sleep_minutes = Some(minutes);
                self.sleep_deadline = Some(Instant::now() + Duration::from_secs(minutes as u64 * 60));
            }
        }
    }

    fn cycle_sleep_timer(&mut self) {
        let next = match (self.sleep_minutes, self.sleep_end) {
            (None, false) => 15,
            (Some(15), _) => 30,
            (Some(30), _) => 60,
            (Some(60), _) => 999,
            _ => 0,
        };
        self.set_sleep(next);
        self.toast(match next {
            0 => "Sleep timer off".to_string(),
            999 => "Sleep timer: stop at end of video".to_string(),
            minutes => format!("Sleep timer: {minutes} minutes"),
        });
    }

    fn jump_next_chapter(&mut self) {
        let position = self.player.snapshot().position;
        if let Some(chapter) = self
            .chapters
            .iter()
            .find(|chapter| chapter.seconds as f64 > position + 2.0)
            .cloned()
        {
            self.player.seek_to(chapter.seconds as f64);
            self.toast(format!("Chapter: {}", chapter.title));
        }
    }

    fn poll_gamepad(&mut self, ctx: &egui::Context) {
        // gilrs does not wake egui on its own. Keep the frame loop alive while a
        // video page is open so a paused video still answers the controller.
        if self.gamepad.is_some() && matches!(self.route, Route::Watch(_)) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let mut events = Vec::new();
        if let Some(gamepad) = self.gamepad.as_mut() {
            while let Some(event) = gamepad.next_event() {
                events.push(event.event);
            }
        }
        let active = matches!(self.route, Route::Watch(_))
            && self.player.is_active()
            && !ctx.wants_keyboard_input();
        if !active {
            return;
        }
        for event in events {
            match event {
                gilrs::EventType::ButtonPressed(button, _) => match button {
                    gilrs::Button::South => self.player.toggle_pause(),
                    gilrs::Button::West => self.set_muted(!self.player.is_muted()),
                    gilrs::Button::North if !self.player.is_casting() => self.toggle_fullscreen(ctx),
                    gilrs::Button::DPadLeft => self.seek_by(-10.0),
                    gilrs::Button::DPadRight => self.seek_by(10.0),
                    gilrs::Button::DPadUp => self.set_volume(self.player.volume() + 5),
                    gilrs::Button::DPadDown => self.set_volume(self.player.volume() - 5),
                    gilrs::Button::LeftTrigger2 => self.set_speed(self.player.speed - 0.25),
                    gilrs::Button::RightTrigger2 => self.set_speed(self.player.speed + 0.25),
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn load_notes(&mut self, video_id: &str) {
        self.notes_for = video_id.to_string();
        self.notes = loaded(Ok(self
            .with_db(|conn| db::list_notes(conn, video_id))
            .unwrap_or_default()));
    }

    // ------------------------------------------------------------------ updates

    /// One quiet check per day in release builds, so a new release shows up
    /// without anyone hunting for it. Debug builds stay out of it unless
    /// `UNLISTD_UPDATE` is set, and `UNLISTD_NO_UPDATE` disables it outright.
    fn check_updates_on_launch(&mut self) {
        if std::env::var_os("UNLISTD_NO_UPDATE").is_some() {
            return;
        }
        let opted_in = !cfg!(debug_assertions) || std::env::var_os("UNLISTD_UPDATE").is_some();
        if !opted_in || !self.settings.auto_update {
            return;
        }
        let checked_at = self
            .with_db(|conn| db::get_setting(conn, "update_checked_at"))
            .flatten()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        if db::now_ms() - checked_at < 24 * 60 * 60 * 1000 {
            return;
        }
        self.check_updates();
    }

    fn check_updates(&mut self) {
        self.update = UpdateState::Checking;
        let now = db::now_ms().to_string();
        let _ = self.with_db(|conn| db::set_setting(conn, "update_checked_at", &now));
        self.spawn(async move {
            // Let the first screen settle: the check is never urgent.
            tokio::time::sleep(Duration::from_secs(3)).await;
            Msg::UpdateCheck(update::check().await)
        });
    }

    /// Runs one action of the Library card in the background. A native file
    /// dialog blocks the thread that opens it until it is answered, so it gets
    /// a thread of its own and the window keeps drawing the player.
    fn start_library_job(&mut self, job: LibraryJob) {
        if self.library_busy {
            return;
        }
        self.library_busy = true;
        let conn = Arc::clone(&self.db);
        let device = self.device.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let outcome = run_library_job(job, &conn, &device);
            let _ = tx.send(Msg::Library(job, outcome));
            ctx.request_repaint();
        });
    }

    // -------------------------------------------------------------- downloads

    /// Where ffmpeg is, if anywhere. Looked for once a session, the first time
    /// a page or a menu needs to know; "Check again" on the Downloads page
    /// forgets the answer.
    fn ffmpeg(&mut self) -> Option<PathBuf> {
        self.ffmpeg
            .get_or_insert_with(|| crate::tools::locate("ffmpeg"))
            .clone()
    }

    /// The Streamlink switch of the Playback card, with a line saying whether
    /// Streamlink is installed. It belongs to this device, where Streamlink is
    /// or is not installed, so it is stored at once and is not synced.
    fn streamlink_setting(&mut self, ui: &mut Ui) {
        let mut enabled = self.streamlink_enabled;
        if t::checkbox(ui, &mut enabled, "Use Streamlink for live streams when installed")
            .changed()
        {
            let value = if enabled { "1" } else { "0" };
            if self.with_db(|conn| db::set_setting(conn, "streamlink", value).is_ok()) == Some(true) {
                self.streamlink_enabled = enabled;
            } else {
                self.toast("Could not save the Streamlink setting");
            }
        }
        let found = self
            .streamlink_found
            .get_or_insert_with(|| crate::tools::locate("streamlink"));
        let note = match found {
            Some(path) => format!("Streamlink found at {}. This applies at once.", path.display()),
            None => "Streamlink was not found next to UnlistD or on PATH, so live streams play the built-in way. This applies at once."
                .to_string(),
        };
        ui.label(RichText::new(note).size(11.0).color(t::dim_2()));
    }

    fn hardware_decoding_setting(&mut self, ui: &mut Ui) {
        use crate::embed::HardwareDecoding;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Hardware decoding").size(12.0).color(t::dim()));
            let mut choice = self.hardware_decoding;
            egui::ComboBox::from_id_salt("settings-hardware-decoding")
                .selected_text(choice.label())
                .show_ui(ui, |ui| {
                    t::neutral_choices(ui);
                    for &option in HardwareDecoding::choices() {
                        if option == HardwareDecoding::Nvidia
                            && self.gpu_vendors.is_some_and(|(_, nvidia)| !nvidia)
                        {
                            continue;
                        }
                        ui.selectable_value(&mut choice, option, option.label());
                    }
                });
            if choice != self.hardware_decoding {
                if self.with_db(|conn| db::set_setting(conn, "hardware_decoding", choice.setting()).is_ok()) == Some(true) {
                    self.hardware_decoding = choice;
                    self.player.set_hardware_decoding(choice);
                    self.preview.set_hardware_decoding(choice);
                } else {
                    self.toast("Could not save the hardware decoding setting");
                }
            }
        });
        if !self.player.is_external() && self.player.snapshot().started {
            if let Some(decoder) = self.player.embedded.active_decoder() {
                t::sub(ui, &format!("Current decoder: {decoder}"));
            }
        }
        if let Some((amd, nvidia)) = self.gpu_vendors {
            if amd || nvidia {
                t::sub(ui, match (amd, nvidia) {
                    (true, true) => "AMD and NVIDIA adapters detected",
                    (true, false) => "AMD adapter detected",
                    _ => "NVIDIA adapter detected",
                });
            }
        }
        ui.label(
            RichText::new(
                "Auto selects hardware decoding when available. Windows can also try NVIDIA NVDEC or Direct3D 11, which supports AMD and other compatible GPUs. Playback falls back to software when needed.",
            )
            .size(11.0)
            .color(t::dim_2()),
        );
    }

    /// Read the download list again, and which finished files can be opened.
    fn reload_downloads(&mut self) {
        self.downloads = self.with_db(|conn| db::list_downloads(conn)).unwrap_or_default();
        self.openable = self
            .downloads
            .iter()
            .filter(|row| {
                row.state == DownloadState::Done
                    && downloads::may_open(Path::new(&row.file_path), &self.download_folder)
            })
            .map(|row| row.id)
            .collect();
    }

    /// Write where a download stands. False when the database refused.
    fn set_download_state(&mut self, id: i64, state: DownloadState, file: &str, error: &str) -> bool {
        self.with_db(|conn| db::set_download_state(conn, id, state, file, error, db::now_ms()))
            .is_some_and(|written| written.is_ok())
    }

    /// Queue a video, or queue it again in the row it already has: the menu
    /// entry, Retry and "Download again" all come here.
    fn queue_download(&mut self, video_id: &str, title: &str, channel_name: &str) {
        if self.ffmpeg().is_none() {
            self.toast(downloads::FFMPEG_NOTICE);
            return;
        }
        let queued =
            self.with_db(|conn| db::queue_download(conn, video_id, title, channel_name, db::now_ms()));
        match queued {
            Some(Ok(true)) => self.toast("Added to downloads"),
            Some(Ok(false)) => self.toast("Already in the download queue"),
            _ => self.toast("Couldn’t add the download"),
        }
        self.pump_downloads();
    }

    /// Start waiting downloads while there is room for them, and re-read the
    /// list. Called after everything that changes a download's state.
    fn pump_downloads(&mut self) {
        loop {
            self.reload_downloads();
            let Some(next) = downloads::next_to_start(&self.downloads, self.running.len()).cloned() else {
                return;
            };
            let Some(ffmpeg) = self.ffmpeg() else {
                // It was there when the entry was queued and "Check again"
                // has not found it since.
                if !self.set_download_state(next.id, DownloadState::Failed, "", downloads::FFMPEG_NOTICE) {
                    return;
                }
                continue;
            };
            // An entry that cannot be marked running would be picked again.
            if !self.set_download_state(next.id, DownloadState::Running, "", "") {
                return;
            }
            let request = downloads::Request {
                row_id: next.id,
                video_id: next.video_id,
                folder: self.download_folder.clone(),
                max_height: self.player.quality.height(),
                ytdlp: crate::tools::ytdlp(),
                ffmpeg,
                cloud_destination: self.download_cloud.clone(),
            };
            let id = next.id;
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            let db = Arc::clone(&self.db);
            let handle = downloads::start(request, move |file| {
                db.lock().ok().is_some_and(|conn| {
                    db::set_download_state(&conn, id, DownloadState::Running, &file.to_string_lossy(), "", db::now_ms()).is_ok()
                })
            }, move |event| {
                let _ = tx.send(Msg::Download(id, event));
                ctx.request_repaint();
            });
            self.running.insert(id, RunningDownload { handle, progress: None, cancelling: false });
        }
    }

    fn cancel_download(&mut self, id: i64) {
        if let Some(running) = self.running.get_mut(&id) {
            // The worker answers once yt-dlp has ended and the temp folder is
            // gone; the entry is cancelled then.
            running.cancelling = true;
            running.handle.cancel();
        } else {
            self.set_download_state(id, DownloadState::Cancelled, "", "");
            self.pump_downloads();
        }
    }

    /// Take a finished entry off the list. The saved file stays; what an
    /// unfinished download had fetched goes, because nothing else would ever
    /// remove it.
    fn remove_download(&mut self, id: i64) {
        if self.running.contains_key(&id) {
            return;
        }
        let _ = self.with_db(|conn| db::remove_download(conn, id));
        downloads::remove_temp(&self.download_folder, &downloads::temp_dir(&self.download_folder, id));
        self.reload_downloads();
    }

    /// Ask for the download folder. A native dialog blocks the thread that
    /// opens it, so it gets one of its own.
    fn pick_download_folder(&mut self) {
        if self.folder_picking {
            return;
        }
        self.folder_picking = true;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let folder = rfd::FileDialog::new().set_title("Download folder").pick_folder();
            let _ = tx.send(Msg::DownloadFolder(folder));
            ctx.request_repaint();
        });
    }

    /// End every running download because the app is going away. Their rows
    /// stay as they are and load as interrupted next time; partial files stay
    /// too, so Retry continues from them.
    fn stop_downloads(&mut self) {
        for running in self.running.values() {
            running.handle.stop();
        }
    }

    /// The Download entry of a video's menu. It is disabled, and says why
    /// underneath, when the video cannot be downloaded.
    fn download_entry(&mut self, ui: &mut Ui, card: &VideoCard, upcoming: bool) {
        let blocked = downloads::blocked(card.live, upcoming, self.ffmpeg().is_some());
        let clicked = ui
            .add_enabled_ui(blocked.is_none(), |ui| t::menu_item(ui, "Download"))
            .inner
            .clicked();
        if let Some(reason) = blocked {
            ui.scope(|ui| {
                ui.set_max_width(260.0);
                ui.add(egui::Label::new(RichText::new(reason).size(11.0).color(t::dim_2())).wrap());
            });
        }
        if clicked {
            self.queue_download(&card.id, &card.title, &card.channel_name);
            ui.close();
        }
    }

    /// Install in place when the build can replace itself (a macOS bundle or the
    /// packaged Windows exe), otherwise fetch the zip and show the user where it
    /// landed.
    fn install_update(&mut self) {
        // A failed install is installable too, so retrying it never needs a
        // second click on "Check for updates".
        let Some(release) = self.update.installable().cloned() else {
            return;
        };
        if update::can_self_install() {
            self.update = UpdateState::Installing;
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            // The download and bundle swap block, so keep them off the UI thread.
            std::thread::spawn(move || {
                let result = update::install(&release);
                let _ = tx.send(Msg::UpdateInstalled(release, result));
                ctx.request_repaint();
            });
        } else {
            self.update = UpdateState::Downloading;
            self.spawn(async move {
                let result = update::download(&release).await;
                Msg::UpdateDownloaded(release, result)
            });
        }
    }

    // ------------------------------------------------------------- navigation

    /// Leaving the watch page keeps the video playing: its picture goes where
    /// the "When you browse away" setting says, and Now playing controls it.
    /// The position is saved, as it is every few seconds.
    fn leave_watch(&mut self) {
        if matches!(self.route, Route::Watch(_)) {
            self.invalidate_pending_detail();
            self.bookmark_menu_open = false;
            self.share_menu_open = false;
            self.playback_menu_open = false;
            self.continue_watching = Load::Idle;
            self.scrubbing = false;
            if self.fullscreen {
                self.fullscreen = false;
                self.fullscreen_pending = Some(false);
                self.ctx
                    .send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            self.flush_watch();
            if self.on_playing_page() {
                self.left_watch_page();
            }
        }
    }

    fn remember(stack: &mut Vec<Route>, route: Route) {
        // Going back to the sign-in page would open a new sign-in.
        if route == Route::SignIn {
            return;
        }
        stack.push(route);
        if stack.len() > 40 {
            stack.remove(0);
        }
    }

    fn navigate(&mut self, route: Route) {
        self.cancel_opening();
        self.closing = None;
        self.delete_playlist_armed = None;
        if self.sidebar_hover && !self.sidebar_visible && self.sidebar_reveal > 0.01 {
            self.drawer_hold = true;
        }
        self.hover_now = None;
        self.stop_preview();
        if self.route != route {
            self.leave_watch();
            Self::remember(&mut self.stack, self.route.clone());
            self.forward_stack.clear();
        }
        self.route = route;
        self.ensure_loaded();
    }

    /// Opens Settings on the tab that answers what sent the user there.
    fn open_settings(&mut self, link: SettingsLink) {
        self.settings_tab = link.tab();
        self.navigate(Route::Settings);
    }

    fn back(&mut self) {
        self.hover_now = None;
        self.stop_preview();
        // Back during the opening undoes the opening, not the page it started
        // from; popping the stack here skipped a page.
        if self.opening.is_some() {
            self.cancel_opening();
            return;
        }
        if self.closing.is_some() {
            return;
        }
        if self.watch_zoom {
            let current = match &self.route {
                Route::Watch(id) => Some(id.clone()),
                _ => None,
            };
            if let (Some(id), Some(from)) = (current, self.last_poster) {
                if let Some((source, to)) = self.open_origins.get(&id).cloned() {
                    // Only when we return to the page that showed the card; a
                    // watch→watch back has no grid to land on.
                    if !matches!(source, Route::Watch(_))
                        && self.stack.last() == Some(&source)
                    {
                        let close = CloseAnim {
                            id,
                            from,
                            to,
                            started: Instant::now(),
                        };
                        // Swap now, not at the end: the destination page is what
                        // slides back up underneath the poster, which is the
                        // open played in reverse. `leave_watch` still runs while
                        // the route is Watch, so playback stops and the audio
                        // does not linger.
                        self.perform_back();
                        self.closing = Some(close);
                        self.last_poster = None;
                        self.ctx.request_repaint();
                        return;
                    }
                }
            }
        }
        self.finish_back();
    }

    /// The actual pop, once an optional close animation has finished.
    fn finish_back(&mut self) {
        self.closing = None;
        self.perform_back();
    }

    /// Pop the watch page without touching the close animation, which so lets
    /// the destination page draw while the poster is still on its way back.
    fn perform_back(&mut self) {
        if let Some(previous) = self.stack.pop() {
            self.leave_watch();
            Self::remember(&mut self.forward_stack, self.route.clone());
            self.route = previous;
            self.ensure_loaded();
        }
    }

    fn forward(&mut self) {
        self.hover_now = None;
        self.closing = None;
        self.cancel_opening();
        self.stop_preview();
        if let Some(next) = self.forward_stack.pop() {
            self.leave_watch();
            Self::remember(&mut self.stack, self.route.clone());
            self.route = next;
            self.ensure_loaded();
        }
    }

    /// Start (or leave alone) the metadata fetch for a video. Opening a card
    /// calls this before the route changes so the wait runs under the motion.
    fn load_detail(&mut self, id: &str) {
        if self.detail.is_idle() || self.detail_id != id {
            self.detail_id = id.to_string();
            self.detail = Load::Loading;
            self.request_detail(id);
        }
    }

    fn request_detail(&mut self, id: &str) {
        self.detail_request += 1;
        self.description = Load::Loading;
        let request = self.detail_request;
        // Resting on the video usually fetched its page already. That page is
        // handed over as a message, the way a fetched one arrives, so an open
        // goes through the same steps in the same order either way.
        if let Some(watch) = self.details.get(id, Instant::now()).cloned() {
            if stream::timing_enabled() {
                eprintln!("[unlistd timing] details for {id}: from memory");
            }
            let id = id.to_string();
            self.spawn(async move { Msg::Detail(id, request, Ok(Box::new(watch))) });
            return;
        }
        // A fetch a hover started and that is still on its way answers this.
        self.fetch_detail(id);
    }

    /// Fetch a video's watch page, unless a fresh one is kept or one is on its
    /// way. Hover and open share it, so the page is asked for once. The call
    /// is the anonymous one in every mode: nothing signed goes out on a hover.
    fn fetch_detail(&mut self, id: &str) {
        if !self.details.claim(id, Instant::now()) {
            return;
        }
        let youtube = self.youtube.clone();
        let id = id.to_string();
        self.spawn(async move {
            let started = Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(12), youtube.video(&id))
                .await
                .unwrap_or_else(|_| Err("The video API timed out".into()));
            if stream::timing_enabled() {
                let outcome = if result.is_ok() { "fetched in" } else { "failed after" };
                eprintln!(
                    "[unlistd timing] details for {id}: {outcome} {:.2}s",
                    started.elapsed().as_secs_f64()
                );
            }
            Msg::DetailFetched(id, result.map(Box::new))
        });
    }

    /// Starts the comments of the video whose watch page just arrived.
    fn start_comments(&mut self, id: &str, section: CommentSection) {
        self.comments_for = id.to_string();
        self.comments_changed = section == CommentSection::Changed;
        self.comments = match section {
            CommentSection::Token(token) => Some(CommentList::starting(token)),
            CommentSection::Off | CommentSection::Changed => None,
        };
        self.replies.clear();
        // With comments off the list keeps its first token and nothing is
        // asked for; the watch page asks once they are turned on.
        if first_comments_due(self.views.shows(ViewSwitch::Comments), self.comments.as_ref()) {
            self.load_comments(None);
        }
    }

    /// Asks for the next page of the comments, or of the replies to the
    /// comment `parent`. Comments are read without the account in every mode.
    fn load_comments(&mut self, parent: Option<String>) {
        let list = match &parent {
            None => self.comments.as_mut(),
            Some(comment) => self.replies.get_mut(comment),
        };
        let Some(token) = list.and_then(CommentList::ask) else {
            return;
        };
        let youtube = self.youtube.clone();
        let id = self.comments_for.clone();
        self.spawn(async move {
            let result = match &parent {
                None => youtube.comments(&token).await,
                Some(_) => youtube.replies(&token).await.map(Some),
            };
            Msg::Comments(id, parent, token, result)
        });
    }

    fn invalidate_pending_detail(&mut self) {
        if matches!(self.description, Load::Loading) {
            self.detail_request += 1;
            self.detail_id.clear();
        }
    }

    fn expects_detail(&self, id: &str, request: u64) -> bool {
        request == self.detail_request && self.detail_id == id
            && (matches!(&self.route, Route::Watch(active) if active == id)
                || self.opening.as_ref().is_some_and(|open| open.card.id == id))
    }

    fn ensure_loaded(&mut self) {
        match self.route.clone() {
            Route::Search(query) => {
                if self.search.is_idle() || query != self.search_query {
                    self.search_query = query.clone();
                    self.load_search(query);
                }
            }
            Route::Subscriptions => {
                if self.feed.is_idle() {
                    self.read_feed();
                }
                self.refresh_feed(FeedRefresh::Stale);
                if self.continue_watching.is_idle() {
                    self.continue_watching = loaded(Ok(self
                        .with_db(|conn| db::continue_watching(conn, 12))
                        .unwrap_or_default()));
                }
            }
            Route::Saved if self.saved.is_idle() => {
                self.saved = loaded(Ok(self
                    .with_db(|conn| db::list_saved(conn, 500))
                    .unwrap_or_default()));
            }
            Route::Playlists if self.playlists.is_idle() => {
                self.playlists = loaded(Ok(self
                    .with_db(db::list_playlists)
                    .unwrap_or_default()));
            }
            Route::Podcasts => {
                if self.podcast_feed.is_idle() {
                    self.read_podcast_feed();
                }
                if self.podcast_tab == PodcastTab::Episodes {
                    self.refresh_podcasts(PodcastRefresh::Stale);
                }
            }
            Route::RemotePlaylist(id) | Route::Podcast(id) => {
                if self.remote_playlist.is_idle() || self.remote_playlist_id != id {
                    self.remote_playlist_id = id.clone();
                    self.remote_playlist = Load::Loading;
                    self.load_remote_playlist(id);
                }
            }
            Route::Playlist(id) => {
                if self.playlists.is_idle() {
                    self.playlists = loaded(Ok(self
                        .with_db(db::list_playlists)
                        .unwrap_or_default()));
                }
                if self.playlist_items.is_idle() || self.playlist_id != id {
                    self.playlist_id = id.clone();
                    self.playlist_items = loaded(Ok(self
                        .with_db(|conn| db::list_playlist_items(conn, &id))
                        .unwrap_or_default()));
                }
            }
            Route::Channel(id) => {
                if self.channel.is_idle() || self.channel_id != id {
                    self.channel_id = id.clone();
                    self.channel_next = None;
                    self.channel_more_loading = false;
                    self.channel_videos.clear();
                    self.channel_tab = ChannelTab::Videos;
                    self.channel_podcasts = Load::Idle;
                    self.channel = Load::Loading;
                    let youtube = self.youtube.clone();
                    self.spawn(async move {
                        Msg::Channel(id.clone(), youtube.channel(&id).await)
                    });
                }
            }
            Route::Watch(id) => {
                self.load_detail(&id);
                if self.notes_for != id {
                    self.load_notes(&id);
                }
                if let Some(card) = self.find_card(&id) {
                    self.maybe_start(&card);
                    // A live stream has no segments to ask SponsorBlock for.
                    // A video opened without a card waits for its watch
                    // page, which says whether it is live.
                    if !card.live && !self.is_live(&id) {
                        self.load_sponsor(&id);
                    }
                }
            }
            Route::History if self.history.is_idle() => {
                self.history = loaded(Ok(self
                    .with_db(|conn| db::list_history(conn, 300))
                    .unwrap_or_default()));
            }
            // Files may have been moved or deleted since the list was read.
            Route::Downloads => self.reload_downloads(),
            // Notes are written on the watch page too; read them afresh.
            Route::Notes => self.reload_notes_page(),
            Route::Stats if self.stats.is_idle() => {
                self.stats = Load::Ready(
                    self.with_db(|conn| db::stats_overview(conn))
                        .unwrap_or_default(),
                );
            }
            Route::Settings => {
                self.load_settings_draft();
                self.refresh_sync_status();
                // Streamlink may have been installed since the last look.
                self.streamlink_found = None;
            }
            _ => {}
        }
    }

    fn load_search(&mut self, query: String) {
        self.search = Load::Loading;
        self.search_next = None;
        self.search_more_loading = false;
        let youtube = self.youtube.clone();
        self.spawn(async move { Msg::Search(query.clone(), youtube.search(&query).await) });
    }

    /// The first page of a playlist, then the rest of it a page at a time, so
    /// that Play all and Queue all work on the whole list.
    fn load_remote_playlist(&mut self, id: String) {
        self.remote_playlist_request += 1;
        self.remote_playlist_rest = false;
        self.remote_playlist_next = None;
        self.remote_playlist_more_loading = false;
        let request = self.remote_playlist_request;
        let youtube = self.youtube.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let first = youtube.playlist(&id).await;
            // A podcast's later episodes are asked for with Load more instead.
            let podcast = first.as_ref().is_ok_and(|page| page.playlist.podcast.is_some());
            let mut next = first.as_ref().ok().filter(|_| !podcast).and_then(|page| page.next.clone());
            let _ = tx.send(Msg::RemotePlaylist(request, first));
            ctx.request_repaint();
            while let Some(token) = next {
                let more = youtube.playlist_more(&token).await;
                next = more.as_ref().ok().and_then(|page| page.next.clone());
                let _ = tx.send(Msg::RemotePlaylistMore(request, more));
                ctx.request_repaint();
            }
        });
    }

    /// Shows the cached feed of the shown tab. Nothing is asked of YouTube.
    fn read_feed(&mut self) {
        let (rows, members) = match &self.feed_tab {
            None => (self.with_db(|conn| db::list_feed(conn, FEED_LIMIT)).unwrap_or_default(), Vec::new()),
            Some(tab) => self
                .with_db(|conn| (db::list_tab_feed(conn, tab, FEED_LIMIT), db::list_feed_tab_channels(conn, tab)))
                .unwrap_or_default(),
        };
        self.feed_tab_size = members.len();
        // A tab channel that is not a subscription brings its own avatar.
        let mut avatars: HashMap<&str, &str> = members
            .iter()
            .filter(|member| is_youtube_image(&member.channel_avatar))
            .map(|member| (member.channel_id.as_str(), member.channel_avatar.as_str()))
            .collect();
        for sub in self.subs.iter().filter(|sub| !sub.channel_avatar.is_empty()) {
            avatars.insert(sub.channel_id.as_str(), sub.channel_avatar.as_str());
        }
        let cards = rows
            .into_iter()
            .map(|row| {
                let avatar = avatars.get(row.channel_id.as_str()).copied().unwrap_or_default();
                feed_card(row, avatar)
            })
            .collect();
        self.feed = Load::Ready(cards);
    }

    /// Asks YouTube for the feeds of the channels `which` names, in the
    /// background. Does nothing while a refresh is running or while YouTube
    /// asked for a pause, and makes no request when no channel is due.
    fn refresh_feed(&mut self, which: FeedRefresh) {
        let now = db::now_ms();
        if !both_feeds_may_refresh(self.feed_refreshing, self.podcast_refreshing, self.feed_cooldown_until(), now) {
            if self.feed_refreshing {
                self.feed_again |= which == FeedRefresh::Missing;
            } else if self.podcast_refreshing {
                // Asked when the podcasts' refresh ends.
                self.feed_again |= which == FeedRefresh::Missing;
                if matches!(which, FeedRefresh::All | FeedRefresh::Tab(_)) {
                    self.toast("Podcasts are refreshing. Try again in a moment.");
                }
            } else if matches!(which, FeedRefresh::All | FeedRefresh::Tab(_)) {
                self.toast("YouTube asked for a pause. Try again later.");
            }
            return;
        }
        let channels = self
            .with_db(|conn| {
                let _ = db::prune_feed(conn);
                match &which {
                    FeedRefresh::Stale => db::stale_feed_channels(conn, now),
                    FeedRefresh::Missing => db::unfetched_feed_channels(conn),
                    FeedRefresh::All => db::followed_feed_channels(conn),
                    FeedRefresh::Tab(tab) => db::list_feed_tab_channels(conn, tab)
                        .into_iter()
                        .map(|member| member.channel_id)
                        .collect(),
                }
            })
            .unwrap_or_default();
        if channels.is_empty() {
            return;
        }
        self.feed_refreshing = true;
        self.feed_asked = channels.len();
        self.feed_failed = 0;
        self.feed_note = None;

        let youtube = self.youtube.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let send = |message: Msg| {
                let _ = tx.send(message);
                ctx.request_repaint();
            };
            let mut blocked = false;
            let mut batch = Vec::new();
            // The channels whose feeds failed. Their Videos tab is asked next.
            let mut failed = Vec::new();

            let mut feeds = futures::stream::iter(channels.into_iter().map(|id| {
                let youtube = youtube.clone();
                async move {
                    let answer = youtube.channel_feed_rss(&id).await;
                    (id, answer)
                }
            }))
            .buffer_unordered(FEED_RSS_CHANNELS);
            while let Some((id, answer)) = feeds.next().await {
                match answer {
                    Ok(feed) => batch.push((id, Ok(feed))),
                    Err(FeedError::Failed(_)) => failed.push(id),
                    Err(FeedError::Blocked) => {
                        blocked = true;
                        break;
                    }
                }
                if batch.len() >= FEED_BATCH {
                    send(Msg::FeedBatch(std::mem::take(&mut batch)));
                }
            }

            if !blocked {
                let mut tabs = futures::stream::iter(failed.into_iter().map(|id| {
                    let youtube = youtube.clone();
                    async move {
                        let answer = youtube.channel_feed_tab(&id).await;
                        (id, answer)
                    }
                }))
                .buffer_unordered(FEED_TAB_CHANNELS);
                while let Some((id, answer)) = tabs.next().await {
                    match answer {
                        Ok(feed) => batch.push((id, Ok(feed))),
                        Err(FeedError::Failed(error)) => batch.push((id, Err(error))),
                        Err(FeedError::Blocked) => {
                            blocked = true;
                            break;
                        }
                    }
                    if batch.len() >= FEED_BATCH {
                        send(Msg::FeedBatch(std::mem::take(&mut batch)));
                    }
                }
            }
            if !batch.is_empty() {
                send(Msg::FeedBatch(batch));
            }
            send(Msg::FeedDone(blocked));
        });
    }

    /// When the pause YouTube asked for ends, in milliseconds; 0 for never.
    fn feed_cooldown_until(&self) -> i64 {
        self.with_db(cooldown_until).unwrap_or(0)
    }

    /// YouTube turned a refresh away: nothing is refreshed for half an hour.
    fn start_feed_cooldown(&mut self) {
        let _ = self.with_db(|conn| start_cooldown(conn, db::now_ms()));
    }

    // ---------------------------------------------------------------- podcasts

    /// Reads the followed podcasts after a follow, an unfollow or a merge.
    fn reload_podcasts(&mut self) {
        self.podcasts = self.with_db(db::list_podcasts).unwrap_or_default();
        self.podcast_ids = self.podcasts.iter().map(|podcast| podcast.playlist_id.clone()).collect();
    }

    /// Shows the cached episodes of the followed podcasts. Nothing is asked of
    /// YouTube.
    fn read_podcast_feed(&mut self) {
        let rows = self.with_db(|conn| db::list_podcast_feed(conn, PODCAST_FEED_LIMIT)).unwrap_or_default();
        self.podcast_feed = Load::Ready(rows.into_iter().map(episode_card).collect());
    }

    /// Asks YouTube for the newest episodes of the podcasts `which` names, in
    /// the background, with the subscriptions feed's manners: one refresh at
    /// a time, and none while that feed refreshes or during the pause YouTube
    /// asked either of them for. A podcast that fails keeps its episodes.
    fn refresh_podcasts(&mut self, which: PodcastRefresh) {
        let now = db::now_ms();
        if !both_feeds_may_refresh(self.feed_refreshing, self.podcast_refreshing, self.feed_cooldown_until(), now) {
            if self.podcast_refreshing || self.feed_refreshing {
                // Asked when the running refresh ends.
                self.podcast_again |= which == PodcastRefresh::Missing;
                if which == PodcastRefresh::All && !self.podcast_refreshing {
                    self.toast("Subscriptions are refreshing. Try again in a moment.");
                }
            } else if which == PodcastRefresh::All {
                self.toast("YouTube asked for a pause. Try again later.");
            }
            return;
        }
        let podcasts = self
            .with_db(|conn| {
                let _ = db::prune_podcast_episodes(conn);
                match which {
                    PodcastRefresh::Stale => db::stale_podcasts(conn, now),
                    PodcastRefresh::Missing => db::unfetched_podcasts(conn),
                    PodcastRefresh::All => db::followed_podcasts(conn),
                }
            })
            .unwrap_or_default();
        if podcasts.is_empty() {
            return;
        }
        self.podcast_refreshing = true;
        self.podcast_asked = podcasts.len();
        self.podcast_failed = 0;
        self.podcast_note = None;

        let youtube = self.youtube.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let send = |message: Msg| {
                let _ = tx.send(message);
                ctx.request_repaint();
            };
            let mut blocked = false;
            let mut batch = Vec::new();
            let mut feeds = futures::stream::iter(podcasts.into_iter().map(|id| {
                let youtube = youtube.clone();
                async move {
                    let answer = youtube.podcast_feed(&id).await;
                    (id, answer)
                }
            }))
            .buffer_unordered(PODCAST_FETCHES);
            while let Some((id, answer)) = feeds.next().await {
                match answer {
                    Ok(feed) => batch.push((id, Ok(feed))),
                    Err(FeedError::Failed(error)) => batch.push((id, Err(error))),
                    // Asking for more podcasts would make the pause longer.
                    Err(FeedError::Blocked) => {
                        blocked = true;
                        break;
                    }
                }
                if batch.len() >= FEED_BATCH {
                    send(Msg::PodcastBatch(std::mem::take(&mut batch)));
                }
            }
            if !batch.is_empty() {
                send(Msg::PodcastBatch(batch));
            }
            send(Msg::PodcastDone(blocked));
        });
    }

    /// Follows or unfollows a podcast. Nothing is written to YouTube, and the
    /// channel's subscription is left as it is. A new follow has its
    /// episodes fetched at once.
    fn set_podcast_follow(&mut self, podcast: &db::Podcast, follow: bool) {
        match self.with_db(|conn| db::set_podcast_follow(conn, podcast, follow)) {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                self.toast(format!("Could not save the podcast: {error}"));
                return;
            }
            None => return,
        }
        self.unfollow_armed = None;
        self.reload_podcasts();
        self.read_podcast_feed();
        if follow {
            self.refresh_podcasts(PodcastRefresh::Missing);
        }
    }

    /// Runs the query in the podcast search field, replacing the results.
    fn start_podcast_search(&mut self) {
        let query = self.podcast_search.input.trim().to_string();
        if query.is_empty() {
            return;
        }
        let search = &mut self.podcast_search;
        search.request += 1;
        search.query = query.clone();
        search.results.clear();
        search.next = None;
        search.loading = true;
        search.more_loading = false;
        search.failed = None;
        let request = search.request;
        let youtube = self.youtube.clone();
        self.spawn(async move { Msg::PodcastSearch(request, youtube.search_podcasts(&query).await) });
    }

    /// Asks for the results after the ones shown.
    fn more_podcast_results(&mut self) {
        let search = &mut self.podcast_search;
        let Some(token) = search.next.clone().filter(|_| !search.more_loading && !search.loading) else {
            return;
        };
        search.more_loading = true;
        search.failed = None;
        let request = search.request;
        let youtube = self.youtube.clone();
        self.spawn(async move { Msg::PodcastSearchMore(request, youtube.search_podcasts_more(&token).await) });
    }

    /// The next page of the open podcast's episodes.
    fn more_podcast_episodes(&mut self) {
        if self.remote_playlist_more_loading {
            return;
        }
        let Some(token) = self.remote_playlist_next.clone() else { return };
        self.remote_playlist_more_loading = true;
        let request = self.remote_playlist_request;
        let youtube = self.youtube.clone();
        self.spawn(async move { Msg::RemotePlaylistMore(request, youtube.playlist_more(&token).await) });
    }

    /// The card of a row the database keeps (History, Saved, a local playlist),
    /// which stores less about a video than a listing from YouTube shows.
    fn stored_card(video_id: &str, title: &str, channel_id: &str, channel_name: &str, duration: i64) -> VideoCard {
        VideoCard {
            id: video_id.to_string(),
            title: title.to_string(),
            channel_id: channel_id.to_string(),
            channel_name: channel_name.to_string(),
            channel_avatar: String::new(),
            duration,
            views: 0,
            published: String::new(),
            published_unix: 0,
            thumbnail: String::new(),
            live: false,
        }
    }

    fn history_card(item: &HistoryEntry) -> VideoCard {
        Self::stored_card(&item.video_id, &item.title, &item.channel_id, &item.channel_name, item.duration)
    }

    fn find_card(&self, id: &str) -> Option<VideoCard> {
        if let Some(card) = self.opened.as_ref().filter(|card| card.id == id) {
            return Some(card.clone());
        }
        for list in [
            self.search.ready().map(|results| &results.videos),
            self.feed.ready(),
            self.podcast_feed.ready(),
            self.remote_playlist.ready().map(|playlist| &playlist.videos),
        ] {
            if let Some(list) = list {
                if let Some(card) = list.iter().find(|card| card.id == id) {
                    return Some(card.clone());
                }
            }
        }
        if let Some(channel) = self.channel.ready() {
            if let Some(card) = channel.videos.iter().find(|card| card.id == id) {
                return Some(card.clone());
            }
        }
        // History rows have no video card of their own; a minimal one lets the
        // watch page draw its poster immediately so the expand can animate.
        // The Continue watching shelf is included because its entries are often
        // not in the subscription feed, and opening one still has to start.
        for item in self
            .history
            .ready()
            .into_iter()
            .flatten()
            .chain(self.continue_watching.ready().into_iter().flatten())
        {
            if item.video_id == id {
                return Some(Self::history_card(item));
            }
        }
        if let Some(card) = self.channel_videos.iter().find(|card| card.id == id) {
            return Some(card.clone());
        }
        if let Some(detail) = self.detail.ready() {
            if detail.card.id == id {
                return Some(detail.card.clone());
            }
        }
        None
    }

    // ---------------------------------------------------------------- settings

    fn load_settings_draft(&mut self) {
        let Some(draft) = self.with_db(|conn| {
            let sync = SyncSettings::load(conn);
            if let Err(err) = crate::summary::migrate_settings(conn) {
                eprintln!("[ai] could not sort the settings of an older build: {err}");
            }
            let ai_provider = crate::summary::stored_provider(conn);
            SettingsDraft {
                playback: db::get_setting(conn, "playback")
                    .unwrap_or_else(|| "embedded".into()),
                wide_player: db::get_setting(conn, "wide_player")
                    .map(|value| value == "1")
                    .unwrap_or(false),
                playback_speed: db::get_setting(conn, "playback_speed")
                    .and_then(|value| value.parse::<f32>().ok())
                    .unwrap_or(1.0)
                    .clamp(0.25, 4.0),
                quality: db::get_setting(conn, "quality")
                    .unwrap_or_else(|| "auto".to_string()),
                previews: db::get_setting(conn, "previews")
                    .map(|value| value != "0")
                    .unwrap_or(true),
                sidebar_hover: db::get_setting(conn, "sidebar_hover")
                    .map(|value| value == "1")
                    .unwrap_or(false),
                top_bar_pinned: db::get_setting(conn, "top_bar_pinned")
                    .map(|value| value == "1")
                    .unwrap_or(false),
                watch_zoom: db::get_setting(conn, "watch_zoom")
                    .map(|value| value != "0")
                    .unwrap_or(true),
                anim_speed: anim_preset(
                    &db::get_setting(conn, "anim_speed").unwrap_or_default(),
                )
                .to_string(),
                appearance: t::Appearance::load(&db::get_setting(conn, "appearance").unwrap_or_default()),
                icon_skin: db::get_setting(conn, "icon_skin").unwrap_or_default(),
                auto_update: db::get_setting(conn, "auto_update")
                    .map(|value| value != "0")
                    .unwrap_or(true),
                mpv_path: db::get_setting(conn, "mpv_path").unwrap_or_default(),
                history_enabled: db::get_setting(conn, "history_enabled")
                    .map(|v| v != "0")
                    .unwrap_or(true),
                ai_enabled: db::get_setting(conn, "ai_enabled")
                    .map(|v| v == "1")
                    .unwrap_or(false),
                ai_provider,
                ai_endpoint: db::get_setting(conn, "ai_endpoint").unwrap_or_default(),
                ai_model: crate::summary::stored_model(conn, ai_provider),
                ai_effort: db::get_setting(conn, ai_provider.effort_setting()).unwrap_or_default(),
                ai_key: String::new(),
                has_ai_key: !crate::summary::stored_key(conn, ai_provider).is_empty(),
                autoplay_next: db::get_setting(conn, "autoplay_next")
                    .map(|v| v != "0")
                    .unwrap_or(true),
                sponsor_enabled: crate::sponsor::enabled(conn),
                sponsor_categories: db::get_setting(conn, "sponsor_categories")
                    .unwrap_or_else(|| "sponsor,selfpromo,intro,outro".to_string()),
                gamepad_enabled: db::get_setting(conn, "gamepad")
                    .map(|v| v != "0")
                    .unwrap_or(true),
                sync_mode: sync.mode,
                sync_cloud: sync.cloud,
                sync_folder: sync.folder,
                sync_rclone: sync.rclone,
                webdav_url: sync.webdav_url,
                webdav_user: sync.webdav_user,
                webdav_pass: String::new(),
                has_password: !sync.webdav_pass.is_empty(),
                sync_auto: sync.auto,
                rclone_ok: false,
                rclone_remotes: Vec::new(),
            }
        }) else {
            return;
        };
        self.wide_player = draft.wide_player;
        self.preview_enabled = draft.previews;
        self.sidebar_hover = draft.sidebar_hover;
        self.set_top_bar_pinned(draft.top_bar_pinned);
        self.watch_zoom = draft.watch_zoom;
        self.anim_speed = draft.anim_speed.clone();
        if !self.sidebar_hover {
            self.sidebar_reveal = if self.sidebar_visible { 1.0 } else { 0.0 };
        }
        self.settings = draft;
        self.probe_sync_options();
    }

    fn probe_sync_options(&mut self) {
        if self.sync_options_loading {
            return;
        }
        self.sync_options_loading = true;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let clouds = sync::detect_clouds();
            let binary = sync::rclone_binary();
            let ok = sync::rclone_works();
            let remotes = if ok { sync::rclone_remotes() } else { Vec::new() };
            let _ = tx.send(Msg::SyncOptions(clouds, binary, ok, remotes));
            ctx.request_repaint();
        });
    }

    fn save_settings(&mut self) {
        let draft = self.settings.clone();
        let new_mode = PlaybackMode::from_setting(&draft.playback);
        let new_path = crate::player::executable(draft.mpv_path.trim());
        // Compare against the live backend, not the draft. The draft already
        // holds the new values, so comparing it with itself never applies them.
        let mode_changed = new_mode != self.player.mode;
        let path_changed = new_path != self.player.mpv;
        let mut saved_openai_key = false;
        let mut saved_openrouter_key = false;
        let saved = self.with_db(|conn| {
            let _ = db::set_setting(conn, "playback", new_mode.setting());
            let _ = db::set_setting(
                conn,
                "wide_player",
                if draft.wide_player { "1" } else { "0" },
            );
            let _ = db::set_setting(
                conn,
                "playback_speed",
                &format!("{:.2}", draft.playback_speed.clamp(0.25, 4.0)),
            );
            let _ = db::set_setting(conn, "quality", &draft.quality);
            let _ = db::set_setting(
                conn,
                "previews",
                if draft.previews { "1" } else { "0" },
            );
            let _ = db::set_setting(
                conn,
                "sidebar_hover",
                if draft.sidebar_hover { "1" } else { "0" },
            );
            let _ = db::set_setting(
                conn,
                "top_bar_pinned",
                if draft.top_bar_pinned { "1" } else { "0" },
            );
            let _ = db::set_setting(
                conn,
                "watch_zoom",
                if draft.watch_zoom { "1" } else { "0" },
            );
            let _ = db::set_setting(conn, "anim_speed", anim_preset(&draft.anim_speed));
            let _ = db::set_setting(conn, "icon_skin", draft.icon_skin.trim());
            let _ = db::set_setting(
                conn,
                "auto_update",
                if draft.auto_update { "1" } else { "0" },
            );
            let _ = db::set_setting(conn, "mpv_path", draft.mpv_path.trim());
            let _ = db::set_setting(
                conn,
                "history_enabled",
                if draft.history_enabled { "1" } else { "0" },
            );
            let _ = db::set_setting(
                conn,
                "ai_enabled",
                if draft.ai_enabled { "1" } else { "0" },
            );
            let provider = draft.ai_provider;
            let _ = db::set_setting(conn, crate::summary::PROVIDER_SETTING, provider.id());
            let _ = db::set_setting(conn, "ai_endpoint", draft.ai_endpoint.trim());
            let _ = db::set_setting(conn, provider.model_setting(), draft.ai_model.trim());
            let _ = db::set_setting(conn, provider.effort_setting(), &draft.ai_effort);
            if !draft.ai_key.trim().is_empty() {
                let key_saved = db::set_setting(conn, provider.key_setting(), draft.ai_key.trim()).is_ok();
                saved_openai_key = key_saved && provider == crate::summary::Provider::OpenAi;
                saved_openrouter_key = key_saved && provider == crate::summary::Provider::OpenRouter;
                if saved_openrouter_key {
                    let _ = crate::summary_auth::save_openrouter_key(conn, None);
                }
            }
            let _ = db::set_setting(
                conn,
                "autoplay_next",
                if draft.autoplay_next { "1" } else { "0" },
            );
            let _ = db::set_setting(
                conn,
                "sponsor_enabled",
                if draft.sponsor_enabled { "1" } else { "0" },
            );
            let _ = db::set_setting(conn, "sponsor_categories", &draft.sponsor_categories);
            let _ = db::set_setting(
                conn,
                "gamepad",
                if draft.gamepad_enabled { "1" } else { "0" },
            );
            let mut sync = SyncSettings::load(conn);
            sync.mode = match draft.sync_mode.as_str() {
                "cloud" | "folder" | "rclone" | "webdav" => draft.sync_mode.clone(),
                _ => "off".to_string(),
            };
            sync.cloud = draft.sync_cloud.clone();
            sync.folder = draft.sync_folder.trim().to_string();
            sync.rclone = draft.sync_rclone.trim().to_string();
            sync.webdav_url = draft.webdav_url.trim().to_string();
            sync.webdav_user = draft.webdav_user.clone();
            if !draft.webdav_pass.is_empty() {
                sync.webdav_pass = draft.webdav_pass.clone();
            }
            sync.auto = draft.sync_auto;
            sync.save(conn).is_ok()
        });
        if mode_changed || path_changed {
            self.player.configure(new_mode, new_path);
            self.attempted = None;
            self.pending_play = None;
        }
        if saved_openai_key {
            self.set_prefer_chatgpt(false);
            self.ai_models = None;
        }
        // An OpenRouter key saved by hand replaces the OpenRouter sign-in, now
        // and at the next launch: the latest choice is the one used.
        if saved_openrouter_key {
            self.openrouter_session_key = None;
            self.ai_models = None;
        }
        self.load_settings_draft();
        self.autoplay_next = self.settings.autoplay_next;
        self.sponsor.clear();
        if self.settings.gamepad_enabled {
            if self.gamepad.is_none() {
                self.gamepad = gilrs::Gilrs::new().ok();
            }
        } else {
            self.gamepad = None;
        }
        self.player.set_speed(self.settings.playback_speed as f64);
        self.set_quality(Quality::from_setting(&self.settings.quality));
        self.refresh_sync_status();
        if saved != Some(true) {
            self.toast("Could not save settings");
        }
    }

    /// Install the selected skin, or fall back to the bundled icons. `announce`
    /// stays false at launch so a skin missing on another machine does not
    /// toast before the window is up.
    fn apply_icon_skin(&mut self, ctx: &egui::Context, announce: bool) {
        let selected = std::env::var("UNLISTD_ICON_SKIN")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| self.settings.icon_skin.trim().to_string());

        if selected.is_empty() {
            t::clear_skin(ctx);
            if announce {
                self.toast("Icon skin: built-in");
            }
            return;
        }

        if selected == t::SF_SYMBOLS_ID {
            match t::install_sf_symbols(ctx) {
                Ok(name) => {
                    if announce {
                        self.toast(format!("Icon skin: {name}"));
                    }
                }
                Err(err) => {
                    eprintln!("icon skin: {err}");
                    t::clear_skin(ctx);
                    if announce {
                        self.toast(format!("Couldn’t load SF Symbols: {err}"));
                    }
                }
            }
            return;
        }

        let dir = self
            .skins
            .iter()
            .find(|skin| skin.id == selected)
            .map(|skin| skin.dir.clone())
            .unwrap_or_else(|| skins_dir().join(&selected));
        match t::install_skin(ctx, &dir) {
            Ok(name) => {
                if announce {
                    self.toast(format!("Icon skin: {name}"));
                }
            }
            Err(err) => {
                eprintln!("icon skin: {err}");
                t::clear_skin(ctx);
                if announce {
                    self.toast(format!("Couldn’t load icon skin: {err}"));
                }
            }
        }
    }

    fn refresh_sync_status(&mut self) {
        if let Some(status) = self.with_db(|conn| {
            let settings = SyncSettings::load(conn);
            let (target, enabled) = if settings.mode == "cloud" {
                let mount = self.sync_clouds.iter().find(|mount| mount.key == settings.cloud);
                (mount.map(|mount| mount.path.display().to_string())
                    .unwrap_or_else(|| "Cloud folder unavailable".into()), mount.is_some())
            } else {
                (settings.target(), settings.enabled())
            };
            SyncStatus {
                mode: settings.mode,
                enabled,
                target,
                last_at: db::get_setting(conn, "sync_last_at")
                    .and_then(|value| value.parse().ok()).unwrap_or_default(),
                last_error: db::get_setting(conn, "sync_last_error").unwrap_or_default(),
            }
        }) {
            self.sync_status = status;
        }
    }

    /// Drops what is held in memory of the library after a merge changed the
    /// database underneath: a finished sync, or an imported library file.
    fn reload_library(&mut self) {
        self.refresh_subs();
        self.reload_feed_tabs();
        self.history = Load::Idle;
        self.stats = Load::Idle;
        self.read_feed();
        self.refresh_feed(FeedRefresh::Missing);
        self.backfill_avatars();
        self.reload_podcasts();
        self.read_podcast_feed();
        self.refresh_podcasts(PodcastRefresh::Missing);
        self.saved = Load::Idle;
        self.reload_saved_ids();
        self.playlists = Load::Idle;
        self.playlist_items = Load::Idle;
        self.reload_synced_settings();
        self.ensure_loaded();
    }

    fn refresh_subs(&mut self) {
        self.subs = self
            .with_db(|conn| db::list_subscriptions(conn))
            .unwrap_or_default();
        // An avatar that is not on one of YouTube's image hosts counts as
        // missing: it is not fetched, and the backfill replaces it.
        for sub in &mut self.subs {
            if !is_youtube_image(&sub.channel_avatar) {
                sub.channel_avatar.clear();
            }
        }
        self.reload_feed_hidden();
    }

    fn reload_feed_hidden(&mut self) {
        self.feed_hidden = self.with_db(db::feed_hidden_channels).unwrap_or_default();
    }

    /// Fetches the avatar of each subscription that has none, three channel
    /// pages at a time, so the sidebar can show the real logo.
    ///
    /// It waits for a running feed refresh, which learns the avatar of every
    /// channel it had to read the Videos tab of, and asks only for what is
    /// still missing after it. Opening a channel's page stores its avatar too.
    fn backfill_avatars(&mut self) {
        let waiting = self.avatar_backfill || self.feed_refreshing;
        if !may_refresh(waiting, self.feed_cooldown_until(), db::now_ms()) {
            return;
        }
        let missing: Vec<String> = self
            .subs
            .iter()
            .filter(|sub| sub.channel_avatar.is_empty() && !self.avatar_requests.contains(&sub.channel_id))
            .map(|sub| sub.channel_id.clone())
            .collect();
        if missing.is_empty() {
            return;
        }
        self.avatar_backfill = true;

        let youtube = self.youtube.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let send = |message: Msg| {
                let _ = tx.send(message);
                ctx.request_repaint();
            };
            let mut blocked = false;
            let mut pages = futures::stream::iter(missing.into_iter().map(|id| {
                let youtube = youtube.clone();
                async move {
                    let answer = youtube.channel_feed_tab(&id).await;
                    (id, answer)
                }
            }))
            .buffer_unordered(FEED_TAB_CHANNELS);
            while let Some((id, answer)) = pages.next().await {
                match answer {
                    Ok(page) => send(Msg::SubAvatar(id, Some(page.avatar))),
                    Err(FeedError::Failed(_)) => send(Msg::SubAvatar(id, None)),
                    Err(FeedError::Blocked) => {
                        blocked = true;
                        break;
                    }
                }
            }
            send(Msg::AvatarsDone(blocked));
        });
    }

    /// First launch on a machine that has exactly one cloud client signed in:
    /// adopt it, so the second device needs no setup at all. Devices where sync
    /// was ever configured are left alone.
    fn adopt_cloud_if_unconfigured(&mut self) {
        let configured = self
            .with_db(|conn| db::get_setting(conn, "sync_mode"))
            .flatten()
            .is_some_and(|mode| !mode.trim().is_empty());
        if configured {
            return;
        }
        let clouds = sync::detect_clouds();
        let [cloud] = clouds.as_slice() else {
            return;
        };
        let key = cloud.key.to_string();
        let saved = self.with_db(|conn| {
            let mut settings = SyncSettings::load(conn);
            settings.mode = "cloud".into();
            settings.cloud = key.clone();
            settings.auto = true;
            settings.save(conn).is_ok()
        });
        if saved != Some(true) {
            return;
        }
        self.settings.sync_mode = "cloud".into();
        self.settings.sync_cloud = key;
        self.settings.sync_auto = true;
        self.sync_now();
    }

    fn maybe_sync_on_launch(&mut self) {
        self.adopt_rclone_if_needed();
        let settings = self
            .with_db(|conn| SyncSettings::load(conn))
            .unwrap_or_default();
        if settings.auto && settings.enabled() {
            self.last_auto_sync = Instant::now();
            self.sync_now();
        }
    }

    /// Auto-sync runs in the background every few minutes, so a second device
    /// catches up without anyone pressing anything.
    fn auto_sync_tick(&mut self) {
        const EVERY: Duration = Duration::from_secs(300);
        if self.sync_busy {
            return;
        }
        let since = self.last_auto_sync.elapsed();
        if since < EVERY {
            // An idle window is not drawn, so wake for the next one.
            self.ctx.request_repaint_after(EVERY - since);
            return;
        }
        self.last_auto_sync = Instant::now();
        self.ctx.request_repaint_after(EVERY);
        self.adopt_rclone_if_needed();
        let settings = self
            .with_db(|conn| SyncSettings::load(conn))
            .unwrap_or_default();
        if !settings.auto || !settings.enabled() {
            return;
        }
        self.sync_now();
    }

    /// A hover preview only replaces the poster once its own player has a
    /// decoded frame; before that the badge would be advertising nothing.
    fn preview_showing(&self, id: &str) -> bool {
        self.preview_id.as_deref() == Some(id) && self.preview.has_rendered_frame()
    }

    fn sync_now(&mut self) {
        if self.sync_busy {
            return;
        }
        // Setting up the client is the whole setup: if the wizard has written
        // a remote, use it instead of complaining that the field is empty.
        self.adopt_rclone_if_needed();
        let Some(settings) = self.with_db(|conn| SyncSettings::load(conn)) else {
            return;
        };
        if !settings.enabled() {
            let message = match settings.mode.as_str() {
                "cloud" => format!(
                    "{} is not set up on this device — sign in to its desktop app, then sync again",
                    sync::cloud_label(&settings.cloud)
                ),
                "folder" => "Set a sync folder first".to_string(),
                "rclone" => "Set the rclone remote first, for example mega:UnlistD".to_string(),
                "webdav" => "Set a WebDAV address first".to_string(),
                _ => "Pick a cloud account, a folder, rclone or WebDAV first".to_string(),
            };
            self.toast(message);
            return;
        }
        self.sync_busy = true;
        let db = Arc::clone(&self.db);
        let device = self.device.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let result = sync::run(&db, &settings, &device).await;
            if let Err(err) = &result {
                sync::record_failure(&db, err);
            }
            let _ = tx.send(Msg::Sync(result));
            ctx.request_repaint();
        });
    }

    /// The rclone wizard writes its remote outside UnlistD, so "run the
    /// wizard" is the whole setup: when sync is on rclone but no path is stored
    /// yet, adopt the only remote that exists.
    fn adopt_rclone_if_needed(&mut self) {
        let Some(mut settings) = self.with_db(|conn| SyncSettings::load(conn)) else {
            return;
        };
        if settings.mode != "rclone" || !settings.rclone.trim().is_empty() {
            return;
        }
        let remotes = sync::rclone_remotes();
        let [name] = remotes.as_slice() else {
            return;
        };
        settings.rclone = format!("{name}:UnlistD");
        if self.with_db(|conn| settings.save(conn).is_ok()) != Some(true) {
            return;
        }
        self.settings.sync_rclone = settings.rclone.clone();
        self.refresh_sync_status();
        self.toast(format!("Using the rclone remote {name}:UnlistD"));
    }

    /// The top-bar chip: a tick after a successful merge, a dot when something
    /// needs attention. Clicking it opens the sync settings.
    fn sync_chip(&mut self, ui: &mut egui::Ui, chip: Rect) {
        let (label, color, tick) = self.sync_state();
        let response = ui
            .interact(chip, ui.id().with("sync-chip"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter()
                .rect_filled(chip, CornerRadius::same(t::RADIUS), t::panel_2());
        }
        let icon = Rect::from_min_size(
            egui::pos2(chip.left() + 9.0, chip.center().y - 7.0),
            Vec2::splat(14.0),
        );
        if tick {
            let point = |x: f32, y: f32| {
                egui::pos2(
                    icon.min.x + icon.width() * x,
                    icon.min.y + icon.height() * y,
                )
            };
            ui.painter().line_segment(
                [point(0.1, 0.55), point(0.42, 0.85)],
                egui::Stroke::new(1.8_f32, color),
            );
            ui.painter().line_segment(
                [point(0.42, 0.85), point(0.92, 0.18)],
                egui::Stroke::new(1.8_f32, color),
            );
        } else {
            ui.painter().circle_filled(icon.center(), 3.5, color);
        }
        ui.painter().text(
            egui::pos2(chip.left() + 29.0, chip.center().y),
            Align2::LEFT_CENTER,
            label,
            t::semibold(11.0),
            color,
        );
        if response.clicked() {
            self.open_settings(SettingsLink::Sync);
        }
        let hint = if !self.sync_status.last_error.is_empty() {
            self.sync_status.last_error.clone()
        } else if self.sync_status.last_at > 0 {
            format!(
                "Synced {} · {}",
                t::format_relative(self.sync_status.last_at),
                self.sync_status.target
            )
        } else if self.sync_status.enabled {
            format!("Ready to sync through {}", self.sync_status.target)
        } else {
            "Open sync settings".to_string()
        };
        response.hint(hint);
    }

    /// The one true sync state, shared by the top bar and the Settings card:
    /// a tick only when the last pull/merge/push actually succeeded.
    fn sync_state(&self) -> (&'static str, Color32, bool) {
        if self.sync_status.mode.is_empty() || self.sync_status.mode == "off" {
            ("Sync off", t::dim_2(), false)
        } else if !self.sync_status.enabled {
            ("Not connected", t::dim(), false)
        } else if !self.sync_status.last_error.is_empty() {
            ("Sync failed", t::danger(), false)
        } else if self.sync_status.last_at > 0 {
            ("Synced", t::good(), true)
        } else {
            ("Ready to sync", t::dim(), false)
        }
    }

    /// A tick when the last sync succeeded, a dot otherwise, so the state reads
    /// at a glance instead of only as a sentence.
    fn sync_state_icon(ui: &mut egui::Ui, tick: bool, color: Color32) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
        let painter = ui.painter();
        if tick {
            let point = |x: f32, y: f32| {
                egui::pos2(
                    rect.min.x + rect.width() * x,
                    rect.min.y + rect.height() * y,
                )
            };
            painter.line_segment(
                [point(0.1, 0.55), point(0.42, 0.85)],
                egui::Stroke::new(1.8_f32, color),
            );
            painter.line_segment(
                [point(0.42, 0.85), point(0.92, 0.18)],
                egui::Stroke::new(1.8_f32, color),
            );
        } else {
            painter.circle_filled(rect.center(), 3.5, color);
        }
    }

    /// Open the bundled rclone's setup wizard in a terminal. It asks for an
    /// email, password and 2FA code, so it cannot run inside the app.
    fn open_rclone_setup(&mut self) {
        let binary = sync::rclone_binary();

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            match std::process::Command::new(&binary)
                .arg("config")
                .creation_flags(CREATE_NEW_CONSOLE)
                .spawn()
            {
                Ok(_) => self.toast("Finish the rclone wizard in the new window".to_string()),
                Err(err) => self.toast(format!("Could not start rclone: {err}")),
            }
        }

        #[cfg(not(windows))]
        {
            let path = binary
                .display()
                .to_string()
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            let script = format!("tell application \"Terminal\" to do script \"\\\"{path}\\\" config\"");
            match std::process::Command::new("osascript")
                .args(["-e", &script])
                .status()
            {
                Ok(_) => self.toast("Finish the rclone wizard in Terminal".to_string()),
                Err(err) => self.toast(format!("Could not open Terminal: {err}")),
            }
        }
    }

    // ---------------------------------------------------------------- playback

    fn maybe_start(&mut self, card: &VideoCard) {
        if self.attempted.as_deref() == Some(card.id.as_str()) {
            return;
        }
        let already_playing = self
            .player
            .now()
            .map(|now| now.video_id == card.id)
            .unwrap_or(false);
        if already_playing {
            return;
        }
        self.start_playback(card);
    }

    fn start_playback(&mut self, card: &VideoCard) {
        self.start_playback_at(card, None);
    }

    /// Start a video at a specific second, used by timestamped notes. `None`
    /// keeps the usual resume point.
    fn start_playback_at(&mut self, card: &VideoCard, at: Option<f64>) {
        self.start_playback_with(card, at, true, false);
    }

    /// Start a video at `at`, or its usual resume point. `new_view` counts
    /// it as watched once more; a video that moves to another player goes
    /// on as the view it was, and `paused` when it was paused there.
    fn start_playback_with(&mut self, card: &VideoCard, at: Option<f64>, new_view: bool, paused: bool) {
        if self.away_refuses(&card.id) {
            return;
        }
        self.flush_watch();
        self.opened = Some(card.clone());
        self.live_id = card.live.then(|| card.id.clone());
        // A card that does not know its length asks history, so a video
        // watched to its end starts over instead of resuming at its end.
        let (resume, length) = self
            .with_db(|conn| {
                let length = if card.duration > 0 { card.duration } else { db::history_duration(conn, &card.id) };
                (db::history_position(conn, &card.id), length)
            })
            .unwrap_or((0, card.duration));
        let start_at = at.unwrap_or_else(|| resume_point(card.live, resume, length));
        // The player bar appears now, before the stream URL is even known.
        if let Err(err) = self.player.begin(
            &card.id,
            &card.title,
            &card.channel_id,
            &card.channel_name,
            card.duration,
        ) {
            self.attempted = Some(card.id.clone());
            self.toast(err);
            return;
        }
        // Before the stream loads, so that it loads paused.
        if paused {
            self.player.set_paused(true);
        }

        self.attempted = Some(card.id.clone());
        self.last_pos = start_at;
        self.watch_acc = 0.0;
        self.last_flush = Instant::now();
        if new_view {
            self.record_view(card, start_at);
        }
        self.load_probe = Some(LoadProbe {
            id: card.id.clone(),
            clicked_at: Instant::now(),
            loaded_at: None,
            reported: false,
        });
        // Hover prefetch usually has this ready, so the load goes out at once.
        let height = self.player.quality.height();
        if let Some(stream) = self.streams.get(&card.id, height) {
            // A stream still on its way for the video before must not replace
            // this one when it arrives.
            self.pending_play = None;
            self.load_stream(&card.id, &stream, start_at);
        } else {
            self.pending_play = Some(PendingPlay {
                card: card.clone(),
                start_at,
                height,
                reopen: false,
                started_at: Instant::now(),
            });
            self.resolve(&card.id, height, stream::Intent::Play);
        }
    }

    /// Hand a resolved stream to the player. What was resolved is the latest
    /// word on whether the video is live: a card can be older than the end of
    /// a stream, and a card from the library never knew.
    fn load_stream(&mut self, id: &str, stream: &Resolved, start_at: f64) {
        if let Some(probe) = &mut self.load_probe {
            if probe.id == id {
                probe.loaded_at = Some(Instant::now());
            }
        }
        self.live_id = stream.live.then(|| id.to_string());
        // What loads has started, whatever the watch page said a moment ago.
        if self.detail_id == id {
            self.detail_upcoming = false;
        }
        // A live stream starts where it is now, never at a stored position.
        let start_at = if stream.live { 0.0 } else { start_at };
        if self.away.aids.log {
            eprintln!("[away] load {id} at {start_at:.1}");
        }
        let speed = self.player.speed;
        if let Some(cast) = &mut self.player.cast {
            cast.load(stream, start_at, speed);
            return;
        }
        self.player
            .load(&stream.video, stream.audio.as_deref(), id, start_at);
    }

    /// Whether the video that was last started is this one and is live.
    fn is_live(&self, id: &str) -> bool {
        self.live_id.as_deref() == Some(id)
    }

    /// End what was started for a stream that turned out not to have begun.
    /// Nothing failed, so nothing is said: the watch page shows when it
    /// starts. `attempted` stays set, so nothing starts it again by itself.
    fn stop_unstarted(&mut self, id: &str) {
        if self.pending_play.as_ref().is_some_and(|pending| pending.card.id == id) {
            self.pending_play = None;
            self.player.stop();
        }
    }

    /// A click on the poster while the video says "Starting…". A stream that
    /// has arrived but was never handed over (its message missed this start)
    /// loads now. A start whose lookup has waited past [`START_WAIT`] is
    /// ended, so the click begins a fresh one; a younger start is already
    /// under way and the click changes nothing.
    fn rekick_start(&mut self, card: &VideoCard) {
        let height = self.player.quality.height();
        if let Some(stream) = self.streams.get(&card.id, height) {
            let start_at = self
                .pending_play
                .as_ref()
                .filter(|pending| pending.card.id == card.id)
                .map(|pending| pending.start_at)
                .unwrap_or_else(|| {
                    let (resume, length) = self
                        .with_db(|conn| {
                            let length = if card.duration > 0 {
                                card.duration
                            } else {
                                db::history_duration(conn, &card.id)
                            };
                            (db::history_position(conn, &card.id), length)
                        })
                        .unwrap_or((0, card.duration));
                    resume_point(card.live, resume, length)
                });
            self.pending_play = None;
            self.load_stream(&card.id, &stream, start_at);
            return;
        }
        let stale = self
            .pending_play
            .as_ref()
            .is_some_and(|pending| pending.card.id == card.id && pending.started_at.elapsed() > START_WAIT);
        if stale {
            self.pending_play = None;
            self.player.stop();
            self.attempted = None;
            self.start_playback(card);
        }
    }

    /// Resolve a video's stream URLs in the background. Deduplicated by the
    /// cache, so hovering and then clicking only ever runs yt-dlp once.
    fn resolve(&mut self, id: &str, height: u32, intent: stream::Intent) {
        // While YouTube refuses this network a hover asks for nothing: it
        // would be refused too, and keeps the network flagged.
        let refused = self.bot_check_until.is_some_and(|until| Instant::now() < until);
        if refused && intent == stream::Intent::Prefetch {
            return;
        }
        if !self.streams.claim(id, height) {
            return;
        }
        self.player.warm();
        // A video the user opens meanwhile is asked for as them at once,
        // where that is allowed, instead of being refused first.
        if refused {
            if let Some(cookies) = self.session_copy() {
                self.resolve_signed(id, height, cookies);
                return;
            }
        }
        let options = stream::Options {
            intent,
            known_live: self.is_live(id),
            streamlink: self.streamlink_enabled,
            ..stream::Options::from(height)
        };
        let id = id.to_string();
        self.spawn(async move {
            let result = stream::resolve(&id, options).await;
            Msg::Stream(id, height, result)
        });
    }

    /// A private copy of the session's cookies for one signed stream lookup,
    /// when the user is signed in and has left "Play as me" on. The lookup
    /// deletes it.
    fn session_copy(&self) -> Option<stream::CookieCopy> {
        if !self.account_playback || self.youtube.session_state() != SessionState::SignedIn {
            return None;
        }
        let folder = self.session_folder.as_ref().ok()?;
        match self.youtube.write_session_cookies(folder, &stream::session_copy_name()) {
            Ok(path) => Some(stream::CookieCopy::new(path)),
            Err(err) => {
                eprintln!("[stream] {err}");
                None
            }
        }
    }

    /// Asks for a video's stream as the signed-in user. Only for a video the
    /// user opened, after YouTube refused the anonymous lookup.
    fn resolve_signed(&mut self, id: &str, height: u32, cookies: stream::CookieCopy) {
        let known_live = self.is_live(id);
        let id = id.to_string();
        self.spawn(async move {
            let result = stream::resolve_signed(&id, height, known_live, cookies).await;
            Msg::Stream(id, height, result)
        });
    }

    /// The "Play as me" switch of the Account card. It belongs to this device
    /// and its sign-in, so it is stored at once and is not synced.
    fn account_playback_setting(&mut self, ui: &mut Ui) {
        let mut enabled = self.account_playback;
        if t::checkbox(ui, &mut enabled, "Play as me when YouTube asks for a sign-in").changed() {
            let value = if enabled { "1" } else { "0" };
            if self.with_db(|conn| db::set_setting(conn, ACCOUNT_PLAYBACK_KEY, value).is_ok()) == Some(true) {
                self.account_playback = enabled;
            } else {
                self.toast("Could not save the setting");
            }
        }
        ui.label(
            RichText::new(
                "YouTube sometimes refuses to play anything on a network until the viewer signs in (\u{201c}confirm you\u{2019}re not a bot\u{201d}). With this on, a video you open is then asked for with your account. Hovers, previews and downloads never use it, and nothing is written to your account. YouTube does not support using an account outside its own apps and can restrict one that is.",
            )
            .size(12.0)
            .color(t::dim_2()),
        );
    }

    /// Prefetch once the pointer has rested on a card, so sweeping across the
    /// grid does not launch a resolver per card. The same timer gates previews.
    ///
    /// A card marked live is left alone: prefetched, it would sit in the
    /// cache from the built-in path and a click would never reach Streamlink.
    /// Its watch page is fetched like any other.
    ///
    /// Every list calls this for the video under the pointer, with or without
    /// a thumbnail to preview: it is the one way a hover starts anything.
    fn prefetch_hover(&mut self, id: &str, live: bool) {
        // Without this the end of the frame takes the pointer to have left,
        // and restarts the timer. A hovered thumbnail adds its preview after.
        self.hover_now = Some((id.to_string(), live, None));
        if self.hover_card.as_ref().map(|(hovered, ..)| hovered.as_str()) != Some(id) {
            self.hover_card = Some((id.to_string(), Instant::now(), false));
        }
        let mut ask = false;
        if let Some((_, since, asked)) = &mut self.hover_card {
            if !*asked && since.elapsed() >= Duration::from_millis(140) {
                *asked = true;
                ask = true;
            }
        }
        if ask {
            self.fetch_detail(id);
        }
        let height = self.player.quality.height();
        if !live && self.streams.get(id, height).is_none() {
            if let Some((_, since, _)) = &self.hover_card {
                if since.elapsed() >= Duration::from_millis(140)
                    && !self.prefetched.contains(&(id.to_string(), height))
                {
                    if stream::timing_enabled() {
                        eprintln!(
                            "[unlistd timing] preview prefetch {} @ {height}p after {}ms",
                            id,
                            since.elapsed().as_millis()
                        );
                    }
                    self.prefetched.insert((id.to_string(), height));
                    self.resolve(id, height, stream::Intent::Prefetch);
                    // The card grid only shows the 320 px thumb; having the
                    // full still ready is what makes the expand sharp.
                    self.thumbs.get(
                        &self.ctx,
                        &format!("{id}-maxres"),
                        format!("https://i.ytimg.com/vi/{id}/maxresdefault.jpg"),
                    );
                }
            }
        }
        self.ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn stop_preview(&mut self) {
        if self.preview_id.take().is_some() {
            self.preview.stop();
        }
    }

    fn sync_hover_preview(&mut self) {
        let Some((id, live, start_at)) = self.hover_now.clone() else {
            self.hover_card = None;
            self.stop_preview();
            return;
        };
        // The pointer is on the video's row, not on a thumbnail that previews.
        let Some(start_at) = start_at else {
            self.stop_preview();
            return;
        };
        if live || !self.preview_enabled {
            self.stop_preview();
            return;
        }
        let elapsed = match &self.hover_card {
            Some((hovered, since, _)) if hovered == &id => since.elapsed(),
            _ => {
                self.stop_preview();
                return;
            }
        };
        if elapsed < Duration::from_millis(700) {
            self.ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        if self.preview_id.as_deref() == Some(id.as_str()) {
            return;
        }
        let height = self.player.quality.height();
        let Some(stream) = self.streams.get(&id, height) else {
            self.ctx.request_repaint_after(Duration::from_millis(250));
            return;
        };
        self.stop_preview();
        if stream::timing_enabled() {
            eprintln!(
                "[unlistd timing] preview {} starts at {start_at:.1}s after {}ms hover",
                id,
                elapsed.as_millis()
            );
        }
        self.preview.load(&stream.video, None, &id, start_at);
        self.preview_id = Some(id);
        self.ctx.request_repaint();
    }

    fn preview_start(duration: i64) -> f64 {
        if duration > 0 {
            (duration as f64 * 0.1).clamp(5.0, 30.0)
        } else {
            // Some related feeds omit durations. Starting at the clamp floor
            // still skips the intro instead of showing the poster-like 0:00.
            5.0
        }
    }

    fn set_speed(&mut self, speed: f64) {
        let speed = speed.clamp(0.25, 4.0);
        self.player.set_speed(speed);
        self.settings.playback_speed = speed as f32;
        let _ = self.with_db(|conn| {
            db::set_setting(conn, "playback_speed", &format!("{speed:.2}"))
        });
    }

    fn set_muted(&mut self, muted: bool) {
        self.player.set_muted(muted);
        // A cast device's mute is its own, not this computer's setting.
        if !self.player.is_casting() {
            let _ = self.with_db(|conn| db::set_setting(conn, "muted", if muted { "1" } else { "0" }));
        }
    }

    fn set_volume(&mut self, volume: i32) {
        let volume = volume.clamp(0, self.player.volume_max());
        self.player.set_volume(volume);
        if volume > 0 && self.player.is_muted() {
            self.set_muted(false);
        }
        // The same for its volume.
        if !self.player.is_casting() {
            let _ = self.with_db(|conn| db::set_setting(conn, "volume", &volume.to_string()));
        }
    }

    fn set_quality(&mut self, quality: Quality) {
        if self.player.quality == quality {
            return;
        }
        let Some(now) = self.player.now().cloned() else {
            self.player.set_quality(quality);
            self.settings.quality = quality.setting().to_string();
            let _ = self.with_db(|conn| db::set_setting(conn, "quality", quality.setting()));
            return;
        };
        let position = self.player.snapshot().position;
        self.player.set_quality(quality);
        self.settings.quality = quality.setting().to_string();
        let _ = self.with_db(|conn| db::set_setting(conn, "quality", quality.setting()));
        if let Some(card) = self.find_card(&now.video_id) {
            self.flush_watch();
            self.player.last_seek = None;
            self.streams.clear_cache(&card.id);
            self.pending_play = Some(PendingPlay {
                card: card.clone(),
                start_at: position,
                height: quality.height(),
                reopen: true,
                started_at: Instant::now(),
            });
            self.resolve(&card.id, quality.height(), stream::Intent::Play);
        }
    }

    fn record_view(&mut self, card: &VideoCard, position: f64) {
        let _ = self.with_db(|conn| {
            db::record_watch(
                conn,
                &db::WatchUpdate {
                    video_id: &card.id,
                    title: &card.title,
                    channel_id: &card.channel_id,
                    channel_name: &card.channel_name,
                    duration: card.duration,
                    position: position as i64,
                    seconds: 0,
                    new_view: true,
                },
            )
        });
    }

    fn toggle_subscription(&mut self, channel_id: &str, name: &str, avatar: &str) {
        if channel_id.is_empty() {
            self.toast("Channel is still loading");
            return;
        }
        let _ = self.with_db(|conn| {
            let subscribed = db::is_subscribed(conn, channel_id);
            db::set_subscription(conn, channel_id, name, avatar, !subscribed)
                .map(|state| state)
                .unwrap_or(false)
        });
        self.refresh_subs();
        self.read_feed();
        self.refresh_feed(FeedRefresh::Missing);
        self.backfill_avatars();
    }

    /// The picture froze while the sound played on: the video's stream
    /// addresses most likely stopped answering. Fetches fresh ones and reopens
    /// the video where it was, the way a quality change does; a video that
    /// cannot be found again reopens the addresses mpv already has.
    fn recover_stall(&mut self, position: f64) {
        let Some(now) = self.player.now().cloned() else {
            return;
        };
        let Some(card) = self.find_card(&now.video_id) else {
            self.player.reopen(position);
            return;
        };
        let height = self.player.quality.height();
        self.flush_watch();
        self.player.last_seek = None;
        self.streams.clear_cache(&card.id);
        self.pending_play = Some(PendingPlay { card: card.clone(), start_at: position, height, reopen: true, started_at: Instant::now() });
        self.resolve(&card.id, height, stream::Intent::Play);
    }

    fn seek_by(&mut self, delta: f64) {
        let start = self.pending_play.as_ref().filter(|pending| !pending.reopen)
            .map(|pending| self.player.last_seek.unwrap_or(pending.start_at))
            .or_else(|| (!self.player.is_external()).then(|| self.player.embedded.startup_position()).flatten());
        // Startup completion publishes the new clock before clearing its queued target.
        let snapshot = self.player.snapshot();
        let limit = if snapshot.duration > 0.0 { snapshot.duration } else { f64::MAX };
        self.player.seek_to(relative_seek_target(snapshot.position, start, delta, limit));
    }

    fn account_watch(&mut self) {
        if !self.player.is_active() {
            return;
        }
        let starting = !self.player.is_external() && self.player.embedded.startup_position().is_some();
        let snapshot = self.player.snapshot();
        let delta = snapshot.position - self.last_pos;
        let first_lookup = self.pending_play.as_ref().is_some_and(|pending| !pending.reopen);
        if !starting && !first_lookup && snapshot.started && !snapshot.paused && delta > 0.0 && delta < 2.5 {
            self.watch_acc += delta;
        }
        self.last_pos = snapshot.position;

        if let Some(position) = self.player.take_stall() {
            self.recover_stall(position);
        }

        if let Some(deadline) = self.sleep_deadline {
            if Instant::now() >= deadline {
                self.sleep_deadline = None;
                self.sleep_minutes = None;
                self.player.set_paused(true);
                self.toast("Sleep timer paused playback");
            }
        }

        if !starting && self.pending_play.is_none() && self.settings.sponsor_enabled && snapshot.started && !snapshot.paused {
            // Segments can have arrived before the video was found to be live.
            let recorded = self.player.now().map(|now| now.video_id.clone()).filter(|id| !self.is_live(id));
            if let Some(id) = recorded {
                let target = self.sponsor.get(&id).and_then(|state| match state {
                    Load::Ready(segments) => {
                        crate::sponsor::skip_target(segments, snapshot.position)
                    }
                    _ => None,
                });
                if let Some(target) = target {
                    self.player.seek_to(target);
                }
            }
        }

        if snapshot.ended {
            let ended = self.player.now().map(|now| now.video_id.clone());
            self.flush_watch();
            self.player.stop();
            self.attempted = None;
            if self.sleep_end {
                self.sleep_end = false;
                self.sleep_minutes = None;
                self.toast("Sleep timer stopped playback");
            } else if self.autoplay_next {
                // Walkthrough playlists are long; keep going without a click
                // when the user asked for that.
                if let Some(next) = self.queue.first().cloned() {
                    self.queue.remove(0);
                    self.persist_queue();
                    // On the ended video's page the next one opens there. On
                    // any other page it plays where the last one did, without
                    // taking the user anywhere.
                    if away::next_opens_its_page(&self.route, ended.as_deref()) {
                        self.navigate(Route::Watch(next.id.clone()));
                        if self.attempted.as_deref() != Some(next.id.as_str()) {
                            self.start_playback(&next);
                        }
                    } else {
                        self.start_playback(&next);
                    }
                }
            }
            return;
        }
        if self.last_flush.elapsed() > Duration::from_secs(15) {
            self.flush_watch();
        }
        self.ctx.request_repaint_after(Duration::from_millis(400));
    }

    fn log_first_frame(&mut self) {
        if !stream::timing_enabled() {
            return;
        }
        let started = self.player.snapshot().started
            && self.player.embedded.has_rendered_frame();
        let Some(probe) = &self.load_probe else {
            return;
        };
        if probe.reported || !started {
            return;
        }
        let id = probe.id.clone();
        let total = probe.clicked_at.elapsed();
        if let Some(loaded_at) = probe.loaded_at {
            eprintln!(
                "[unlistd timing] click → load for {}: {:.2}s",
                id,
                loaded_at.duration_since(probe.clicked_at).as_secs_f64()
            );
        }
        eprintln!(
            "[unlistd timing] click → first frame for {}: {:.2}s",
            id,
            total.as_secs_f64()
        );
        if let Some(probe) = &mut self.load_probe {
            probe.reported = true;
        }
    }

    fn flush_watch(&mut self) {
        if !self.player.is_active() || self.watch_acc < 1.0 {
            return;
        }
        let Some(now) = self.player.now().cloned() else {
            return;
        };
        let seconds = self.watch_acc.floor() as i64;
        let snapshot = self.player.snapshot();
        let (position, duration) = watch_progress(
            self.is_live(&now.video_id),
            now.duration_hint,
            snapshot.position,
            snapshot.duration,
        );
        self.watch_acc = 0.0;
        self.last_flush = Instant::now();
        let _ = self.with_db(|conn| {
            db::record_watch(
                conn,
                &db::WatchUpdate {
                    video_id: &now.video_id,
                    title: &now.title,
                    channel_id: &now.channel_id,
                    channel_name: &now.channel_name,
                    duration,
                    position,
                    seconds,
                    new_view: false,
                },
            )
        });
        if matches!(self.route, Route::Stats) {
            self.stats = Load::Idle;
        }
    }

    fn handle(&mut self, message: Msg) {
        match message {
            Msg::Search(query, result) => {
                // An answer to a query the user has since replaced is dropped.
                if self.search_query == query {
                    self.search_next = result.as_ref().ok().and_then(|page| page.next.clone());
                    self.search = loaded(result.map(|mut page| {
                        // A page can repeat a video, as a shelf inside it
                        // does. Two cards for one video share their widget
                        // ids, so one right-click opened two save menus.
                        let mut seen = HashSet::new();
                        page.results.videos.retain(|card| seen.insert(card.id.clone()));
                        page.results
                    }));
                    // Debug aid for screenshots: open the first result so an
                    // embedded video can be inspected without a click.
                    if self.autoplay_first && !self.player.is_active() {
                        self.autoplay_first = false;
                        if let Some(card) = self
                            .search
                            .ready()
                            .and_then(|results| results.videos.first())
                            .cloned()
                        {
                            self.navigate(Route::Watch(card.id.clone()));
                            self.start_playback(&card);
                        }
                    }
                }
            }
            Msg::SearchMore(query, more) => {
                if self.search_query == query {
                    self.search_more_loading = false;
                    if let Load::Ready(results) = &mut self.search {
                        self.search_next = more.next;
                        // Pages can repeat an item.
                        for card in more.items {
                            if !results.videos.iter().any(|existing| existing.id == card.id) {
                                results.videos.push(card);
                            }
                        }
                    }
                }
            }
            Msg::Suggestions(query, (terms, channels)) => {
                if self.search_input.trim() == query {
                    self.suggest_terms = terms;
                    self.suggestions = channels;
                    // A reply can land after Enter; it must not reopen the panel
                    // on top of the results the submit just produced.
                    let dismissed = self.suggest_dismissed.as_deref() == Some(query.as_str());
                    self.suggest_visible = !dismissed
                        && (!self.suggest_terms.is_empty() || !self.suggestions.is_empty());
                    self.ctx.request_repaint();
                }
            }
            Msg::RemotePlaylist(request, result) => {
                if request == self.remote_playlist_request {
                    let podcast = result.as_ref().is_ok_and(|page| page.playlist.podcast.is_some());
                    if podcast {
                        self.remote_playlist_next = result.as_ref().ok().and_then(|page| page.next.clone());
                    } else {
                        self.remote_playlist_rest = result.as_ref().is_ok_and(|page| page.next.is_some());
                    }
                    self.remote_playlist = loaded(result.map(|page| page.playlist));
                    if let Load::Ready(playlist) = &mut self.remote_playlist {
                        newest_first_if_podcast(playlist);
                    }
                }
            }
            Msg::RemotePlaylistMore(request, result) => {
                if request != self.remote_playlist_request {
                    return;
                }
                let podcast = self.remote_playlist.ready().is_some_and(|playlist| playlist.podcast.is_some());
                if podcast {
                    self.remote_playlist_more_loading = false;
                    match result {
                        Ok(page) => {
                            self.remote_playlist_next = page.next;
                            if let Load::Ready(playlist) = &mut self.remote_playlist {
                                let known: HashSet<String> =
                                    playlist.videos.iter().map(|video| video.id.clone()).collect();
                                playlist.videos.extend(page.items.into_iter().filter(|video| !known.contains(&video.id)));
                                newest_first_if_podcast(playlist);
                            }
                        }
                        // The token stays, so Load more can ask again.
                        Err(error) => self.toast(format!("More episodes could not be loaded: {error}")),
                    }
                    return;
                }
                match result {
                    Ok(page) => {
                        self.remote_playlist_rest = page.next.is_some();
                        if let Load::Ready(playlist) = &mut self.remote_playlist {
                            playlist.videos.extend(page.items);
                        }
                    }
                    Err(_) => {
                        self.remote_playlist_rest = false;
                        self.toast("The rest of this playlist could not be loaded");
                    }
                }
            }
            Msg::Transcript(id, result) => {
                if let Ok((label, text)) = &result {
                    self.queue_transcript_index(&id, label, text);
                }
                self.transcripts.insert(id, match result {
                    Ok((label, text)) => Load::Ready(TranscriptView::new(label, text)),
                    Err(error) => Load::Failed(error),
                });
            }
            Msg::TranscriptIndexed(id, result) => {
                self.projects.indexing.remove(&id);
                self.projects.invalidate_details();
                if let Err(error) = result {
                    self.toast(error);
                }
            }
            Msg::Summary(id, result) => {
                if self.summary_for == id {
                    self.summary = loaded(result);
                    self.ctx.request_repaint();
                }
            }
            Msg::Sponsor(id, result) => {
                self.sponsor.insert(id, loaded(result));
            }
            Msg::Recommendations(terms) => {
                self.recommended = terms;
                self.recommended_pending = false;
                self.recommended_loaded = true;
                self.ctx.request_repaint();
            }
            Msg::AiTest(result) => self.ai_test = loaded(result),
            Msg::SyncOptions(clouds, binary, ok, remotes) => {
                self.sync_options_loading = false;
                self.sync_clouds = clouds;
                self.sync_rclone_binary = Some(binary);
                self.settings.rclone_ok = ok;
                if self.settings.sync_mode == "rclone" && self.settings.sync_rclone.trim().is_empty() {
                    if let [remote] = remotes.as_slice() {
                        self.settings.sync_rclone = format!("{remote}:UnlistD");
                    }
                }
                self.settings.rclone_remotes = remotes;
                self.refresh_sync_status();
            }
            Msg::PopOutAction(id, action) => {
                if self.picture() == crate::pip::Picture::PopOut
                    && self.player.now().is_some_and(|now| now.video_id == *id)
                {
                    self.act(action);
                }
            }
            Msg::GpuVendors(amd, nvidia) => self.gpu_vendors = Some((amd, nvidia)),
            Msg::AiAuthOpen(url) => self.ctx.open_url(egui::OpenUrl::new_tab(url)),
            Msg::AiAuthFinished(result) => {
                self.ai_auth_busy = false;
                match result {
                    Ok(key) => {
                        let _ = self.with_db(|conn| crate::summary_auth::save_openrouter_key(conn, Some(&key)));
                        self.openrouter_session_key = Some(key);
                        if self.settings.ai_provider == crate::summary::Provider::OpenRouter {
                            self.settings.ai_key.clear();
                        }
                        self.toast("OpenRouter connected");
                    }
                    Err(error) => self.toast(error),
                }
            }
            Msg::ChatDelta(id, conversation, text) => {
                if self.chat_waiting.get(&id) == Some(&conversation) {
                    self.chat_partial.entry(id).or_default().push_str(&text);
                }
            }
            Msg::ChatReply(id, conversation, owner, result) => {
                if self.chat_waiting.get(&id) == Some(&conversation) {
                    self.chat_waiting.remove(&id);
                    self.chat_tasks.remove(&id);
                    self.chat_partial.remove(&id);
                    let answer = result.map(|text| db::ChatMessage {
                        provider: owner,
                        role: "assistant".into(),
                        content: text,
                    });
                    if let Ok(turn) = &answer {
                        let _ = self.with_db(|conn| db::add_chat_message(conn, &id, turn));
                    }
                    if let Err(error) = &answer {
                        self.chat_failed.insert(id.clone(), error.clone());
                    }
                    if self.chat_for == id {
                        match answer {
                            Ok(turn) => {
                                self.chat.push(turn);
                                self.chat_error = None;
                            }
                            Err(err) => self.chat_error = Some(err),
                        }
                    }
                }
            }
            Msg::ChatGptAuthFinished(result) => {
                self.ai_auth_busy = false;
                match result {
                    Ok(session) => {
                        let session = kept_chatgpt(&self.tx, &self.ctx, session);
                        let saved = session.saved();
                        let _ = self.with_db(|conn| crate::summary_auth::save_chatgpt(conn, saved.as_ref()));
                        self.chatgpt_session = Some(session);
                        self.set_prefer_chatgpt(true);
                        if self.settings.ai_provider == crate::summary::Provider::OpenAi {
                            self.settings.ai_key.clear();
                            self.chatgpt_model.clear();
                            self.ai_models = None;
                        }
                        self.toast("ChatGPT connected");
                    }
                    Err(error) => self.toast(error),
                }
            }
            Msg::ChatGptRevoked(result) => {
                if let Err(error) = result {
                    self.toast(error);
                }
            }
            // Only for the sign-in in place: one disconnected or replaced
            // since must not come back at the next launch.
            Msg::ChatGptKept(id, kept) => {
                if self.chatgpt_session.as_ref().is_some_and(|session| session.id() == id) {
                    let _ = self.with_db(|conn| crate::summary_auth::save_chatgpt(conn, kept.as_ref()));
                    if kept.is_none() {
                        self.chatgpt_session = None;
                        self.ai_models = None;
                        self.toast("OpenAI no longer accepts the ChatGPT sign-in. Sign in again in Settings.");
                    }
                }
            }
            Msg::AiModels(request, result) => {
                if let Some(catalog) = self.ai_models.as_mut().filter(|catalog| catalog.request == request) {
                    if catalog.provider == crate::summary::Provider::OpenRouter {
                        if let Ok(models) = &result {
                            self.router_model_efforts = models.iter()
                                .map(|model| (model.id.clone(), model.reasoning_efforts.clone())).collect();
                            if let Ok(raw) = serde_json::to_string(&self.router_model_efforts) {
                                if let Ok(conn) = self.db.lock() {
                                    let _ = db::set_setting(&conn, "ai_router_model_efforts", &raw);
                                }
                            }
                        }
                    }
                    catalog.models = loaded(result);
                }
            }
            Msg::Stream(id, height, result) => {
                let waiting = self
                    .pending_play
                    .as_ref()
                    .map(|pending| pending.card.id == id && pending.height == height)
                    .unwrap_or(false)
                    // The player still waits for this video: one stopped or
                    // replaced since must not start playing again unseen.
                    && self.player.now().is_some_and(|now| now.video_id == id);
                match result {
                    Ok(stream) => {
                        self.streams.store(&id, height, stream.clone());
                        if waiting {
                            if let Some(pending) = self.pending_play.take() {
                                // A seek made while the new addresses were
                                // fetched is kept; without one, the video
                                // goes on from where it has played to.
                                let snapshot = self.player.snapshot();
                                // A reopened video goes on paused or playing
                                // as it is now: a pause or a play while its
                                // stream was found again counts.
                                let paused = pending.reopen && snapshot.paused;
                                let start_at = arrival_start(&pending, self.player.last_seek, snapshot);
                                self.load_stream(&pending.card.id, &stream, start_at);
                                if paused {
                                    self.player.set_paused(true);
                                }
                            }
                        }
                    }
                    Err(stream::NoStream::Upcoming) => {
                        self.streams.release(&id, height);
                        if self.detail_id == id {
                            self.detail_upcoming = true;
                        }
                        self.stop_unstarted(&id);
                    }
                    Err(stream::NoStream::BotCheck) => {
                        self.streams.release(&id, height);
                        self.bot_check_until = Some(Instant::now() + BOT_CHECK_PAUSE);
                        if waiting {
                            // The user opened this video: ask once more, as
                            // them. That lookup never answers with the bot
                            // check, so this cannot go round again.
                            match self.session_copy() {
                                Some(cookies) => {
                                    self.streams.claim(&id, height);
                                    self.resolve_signed(&id, height, cookies);
                                }
                                None => {
                                    self.pending_play = None;
                                    self.player.stop();
                                    self.attempted = None;
                                    let signed_in = self.youtube.session_state() == SessionState::SignedIn;
                                    self.toast(bot_check_message(signed_in));
                                }
                            }
                        }
                    }
                    Err(stream::NoStream::Failed(err)) => {
                        self.streams.release(&id, height);
                        if waiting {
                            self.pending_play = None;
                            self.player.stop();
                            self.attempted = None;
                            self.toast(err);
                        }
                    }
                }
            }
            Msg::FeedBatch(answers) => {
                let mut avatars = false;
                let now = db::now_ms();
                for (id, answer) in &answers {
                    self.feed_failed += usize::from(answer.is_err());
                    let _ = self.with_db(|conn| store_channel_feed(conn, id, answer, now));
                    // The Videos tab brought the channel's avatar along.
                    let avatar = answer.as_ref().map(|feed| feed.avatar.as_str()).unwrap_or_default();
                    let missing = self
                        .subs
                        .iter()
                        .any(|sub| sub.channel_id == *id && sub.channel_avatar.is_empty());
                    if missing && !avatar.is_empty() {
                        let _ = self.with_db(|conn| db::set_subscription_avatar(conn, id, avatar));
                        avatars = true;
                    }
                    // A channel that is only in a tab has no other way to get one.
                    if !avatar.is_empty() {
                        let _ = self.with_db(|conn| db::set_feed_tab_channel_avatar(conn, id, avatar));
                    }
                }
                if avatars {
                    self.refresh_subs();
                }
                self.read_feed();
            }
            Msg::FeedDone(blocked) => {
                self.feed_refreshing = false;
                self.feed_note = feed_note(self.feed_asked, self.feed_failed, blocked);
                if blocked {
                    self.start_feed_cooldown();
                }
                if std::mem::take(&mut self.feed_again) {
                    self.refresh_feed(FeedRefresh::Missing);
                }
                self.backfill_avatars();
                // The episodes refresh waited for this one to end.
                if std::mem::take(&mut self.podcast_again) {
                    self.refresh_podcasts(PodcastRefresh::Missing);
                } else if self.route == Route::Podcasts {
                    self.refresh_podcasts(PodcastRefresh::Stale);
                }
            }
            Msg::PodcastSearch(request, result) => {
                let search = &mut self.podcast_search;
                if request != search.request {
                    return;
                }
                search.loading = false;
                match result {
                    Ok(page) => {
                        search.results = page.items;
                        search.next = page.next;
                    }
                    Err(error) => search.failed = Some(error),
                }
            }
            Msg::PodcastSearchMore(request, result) => {
                let search = &mut self.podcast_search;
                if request != search.request {
                    return;
                }
                search.more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<String> = search.results.iter().map(|card| card.id.clone()).collect();
                        search.results.extend(page.items.into_iter().filter(|card| !known.contains(&card.id)));
                        search.next = page.next;
                    }
                    // The token stays, so Load more asks again.
                    Err(error) => search.failed = Some(error),
                }
            }
            Msg::PodcastBatch(answers) => {
                let now = db::now_ms();
                for (id, answer) in &answers {
                    self.podcast_failed += usize::from(answer.is_err());
                    let _ = self.with_db(|conn| store_podcast_feed(conn, id, answer, now));
                }
                self.read_podcast_feed();
            }
            Msg::PodcastDone(blocked) => {
                self.podcast_refreshing = false;
                self.podcast_note = podcast_note(self.podcast_asked, self.podcast_failed, blocked);
                if blocked {
                    self.start_feed_cooldown();
                }
                if std::mem::take(&mut self.podcast_again) {
                    self.refresh_podcasts(PodcastRefresh::Missing);
                }
                // The subscriptions refresh waited for this one to end.
                if std::mem::take(&mut self.feed_again) {
                    self.refresh_feed(FeedRefresh::Missing);
                } else if self.route == Route::Subscriptions {
                    self.refresh_feed(FeedRefresh::Stale);
                }
            }
            Msg::ChannelMore(id, more) => {
                self.channel_more_loading = false;
                // A page that arrives after the user left must not leak into
                // another channel's list, and pages can repeat an item.
                let still_open = matches!(&self.route, Route::Channel(open) if open == &id);
                if id == self.channel_id && still_open {
                    self.channel_next = more.next;
                    for card in more.items {
                        if !self
                            .channel_videos
                            .iter()
                            .any(|existing| existing.id == card.id)
                        {
                            self.channel_videos.push(card);
                        }
                    }
                }
            }
            Msg::ChannelPodcasts(id, result) => {
                if self.channel_id == id {
                    self.channel_podcasts = loaded(result);
                }
            }
            Msg::Channel(id, result) => {
                if self.route == Route::Channel(id.clone()) {
                    if let Ok(page) = &result {
                        self.channel_next = page.next.clone();
                    }
                    let result = result.map(|page| page.channel);
                    if let Ok(channel) = &result {
                        if self.channel_videos.is_empty() {
                            self.channel_videos = channel.videos.clone();
                        }
                        if !channel.avatar.is_empty() {
                            let _ = self.with_db(|conn| {
                                db::set_feed_tab_channel_avatar(conn, &channel.id, &channel.avatar)
                            });
                        }
                        if !channel.avatar.is_empty()
                            && self
                                .with_db(|conn| db::is_subscribed(conn, &channel.id))
                                .unwrap_or(false)
                        {
                            let _ = self.with_db(|conn| {
                                db::set_subscription_avatar(conn, &channel.id, &channel.avatar)
                            });
                            self.refresh_subs();
                        }
                    }
                    self.channel = loaded(result);
                }
            }
            Msg::DetailFetched(id, result) => {
                match &result {
                    Ok(watch) => self.details.store(&id, (**watch).clone(), Instant::now()),
                    Err(_) => self.details.release(&id),
                }
                // A hover's page is only kept. The page of the video being
                // opened is shown, whichever of the two asked for it.
                if self.detail_id == id && matches!(self.description, Load::Loading) {
                    self.handle(Msg::Detail(id, self.detail_request, result));
                }
            }
            Msg::Detail(id, request, result) => {
                if !self.expects_detail(&id, request) {
                    return;
                }
                self.detail_chapters.clear();
                self.detail_upcoming = false;
                if let Ok(watch) = result {
                    let Watch { mut detail, chapters, comments, upcoming } = *watch;
                    self.detail_upcoming = upcoming;
                    if let Some(previous) = self.find_card(&id) {
                        if detail.card.channel_avatar.is_empty() {
                            detail.card.channel_avatar = previous.channel_avatar;
                        }
                        // The watch page does not say how long the video is;
                        // the card it was opened from does.
                        if detail.card.duration == 0 {
                            detail.card.duration = previous.duration;
                        }
                    }
                    self.detail_chapters = chapters;
                    self.start_comments(&id, comments);
                    let card = detail.card.clone();
                    let has_description = !detail.description.trim().is_empty();
                    if has_description {
                        self.description = Load::Ready(detail.description.clone());
                    }
                    self.detail = Load::Ready(detail);
                    if upcoming {
                        self.stop_unstarted(&id);
                    } else {
                        // The watch page knows a live stream that a card from
                        // the library was started as an ordinary video.
                        if card.live && self.player.now().is_some_and(|now| now.video_id == id) {
                            self.live_id = Some(id.clone());
                        }
                        self.maybe_start(&card);
                    }
                    if has_description {
                        return;
                    }
                }
                self.spawn(async move {
                    let started = Instant::now();
                    let result = stream::video_metadata(&id).await
                        .and_then(|value| unlistd_youtube::text::ytdlp_detail(&value, &id));
                    if stream::timing_enabled() && result.is_ok() {
                        eprintln!("yt-dlp metadata recovered for {id} in {:?}", started.elapsed());
                    }
                    Msg::Description(id, request, result.map(Box::new))
                });
            }
            Msg::Comments(id, parent, token, result) => {
                // The user has moved on to another video.
                if id != self.comments_for {
                    return;
                }
                let Some(result) = result.transpose() else {
                    self.comments = None;
                    return;
                };
                let list = match &parent {
                    None => self.comments.as_mut(),
                    Some(comment) => self.replies.get_mut(comment),
                };
                if let Some(list) = list {
                    list.receive(&token, result);
                }
            }
            Msg::Description(id, request, result) => {
                if !self.expects_detail(&id, request) {
                    return;
                }
                match result {
                    Ok(mut fallback) => {
                        self.description = Load::Ready(std::mem::take(&mut fallback.description));
                        if self.detail.ready().is_none() {
                            if let Some(card) = self.find_card(&id) {
                                // The listing may have the avatar and published text yt-dlp lacks.
                                fallback.card.channel_avatar = card.channel_avatar;
                                if !card.channel_id.is_empty() {
                                    fallback.card.channel_id = card.channel_id;
                                }
                                if !card.channel_name.is_empty() {
                                    fallback.card.channel_name = card.channel_name;
                                }
                                if !card.published.is_empty() {
                                    fallback.card.published = card.published;
                                    fallback.card.published_unix = card.published_unix;
                                }
                            }
                            // This is metadata only; do not start or restart the player.
                            self.detail = Load::Ready(*fallback);
                        }
                    }
                    Err(err) => {
                        if self.detail.ready().is_none() {
                            self.detail = Load::Failed("Video details couldn’t be loaded.".into());
                        }
                        self.description = Load::Failed(err);
                    }
                }
            }
            Msg::SubAvatar(id, avatar) => {
                if let Some(url) = avatar.filter(|url| !url.is_empty()) {
                    let _ = self.with_db(|conn| {
                        db::set_subscription_avatar(conn, &id, &url)
                    });
                    self.refresh_subs();
                }
                self.avatar_requests.insert(id);
            }
            Msg::AvatarsDone(blocked) => {
                self.avatar_backfill = false;
                if blocked {
                    self.start_feed_cooldown();
                }
            }
            Msg::Sync(result) => {
                self.sync_busy = false;
                match result {
                    Ok(_) => self.reload_library(),
                    Err(err) => self.toast(err),
                }
                self.refresh_sync_status();
            }
            Msg::Download(id, downloads::Event::Progress(progress)) => {
                if let Some(running) = self.running.get_mut(&id) {
                    running.progress = Some(progress);
                }
            }
            Msg::Download(id, downloads::Event::Finished(outcome)) => {
                self.running.remove(&id);
                let title = self
                    .downloads
                    .iter()
                    .find(|row| row.id == id)
                    .map(|row| row.title.clone())
                    .unwrap_or_default();
                match outcome {
                    downloads::Outcome::Done(file) => {
                        self.set_download_state(id, DownloadState::Done, &file.to_string_lossy(), "");
                        self.toast(format!("Downloaded {title}"));
                    }
                    downloads::Outcome::Uploaded(file) => {
                        self.set_download_state(id, DownloadState::Done, &file.to_string_lossy(), "");
                        self.toast(format!("Saved {title} to cloud storage"));
                    }
                    downloads::Outcome::UploadFailed(file, error) => {
                        self.set_download_state(id, DownloadState::Done, &file.to_string_lossy(), &error);
                        self.toast(format!("Saved locally. {error}"));
                    }
                    downloads::Outcome::Failed(error) => {
                        self.set_download_state(id, DownloadState::Failed, "", &error);
                        self.toast(format!("Download failed: {title}"));
                    }
                    downloads::Outcome::Cancelled => {
                        self.set_download_state(id, DownloadState::Cancelled, "", "");
                    }
                }
                // A slot is free.
                self.pump_downloads();
            }
            Msg::DownloadFolder(folder) => {
                self.folder_picking = false;
                // A dialog closed without a folder leaves everything as it was.
                if let Some(folder) = folder {
                    let _ = self.with_db(|conn| {
                        db::set_setting(conn, "download_folder", &folder.to_string_lossy())
                    });
                    self.download_folder = folder;
                    self.reload_downloads();
                }
            }
            Msg::SignedIn(attempt, verified) => {
                // Cancelled or left since: the answer is dropped, so nothing
                // is stored and nothing is imported.
                if !sign_in_awaits(self.sign_in.as_ref(), attempt) {
                    return;
                }
                let result = verified.and_then(|verified| {
                    let folder = self.session_folder.clone()?;
                    self.youtube.adopt_sign_in(verified, &folder)
                });
                self.account = self.youtube.session_state();
                let stop = if result.is_ok() { "signed in" } else { "YouTube did not take the sign-in" };
                let signed_in = result.is_ok();
                self.account_note = Some(result.map(|()| "Signed in to YouTube.".to_string()));
                self.close_sign_in(stop);
                self.leave_sign_in_page();
                if signed_in {
                    self.start_account_import();
                }
            }
            Msg::AccountImportStep(step) => self.account_import = Some(step),
            Msg::AccountImported(report) => {
                self.account_import = None;
                // An expired sign-in moved the session to Expired; the card says so.
                self.account = self.youtube.session_state();
                let line = account_import::summary(&report);
                let now = db::now_ms();
                let _ = self.with_db(|conn| {
                    if report.succeeded() {
                        let _ = db::set_setting(conn, account_import::LAST_SUCCESS_KEY, &now.to_string());
                    }
                    db::set_setting(conn, account_import::LAST_RESULT_KEY, &format!("{now}\t{line}"))
                });
                self.account_import_last = Some((now, line.clone()));
                self.toast(line);
                self.refresh_subs();
                self.read_feed();
                self.refresh_feed(FeedRefresh::Missing);
                self.backfill_avatars();
                self.history = Load::Idle;
                self.saved = Load::Idle;
                self.reload_saved_ids();
                self.playlists = Load::Idle;
                self.playlist_items = Load::Idle;
                self.ensure_loaded();
            }
            Msg::SignInProfileRemoved(result) => {
                self.sign_in_profile_removing = false;
                match result {
                    Ok(()) => sign_in_timing("closed, profile removed"),
                    Err(why) => {
                        sign_in_timing("closed, profile NOT removed");
                        self.account_note = Some(Err(why));
                    }
                }
            }
            Msg::Library(job, outcome) => {
                self.library_busy = false;
                // A dialog closed without a file leaves everything as it was.
                if let Some(outcome) = outcome {
                    if outcome.is_ok() {
                        match job {
                            LibraryJob::Takeout => {
                                self.refresh_subs();
                                self.read_feed();
                                self.refresh_feed(FeedRefresh::Missing);
                                self.backfill_avatars();
                            }
                            LibraryJob::Import => self.reload_library(),
                            LibraryJob::Export => {}
                        }
                    }
                    let (Ok(line) | Err(line)) = &outcome;
                    self.toast(line.clone());
                    self.library_note = Some(outcome);
                }
            }
            Msg::UpdateCheck(result) => {
                self.update = match result {
                    Ok(update::Found::Newer(release)) => {
                        self.toast(format!("UnlistD {} is available", release.version));
                        UpdateState::Available(release)
                    }
                    Ok(update::Found::Current) => UpdateState::Current,
                    Ok(update::Found::Unpublished) => UpdateState::Unpublished,
                    // Offline, rate limited, or the repo moved: say nothing and
                    // try again on a later launch.
                    Err(_) => UpdateState::Idle,
                };
            }
            Msg::UpdateInstalled(release, result) => match result {
                Ok(()) => {
                    self.update = UpdateState::Ready;
                    if cfg!(windows) {
                        // The helper has already confirmed that it is running,
                        // and is waiting for this process to release the exe and
                        // DLLs before it replaces the folder and starts the new
                        // build. Try to flush first, then go.
                        self.flush_watch();
                        self.stop_downloads();
                        self.player.quit();
                        self.preview.quit();
                        std::process::exit(0);
                    } else {
                        // The bundle on disk is already the new build; re-exec
                        // into it. The downloads would outlive this process.
                        self.stop_downloads();
                        if let Err(err) = update::restart() {
                            self.update = UpdateState::Failed {
                                err,
                                retry: Some(release),
                            };
                        }
                    }
                }
                // The release is kept, so the button offers the same update
                // again instead of making the user re-check for it.
                Err(err) => {
                    self.update = UpdateState::Failed {
                        err,
                        retry: Some(release),
                    }
                }
            },
            Msg::UpdateDownloaded(release, result) => match result {
                Ok(path) => self.update = UpdateState::Downloaded(path),
                // Same as a failed install: the release stays, so a download
                // that broke halfway can be tried again in one click.
                Err(err) => {
                    self.update = UpdateState::Failed {
                        err,
                        retry: Some(release),
                    }
                }
            },
        }
    }

    // ------------------------------------------------------------------ chrome

    fn top_bar(&mut self, ctx: &egui::Context) {
        // Hidden: the panel is not added at all, so the page gets the space
        // back instead of leaving an empty strip behind.
        let reveal = self.topbar_reveal;
        if reveal <= 0.01 {
            self.search_focused = false;
            return;
        }
        let center = ctx.screen_rect().center().x;
        // On Windows the caption buttons own this corner, so the rest of the
        // bar's right-hand controls keep clear of them.
        let reserved = if cfg!(windows) {
            t::WINDOW_BUTTONS_WIDTH
        } else {
            0.0
        };
        egui::TopBottomPanel::top("top")
            .exact_height(t::TOP_BAR_HEIGHT * reveal)
            .frame(
                egui::Frame::NONE.fill(t::bg()).inner_margin(Margin::symmetric(
                    20,
                    // Shrink the padding with the bar, so the collapsing
                    // panel never has more margin than height.
                    (10.0 * reveal).round() as i8,
                )),
            )
            .show(ctx, |ui| {
                ui.set_opacity(reveal);
                // Freeze the chrome bounds before the search row can expand the UI.
                let bar = ui.max_rect();
                let caption_left = bar.right() - reserved;
                let toggle_right = caption_left - if cfg!(windows) { 8.0 } else { 0.0 };
                let toggle_left = toggle_right - 28.0;
                let mut group_min = bar.left();
                if cfg!(target_os = "macos") && self.sidebar_reveal < 0.01 && !self.sidebar_visible {
                    group_min += 64.0;
                }
                let group_limit = toggle_left - 8.0;
                let navigation_width = 28.0 + 8.0 + 8.0 + 28.0;
                let field_width = (group_limit - group_min - navigation_width).clamp(0.0, 430.0);
                let group_width = navigation_width + field_width;
                let group_left = (center - group_width / 2.0)
                    .min(group_limit - group_width)
                    .max(group_min);
                let group_right = if field_width >= 40.0 {
                    group_left + group_width
                } else {
                    group_min
                };
                ui.horizontal_centered(|ui| {
                    if field_width < 40.0 {
                        self.search_rect = None;
                        self.search_focused = false;
                        return;
                    }
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space((group_left - ui.cursor().min.x).max(0.0));

                    let can_go_back = !self.stack.is_empty();
                    // Painted chevron, not a "←" glyph: Inter's Latin subset
                    // has no arrow characters, so the button rendered as an
                    // empty box.
                    let (back_rect, back) =
                        ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let back = if can_go_back {
                        back.on_hover_cursor(egui::CursorIcon::PointingHand)
                    } else {
                        back
                    };
                    t::paint_chrome_button(ui, back_rect, &back, can_go_back, |painter, rect, color| {
                        t::paint_icon(painter, rect, &t::Icon::Back, color);
                    });
                    if can_go_back && back.clicked() {
                        self.back();
                    }
                    ui.add_space(8.0);
                    let field = egui::TextEdit::singleline(&mut self.search_input)
                        .hint_text("Search videos or channels")
                        // The margin adds 20px to the visible box.
                        .desired_width(field_width - 20.0)
                        .margin(t::FIELD_MARGIN);
                    let response = ui.add(field);
                    if focus_aid("search") {
                        response.request_focus();
                    }
                    select_aid(ui.ctx(), &response, "search", &self.search_input);
                    self.search_rect = Some(response.rect);
                    self.search_focused = response.has_focus();
                    if response.changed() {
                        // Editing again re-arms the dropdown for this query.
                        self.suggest_dismissed = None;
                    }
                    if response.gained_focus() {
                        self.suggest_dismissed = None;
                        self.load_recommendations();
                        self.suggest_visible =
                            !self.recent.is_empty() || !self.recommended.is_empty();
                    }
                    // egui's single-line TextEdit surrenders focus when Enter is
                    // pressed, so both branches are required to catch a submit.
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if enter && (response.lost_focus() || response.has_focus()) {
                        let query = self.search_input.trim().to_string();
                        if !query.is_empty() {
                            self.suggest_visible = false;
                            self.suggestions.clear();
                            self.suggest_terms.clear();
                            self.record_search(&query);
                            self.suggest_dismissed = Some(query.clone());
                            self.navigate(Route::Search(query));
                            response.surrender_focus();
                        }
                    }

                    ui.add_space(8.0);
                    let can_go_forward = !self.forward_stack.is_empty();
                    let (forward_rect, forward_button) =
                        ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let forward_button = if can_go_forward {
                        forward_button.on_hover_cursor(egui::CursorIcon::PointingHand)
                    } else {
                        forward_button
                    };
                    t::paint_chrome_button(ui, forward_rect, &forward_button, can_go_forward, |painter, rect, color| {
                        t::paint_icon(painter, rect, &t::Icon::Forward, color);
                    });
                    if can_go_forward && forward_button.clicked() {
                        self.forward();
                    }
                });

                // Update notice beside the toggle: clear of the centred group
                // and of the drag zone below it.
                let mut right_controls_left = toggle_left;
                if let Some(release) = self.update.installable().cloned().filter(|_| {
                    toggle_left - 104.0 >= group_right + t::SPACE_2
                }) {
                    let pill = Rect::from_min_size(
                        egui::pos2(
                            toggle_left - 104.0,
                            bar.center().y - 13.0,
                        ),
                        Vec2::new(96.0, 26.0),
                    );
                    right_controls_left = pill.left();
                    let response = ui
                        .interact(pill, ui.id().with("update-pill"), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    t::paint_row_fill(ui.painter(), pill, &response, true);
                    ui.painter().text(
                        pill.center(),
                        Align2::CENTER_CENTER,
                        "Update",
                        t::medium(12.0),
                        t::accent_soft(),
                    );
                    if response.clicked() {
                        self.open_settings(SettingsLink::Update);
                    }
                    response.hint(format!("Update to UnlistD {}", release.version));
                }

                // The update pill owns this corner when there is one, so the
                // sync chip only draws when it cannot collide with it.
                if self.update.installable().is_none() {
                    let chip = Rect::from_min_size(
                        egui::pos2(
                            toggle_left - 126.0,
                            bar.center().y - 13.0,
                        ),
                        Vec2::new(118.0, 26.0),
                    );
                    // In a narrow window it would sit on the search field.
                    if chip.left() >= group_right + t::SPACE_2 {
                        right_controls_left = chip.left();
                        self.sync_chip(ui, chip);
                    }
                }

                // Keep the toggle out of the centered navigation: reveal it
                // only when the pointer enters the top-right corner zone.
                let toggle_rect = Rect::from_min_size(
                    egui::pos2(
                        toggle_left,
                        bar.center().y - 14.0,
                    ),
                    Vec2::splat(28.0),
                );
                let hover_zone = Rect::from_min_max(
                    egui::pos2(toggle_rect.left() - 24.0, toggle_rect.top() - 8.0),
                    egui::pos2(ctx.screen_rect().right(), toggle_rect.bottom() + 8.0),
                );
                let near_toggle = ctx
                    .pointer_hover_pos()
                    .is_some_and(|pos| hover_zone.contains(pos));
                // Also show it while the drawer is out, so pinning is
                // discoverable instead of hidden in a corner hotspot.
                if near_toggle || (self.sidebar_hover && self.sidebar_reveal > 0.2) {
                    let toggle = ui
                        .interact(
                            toggle_rect,
                            ui.id().with("sidebar-toggle"),
                            Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    t::paint_chrome_button(ui, toggle_rect, &toggle, true, |painter, rect, color| {
                        t::paint_icon(painter, rect, &t::Icon::Sidebar, color);
                    });
                    if toggle.clicked() {
                        self.sidebar_visible = !self.sidebar_visible;
                        let visible = self.sidebar_visible;
                        let _ = self.with_db(|conn| {
                            db::set_setting(
                                conn,
                                "sidebar_visible",
                                if visible { "1" } else { "0" },
                            )
                        });
                        // Land in one step. The docked panel's animated width
                        // resizes the central panel every frame, so every card
                        // and line of text re-wraps for the length of the slide
                        // — on a real library that reads as a stagger, however
                        // smooth the frame times are. The hover drawer avoids
                        // the same trap by never resizing the centre (see
                        // `hover_drawer`); a pinned panel cannot, so it settles
                        // instantly instead. One reflow at the click beats
                        // fifteen re-wraps during the motion.
                        self.settle_sidebar();
                    }
                    toggle.hint(if self.sidebar_hover {
                        if self.sidebar_visible {
                            "Unpin sidebar"
                        } else {
                            "Pin sidebar open"
                        }
                    } else if self.sidebar_visible {
                        "Hide sidebar"
                    } else {
                        "Show sidebar"
                    });
                }

                // Windows has no native frame left to host the caption
                // buttons, so the bar draws them. Like the macOS traffic
                // lights they stay hidden until the pointer comes near.
                if cfg!(windows) {
                    self.caption_buttons(ui, ctx, bar);
                }

                // The native titlebar is hidden, so empty top-bar space moves
                // the window explicitly. Restrict the drag zones to the left
                // and right of the centered controls so the search field and
                // navigation never have a click stolen by the drag surface.
                let drag_left = group_min;
                let right_start = (group_right + 8.0).max(bar.left());
                let right_end = (right_controls_left - 8.0).max(right_start);
                let zones = [
                    (
                        "window-drag-left",
                        Rect::from_min_max(
                            egui::pos2(drag_left, bar.top()),
                            egui::pos2((group_left - 8.0).max(drag_left), bar.bottom()),
                        ),
                    ),
                    (
                        "window-drag-right",
                        Rect::from_min_max(
                            egui::pos2(right_start, bar.top()),
                            egui::pos2(right_end, bar.bottom()),
                        ),
                    ),
                ];
                for (id, zone) in zones {
                    if zone.width() <= 0.0 {
                        continue;
                    }
                    let drag = ui.interact(zone, ui.id().with(id), Sense::click_and_drag());
                    if drag.drag_started_by(egui::PointerButton::Primary) {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    // The undecorated Windows window has no titlebar to
                    // double-click, so the drag surface does it instead.
                    #[cfg(windows)]
                    if drag.double_clicked() {
                        let maximized =
                            ui.ctx().input(|input| input.viewport().maximized.unwrap_or(false));
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                    }
                }
            });
    }

    /// Pinning shows the bar at once, as turning sidebar hover off snaps the
    /// sidebar; unpinning lets it slide away on its own once the pointer leaves.
    fn set_top_bar_pinned(&mut self, pinned: bool) {
        self.top_bar_pinned = pinned;
        if pinned {
            self.topbar_reveal = 1.0;
            self.topbar_from = 1.0;
            self.topbar_to = 1.0;
        }
    }

    /// The top bar is chrome, not content: unless pinned, the whole thing
    /// stays away until the pointer comes near the top of the window.
    fn animate_top_bar(&mut self, ctx: &egui::Context) {
        let target = top_bar_target(
            self.top_bar_pinned,
            self.topbar_reveal,
            ctx.pointer_hover_pos(),
            ctx.screen_rect(),
            self.search_focused || self.suggest_visible,
        );
        if target != self.topbar_to {
            self.topbar_from = self.topbar_reveal;
            self.topbar_to = target;
            self.topbar_started = Instant::now();
        }
        let duration =
            travel_duration(CHROME_DURATION * self.anim_scale(), self.topbar_from, target);
        let progress = (self.topbar_started.elapsed().as_secs_f32() / duration).clamp(0.0, 1.0);
        self.topbar_reveal =
            self.topbar_from + (self.topbar_to - self.topbar_from) * t::ease_drawer(progress);
        if progress < 1.0 {
            ctx.request_repaint();
        }
    }

    /// Minimize, maximize/restore and close for the undecorated Windows window.
    /// They appear only over the top-right corner, so they stay out of the way
    /// exactly like the macOS traffic lights, unless the top bar is pinned.
    fn caption_buttons(&self, ui: &mut Ui, ctx: &egui::Context, bar: Rect) {
        let near = self.top_bar_pinned || ctx.pointer_hover_pos().is_some_and(|pos| {
            let screen = ctx.screen_rect();
            pos.x >= screen.right() - t::WINDOW_BUTTONS_WIDTH - CAPTION_HOT_PAD
                && pos.y <= screen.top() + t::TOP_BAR_HEIGHT + CHROME_HOT_MARGIN
        });
        if !near {
            return;
        }

        let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
        let glyphs = [
            t::WindowGlyph::Minimize,
            if maximized {
                t::WindowGlyph::Restore
            } else {
                t::WindowGlyph::Maximize
            },
            t::WindowGlyph::Close,
        ];
        for (index, glyph) in glyphs.into_iter().enumerate() {
            let left =
                bar.right() - t::WINDOW_BUTTONS_WIDTH + index as f32 * t::WINDOW_BUTTON_WIDTH;
            let rect = Rect::from_min_size(
                egui::pos2(left, bar.top()),
                Vec2::new(t::WINDOW_BUTTON_WIDTH, bar.height()),
            );
            let close = matches!(glyph, t::WindowGlyph::Close);
            let response = ui
                .interact(rect, ui.id().with(("caption", index)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let held = response.is_pointer_button_down_on();
            let plate = rect.shrink2(Vec2::new(1.0, 3.0));
            if close && (response.hovered() || held) {
                let fill = if held { t::DANGER_FILL.gamma_multiply(0.85) } else { t::DANGER_FILL };
                ui.painter().rect_filled(plate, CornerRadius::same(t::RADIUS), fill);
            } else {
                t::paint_row_fill(ui.painter(), plate, &response, false);
            }
            let glyph_color = if close && (response.hovered() || held) {
                t::ON_MEDIA
            } else if response.hovered() || held {
                t::text()
            } else {
                t::dim()
            };
            t::paint_window_glyph(
                ui.painter(),
                Rect::from_center_size(rect.center(), Vec2::splat(if held { 11.0 } else { 12.0 })),
                glyph,
                glyph_color,
            );
            if response.clicked() {
                match index {
                    0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized)),
                    _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                }
            }
        }
    }

    /// An undecorated Windows window loses the native resize border with the
    /// frame, so the app hit-tests the edges and hands the drag back to the OS.
    fn resize_edges(ctx: &egui::Context) {
        if !cfg!(windows) {
            return;
        }
        use egui::viewport::ResizeDirection;

        let screen = ctx.screen_rect();
        let edge = 6.0_f32.min(screen.height() * 0.25);
        let corner = 16.0_f32.min(screen.width() * 0.25);
        let (left, top, right, bottom) =
            (screen.left(), screen.top(), screen.right(), screen.bottom());
        let zones = [
            (
                ResizeDirection::NorthWest,
                Rect::from_min_max(screen.left_top(), egui::pos2(left + corner, top + corner)),
                egui::CursorIcon::ResizeNwSe,
            ),
            (
                ResizeDirection::North,
                Rect::from_min_max(
                    egui::pos2(left + corner, top),
                    egui::pos2(right - corner, top + edge),
                ),
                egui::CursorIcon::ResizeVertical,
            ),
            (
                ResizeDirection::NorthEast,
                Rect::from_min_max(
                    egui::pos2(right - corner, top),
                    egui::pos2(right, top + corner),
                ),
                egui::CursorIcon::ResizeNeSw,
            ),
            (
                ResizeDirection::West,
                Rect::from_min_max(
                    egui::pos2(left, top + corner),
                    egui::pos2(left + edge, bottom - corner),
                ),
                egui::CursorIcon::ResizeHorizontal,
            ),
            (
                ResizeDirection::East,
                Rect::from_min_max(
                    egui::pos2(right - edge, top + corner),
                    egui::pos2(right, bottom - corner),
                ),
                egui::CursorIcon::ResizeHorizontal,
            ),
            (
                ResizeDirection::SouthWest,
                Rect::from_min_max(
                    egui::pos2(left, bottom - corner),
                    egui::pos2(left + corner, bottom),
                ),
                egui::CursorIcon::ResizeNeSw,
            ),
            (
                ResizeDirection::South,
                Rect::from_min_max(
                    egui::pos2(left + corner, bottom - edge),
                    egui::pos2(right - corner, bottom),
                ),
                egui::CursorIcon::ResizeVertical,
            ),
            (
                ResizeDirection::SouthEast,
                Rect::from_min_max(
                    egui::pos2(right - corner, bottom - corner),
                    egui::pos2(right, bottom),
                ),
                egui::CursorIcon::ResizeNwSe,
            ),
        ];

        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("window-edges"));
        let ui = Ui::new(
            ctx.clone(),
            egui::Id::new("window-edges-ui"),
            egui::UiBuilder::new().layer_id(layer).max_rect(screen),
        );
        for (index, (direction, rect, cursor)) in zones.into_iter().enumerate() {
            let response = ui.interact(
                rect,
                egui::Id::new(("window-edge", index)),
                Sense::click_and_drag(),
            );
            if response.hovered() {
                ctx.set_cursor_icon(cursor);
            }
            if response.is_pointer_button_down_on() {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
            }
        }
    }

    /// Eased sidebar reveal. With hover mode off it snaps, so the classic
    /// fixed sidebar keeps its old behaviour exactly.
    fn animate_sidebar(&mut self, ctx: &egui::Context) {
        let pointer = ctx.pointer_hover_pos();
        let mut target = sidebar_target(
            self.sidebar_visible,
            self.sidebar_hover,
            self.sidebar_reveal,
            pointer,
            ctx.input(|input| input.screen_rect()),
        );
        if self.drawer_hold {
            let away = pointer.is_none_or(|pos| {
                pos.x > ctx.screen_rect().left() + t::SIDEBAR_WIDTH
                    || pos.y < t::TOP_BAR_HEIGHT
            });
            // Release the hold once the drawer has actually closed, otherwise
            // a pointer that stayed in the left column after a nav click would
            // keep it suppressed forever.
            if away || self.sidebar_reveal <= 0.01 {
                self.drawer_hold = false;
            } else {
                target = 0.0;
            }
        }
        if target != self.sidebar_to {
            self.sidebar_from = self.sidebar_reveal;
            self.sidebar_to = target;
            self.sidebar_started = Instant::now();
        }
        // Time-based rather than dt-based: the first frame after an idle
        // stretch used to carry a huge dt and snap the drawer most of the way
        // open, which read as a pop instead of a slide.
        let duration = travel_duration(SIDEBAR_DURATION * self.anim_scale(), self.sidebar_from, target);
        let t = (self.sidebar_started.elapsed().as_secs_f32() / duration).clamp(0.0, 1.0);
        // The drawer curve leaves at once and settles slowly. Time-based,
        // so the first frame moves only its share of the way.
        self.sidebar_reveal =
            self.sidebar_from + (self.sidebar_to - self.sidebar_from) * t::ease_drawer(t);
        // Debug aid: with UNLISTD_FRAME_LOG=1, a slide in progress prints its
        // curve, so a stuttering drawer can be told from a jumpy one.
        static SLIDE_LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *SLIDE_LOG.get_or_init(|| {
            std::env::var("UNLISTD_FRAME_LOG").is_ok_and(|value| value.trim() == "1")
        }) && self.sidebar_reveal > 0.001
            && self.sidebar_reveal < 0.999
        {
            eprintln!(
                "[slide] t={:.3} reveal={:.4} to={}",
                self.sidebar_started.elapsed().as_secs_f32(),
                self.sidebar_reveal,
                self.sidebar_to
            );
        }
        if t < 1.0 {
            ctx.request_repaint();
        }
    }

    /// Finish any sidebar motion this instant: reveal jumps to where it is
    /// headed and the animation is disarmed, so the next frame lays the page
    /// out once at its final width instead of re-wrapping every frame of a
    /// slide. Used by the top-bar toggle, whose docked panel must not resize
    /// the centre panel over time (see the call site).
    fn settle_sidebar(&mut self) {
        self.sidebar_reveal = if self.sidebar_visible { 1.0 } else { 0.0 };
        self.sidebar_from = self.sidebar_reveal;
        self.sidebar_to = self.sidebar_reveal;
        self.sidebar_started = Instant::now();
    }

    fn anim_scale(&self) -> f32 {
        anim_scale(&self.anim_speed)
    }

    /// Going back is a release, not an arrival: it should feel a touch quicker
    /// than the open, or the blank page underneath reads as a stall.
    fn close_duration(&self) -> f32 {
        REVEAL_DURATION * self.anim_scale() * 0.75
    }

    fn set_anim_speed(&mut self, preset: &str) {
        let preset = anim_preset(preset);
        self.settings.anim_speed = preset.to_string();
        self.anim_speed = preset.to_string();
        let _ = self.with_db(|conn| db::set_setting(conn, "anim_speed", preset));
    }

    /// The macOS traffic lights are chrome too: they stay hidden until the
    /// pointer comes near their corner. The native call only runs when the
    /// wanted state changes, so a still pointer costs nothing.
    #[cfg(target_os = "macos")]
    fn sync_traffic_lights(&mut self, ctx: &egui::Context, immersive: bool) {
        if immersive || self.fullscreen_pending.is_some() {
            // Fullscreen owns the titlebar, and a transition in flight may
            // rebuild the window buttons; re-apply once it has settled.
            self.traffic_lights = None;
            return;
        }
        let visible = self.top_bar_pinned || ctx.pointer_hover_pos().is_some_and(|pos| {
            let screen = ctx.screen_rect();
            pos.x <= screen.left() + TRAFFIC_HOT_WIDTH
                && pos.y <= screen.top() + t::TOP_BAR_HEIGHT + CHROME_HOT_MARGIN
        });
        if self.traffic_lights != Some(visible) {
            self.traffic_lights = Some(visible);
            unsafe {
                unlistd_set_traffic_lights_visible(visible as std::os::raw::c_int);
            }
        }
    }

    /// An external MPV window has nothing to fill the screen with, so only the
    /// embedded player can go immersive.
    fn can_go_fullscreen(&self) -> bool {
        self.on_playing_page()
            && self.player.is_active()
            && !self.player.is_external()
            && !self.player.is_casting()
            && self.away.detached != crate::pip::Detached::PopOut
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        self.fullscreen_pending = Some(self.fullscreen);
        self.fullscreen_toggled_at = Instant::now();
        self.last_pointer_move = Instant::now();
        if self.fullscreen {
            self.fullscreen_restore =
                ctx.input(|input| input.viewport().inner_rect.map(|rect| rect.size()));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            if self.fullscreen_fallback {
                self.fullscreen_fallback = false;
                // Windows is undecorated by design: the bar draws its own
                // caption buttons, so the native frame must not come back.
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(!cfg!(windows)));
                if let Some(size) = self.fullscreen_restore.take() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                }
            }
        }
        ctx.request_repaint();
    }

    /// The OS can leave fullscreen on its own (Esc, the green button, Mission
    /// Control). Follow it, without fighting a command that is still in flight.
    fn sync_fullscreen(&mut self, ctx: &egui::Context) {
        let actual = ctx.input(|input| input.viewport().fullscreen);
        if let Some(actual) = actual {
            if self.fullscreen_pending == Some(actual) {
                self.fullscreen_pending = None;
            } else if self.fullscreen_pending.is_none() && actual != self.fullscreen {
                self.fullscreen = actual;
            }
        }
        // Some window managers ignore or refuse the native transition. In that
        // case fall back to a borderless window the size of the display, so
        // the mode is still genuinely edge-to-edge.
        if !self.fullscreen && self.fullscreen_fallback {
            self.fullscreen_fallback = false;
            // See above: an undecorated Windows window has to stay that way.
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(!cfg!(windows)));
            if let Some(size) = self.fullscreen_restore.take() {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
        }
        let since_toggle = self.fullscreen_toggled_at.elapsed();
        if self.fullscreen && actual != Some(true) && !self.fullscreen_fallback && since_toggle <= FULLSCREEN_FALLBACK_AFTER {
            // A paused picture draws nothing: wake to check again.
            ctx.request_repaint_after(FULLSCREEN_FALLBACK_AFTER - since_toggle + Duration::from_millis(10));
        }
        if self.fullscreen
            && actual != Some(true)
            && !self.fullscreen_fallback
            && since_toggle > FULLSCREEN_FALLBACK_AFTER
        {
            if let Some(size) = ctx.input(|input| input.viewport().monitor_size) {
                self.fullscreen_fallback = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    0.0, 0.0,
                )));
                ctx.request_repaint();
            }
        }
    }

    /// Letterboxed, chrome-free player for the immersive layout.
    fn fullscreen_view(&mut self, ui: &mut Ui) {
        let Route::Watch(id) = self.route.clone() else {
            return;
        };
        // The player is enough to fill the screen; metadata must never leave a
        // blank fullscreen page just because the card has not been cached.
        let card = self.find_card(&id).or_else(|| {
            self.player.now().map(|now| VideoCard {
                id: now.video_id.clone(),
                title: now.title.clone(),
                channel_id: now.channel_id.clone(),
                channel_name: now.channel_name.clone(),
                channel_avatar: String::new(),
                duration: now.duration_hint,
                views: 0,
                published: String::new(),
                published_unix: 0,
                thumbnail: String::new(),
                live: false,
            })
        });
        let Some(card) = card else {
            return;
        };
        let screen = ui.ctx().screen_rect();
        let aspect = 16.0 / 9.0;
        let mut width = screen.width();
        let mut height = width / aspect;
        if height > screen.height() {
            height = screen.height();
            width = height * aspect;
        }
        let poster = Rect::from_center_size(screen.center(), Vec2::new(width, height));
        ui.painter().rect_filled(screen, 0.0, t::scrim(255));
        // Same still underlay as the watch page, so a dropped frame is never a
        // black rectangle.
        self.paint_poster(ui, poster, &id);
        let snapshot = self.player.snapshot();
        if snapshot.started {
            self.player.paint(ui, poster);
        }
        // Claim the surface before the HUD: widgets added later sit on top, so
        // the controls keep their clicks.
        let response = ui.interact(poster, egui::Id::new("fullscreen-player"), Sense::click());
        self.video_hud(ui, &card, poster, snapshot);
        if response.clicked() {
            self.player.toggle_pause();
        }
        // The hint fades away while the mouse rests, and comes back as soon as
        // it moves, like a normal video player.
        let idle = self.last_pointer_move.elapsed().as_secs_f32();
        let hint = (1.0 - (idle - 2.0).max(0.0) / 0.8).clamp(0.0, 1.0);
        // A paused picture draws nothing by itself: wake for the fade.
        if idle < 2.0 {
            ui.ctx().request_repaint_after(Duration::from_secs_f32(2.0 - idle));
        } else if hint > 0.0 {
            ui.ctx().request_repaint();
        }
        if hint > 0.0 {
            ui.painter().text(
                egui::pos2(screen.center().x, screen.top() + 16.0),
                Align2::CENTER_TOP,
                "F to exit fullscreen",
                t::medium(11.0),
                t::ON_MEDIA.gamma_multiply(0.55 * hint),
            );
        }
    }

    fn opening_progress(&self) -> f32 {
        self.opening
            .as_ref()
            .map(|open| motion_progress(open.started.elapsed().as_secs_f32(), REVEAL_DURATION * self.anim_scale()))
            .unwrap_or(0.0)
    }

    fn closing_progress(&self) -> f32 {
        self.closing
            .as_ref()
            .map(|close| motion_progress(close.started.elapsed().as_secs_f32(), self.close_duration()))
            .unwrap_or(0.0)
    }

    /// Where the player will land, using the same width math as `view_watch`.
    /// The opening ends exactly there, which is what makes the swap invisible.
    fn watch_target_rect(&self) -> Option<Rect> {
        let page = self.page_rect?;
        let available = (page.width() - 20.0).max(0.0);
        let wide = self.wide_player && !self.player.is_external();
        let width = player_width(available, wide);
        Some(Rect::from_min_size(
            page.min,
            Vec2::new(width, (width * 0.5625).round()),
        ))
    }

    /// Start the card-to-player motion. Playback and the detail fetch begin in
    /// this same frame, so the animation covers the load instead of adding to
    /// it, and the watch page is not drawn until the card has arrived.
    fn begin_open(&mut self, card: VideoCard, from: Rect) {
        if self.opening.is_some() || self.closing.is_some() || self.away_refuses(&card.id) {
            return;
        }
        // A stale rect from the previous video would send Back somewhere odd
        // if this page is left before its own poster has been drawn.
        self.last_poster = None;
        if !self.watch_zoom {
            self.open_without_motion(&card);
            return;
        }
        let id = card.id.clone();
        // Ask for the 1280 px still now (hover usually fetched it already) and
        // use it for the whole flight when it is ready. The card's thumb is the
        // fallback, so the animation never starts from a blank image.
        let hq = self.thumbs.get(
            &self.ctx,
            &format!("{id}-maxres"),
            format!("https://i.ytimg.com/vi/{id}/maxresdefault.jpg"),
        );
        let mq = self.thumbs.get(
            &self.ctx,
            &format!("{id}-mq"),
            format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
        );
        let Some(texture) = hq.or(mq) else {
            self.open_without_motion(&card);
            return;
        };
        let Some(target) = self.watch_target_rect() else {
            self.open_without_motion(&card);
            return;
        };
        self.hover_now = None;
        self.stop_preview();
        // The video playing in the mini player or the pop-out goes on where
        // it is; it is not loaded again.
        let started_playback = !self.player.now().is_some_and(|now| now.video_id == id);
        if started_playback {
            self.start_playback(&card);
        }
        self.load_detail(&id);
        self.open_origins
            .insert(id.clone(), (self.route.clone(), from));
        self.opening = Some(OpenAnim {
            card,
            from,
            target,
            started: Instant::now(),
            texture,
            started_playback,
        });
        self.ctx.request_repaint();
    }

    /// Open a video with no card-to-player motion. Playback still starts from
    /// the card, before the details arrive.
    fn open_without_motion(&mut self, card: &VideoCard) {
        if self.away_refuses(&card.id) {
            return;
        }
        // Start first, while the page left behind still holds the playing
        // video: once it is left, that video counts as in the mini player,
        // which would refuse this one.
        self.maybe_start(card);
        self.navigate(Route::Watch(card.id.clone()));
    }

    /// Swap to the watch page once the card has reached the player rect. Until
    /// this runs, the watch page has never been drawn.
    fn advance_opening(&mut self) {
        let Some(open) = self.opening.as_ref() else {
            return;
        };
        if !transition_finished(
            open.started.elapsed().as_secs_f32(),
            REVEAL_DURATION * self.anim_scale(),
        ) {
            self.ctx.request_repaint();
            return;
        }
        let id = open.card.id.clone();
        self.opening = None;
        Self::remember(&mut self.stack, self.route.clone());
        self.forward_stack.clear();
        self.route = Route::Watch(id);
        self.ensure_loaded();
    }

    /// Abandon an opening (Escape or another navigation) and stop the stream it
    /// already started, so a cancelled open never plays under the grid.
    fn cancel_opening(&mut self) {
        if let Some(open) = self.opening.take() {
            self.invalidate_pending_detail();
            if open.started_playback && self.player.is_active() {
                self.player.stop();
                self.pending_play = None;
                self.attempted = None;
                self.last_pos = 0.0;
                self.watch_acc = 0.0;
            }
        }
    }

    /// The card, now a floating image, on its way to the player rect.
    fn draw_opening(&mut self, ctx: &egui::Context) {
        let Some(open) = self.opening.clone() else {
            return;
        };
        let eased = t::ease_out_cubic(self.opening_progress());
        let rect = t::lerp_rect(open.from, open.target, eased);
        // Upgrade to the 1280 px still as soon as it arrives, so the flight ends
        // on the same texture the watch page is about to show.
        let texture = self
            .thumbs
            .peek(&format!("{}-maxres", open.card.id))
            .unwrap_or(open.texture);
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("opening-card"));
        ctx.layer_painter(layer).rect_filled(
            rect.translate(Vec2::new(0.0, 8.0)),
            CornerRadius::same(t::RADIUS_CARD),
            t::scrim(110),
        );
        paint_rounded_image(
            ctx,
            layer,
            egui::Id::new("opening-image"),
            rect,
            &texture,
            t::RADIUS_CARD,
        );
        ctx.request_repaint();
    }

    /// Leaving a video: cover the watch page and shrink the player back toward
    /// the card. The grid is only revealed once the motion is over.
    fn draw_closing(&mut self, ctx: &egui::Context) {
        let Some(close) = self.closing.clone() else {
            return;
        };
        let t = self.closing_progress();
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("closing-card"));
        let painter = ctx.layer_painter(layer);
        // No cover: the destination page is already drawing underneath, pushed
        // down and dimmed, and rises into place as the poster lands on its card.
        if let Some(texture) = self
            .thumbs
            .peek(&format!("{}-maxres", close.id))
            .or_else(|| self.thumbs.peek(&format!("{}-mq", close.id)))
        {
            let rect = t::lerp_rect(close.from, close.to, t::smoothstep(t));
            painter.rect_filled(
                rect.translate(Vec2::new(0.0, 6.0)),
                CornerRadius::same(t::RADIUS_CARD),
                t::scrim(90),
            );
            paint_rounded_image(
                ctx,
                layer,
                egui::Id::new("closing-image"),
                rect,
                &texture,
                t::RADIUS_CARD,
            );
        }
        ctx.request_repaint();
    }

    fn advance_closing(&mut self) {
        let Some(close) = self.closing.as_ref() else {
            return;
        };
        if !transition_finished(close.started.elapsed().as_secs_f32(), self.close_duration()) {
            self.ctx.request_repaint();
            return;
        }
        // The route swap already happened when the motion started; this only
        // drops the overlay, exposing the page at its final position.
        self.closing = None;
        self.ctx.request_repaint();
    }

    /// A slim handle on the left edge while hover mode is armed and closed.
    /// It shows where to hover, and that the drawer exists at all.
    fn sidebar_grip(&self, ctx: &egui::Context) {
        if !self.sidebar_hover || self.sidebar_visible || self.sidebar_reveal > 0.02 {
            return;
        }
        let screen = ctx.screen_rect();
        let top = t::TOP_BAR_HEIGHT;
        let height = 96.0;
        let rect = Rect::from_min_size(
            egui::pos2(
                screen.left() + 3.0,
                top + (screen.height() - top - height).max(0.0) * 0.5,
            ),
            Vec2::new(3.0, height),
        );
        let hovered = ctx
            .pointer_hover_pos()
            .is_some_and(|pos| rect.expand2(Vec2::new(10.0, 14.0)).contains(pos));
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("sidebar-grip"),
        ))
        .rect_filled(
            rect,
            CornerRadius::same(t::RADIUS_SMALL),
            if hovered { t::text() } else { t::dim_2() },
        );
    }

    fn side_bar(&mut self, ctx: &egui::Context) {
        let max_width = if cfg!(windows) {
            (ctx.screen_rect().width() - t::WINDOW_BUTTONS_WIDTH - 28.0 - 8.0 - 40.0)
                .clamp(0.0, t::SIDEBAR_WIDTH)
        } else {
            t::SIDEBAR_WIDTH
        };
        let width = (max_width * self.sidebar_reveal).clamp(0.0, max_width);
        if width < 0.5 {
            return;
        }
        egui::SidePanel::left("side")
            .exact_width(width)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(t::panel())
                    .inner_margin(Margin::symmetric(12, 12)),
            )
            .show(ctx, |ui| {
                // Keep the content at its full width and move it with the panel,
                // so pinned mode slides like the hover drawer instead of wiping.
                let shift = width - t::SIDEBAR_WIDTH;
                let mut content = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(ui.max_rect().translate(egui::vec2(shift, 0.0)))
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                content.set_width(t::SIDEBAR_WIDTH - 24.0);
                self.side_content(&mut content);
            });
    }

    /// Hover mode's sidebar: the same content on a floating panel that slides
    /// over the page. It deliberately does not resize the central panel —
    /// animating that width made every card behind it re-layout each frame.
    fn hover_drawer(&mut self, ctx: &egui::Context) {
        let reveal = self.sidebar_reveal.clamp(0.0, 1.0);
        if reveal <= 0.001 {
            return;
        }
        // `reveal` is already an ease-out curve; adding a second one made the
        // drawer jump most of the way open on its first frame and then crawl.
        let screen = ctx.screen_rect();
        // The sidebar reaches the top of the window now, so the drawer does too.
        let top = 0.0;
        let x = screen.left() - t::SIDEBAR_WIDTH * (1.0 - reveal);
        egui::Area::new(egui::Id::new("sidebar-drawer"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x, top))
            // The drawer lives at a negative x while it slides in. Constraining
            // it to the window clamped that back to 0 and made it appear at
            // full width on the first frame.
            .constrain(false)
            .interactable(true)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(t::panel())
                    .stroke(Stroke::new(1.0_f32, t::line()))
                    .shadow(egui::epaint::Shadow { offset: [16, 0], ..t::float_shadow() })
                    .corner_radius(CornerRadius {
                        nw: 0,
                        ne: t::RADIUS_FLOAT,
                        sw: 0,
                        se: t::RADIUS_FLOAT,
                    })
                    .inner_margin(Margin::symmetric(12, 12))
                    .show(ui, |ui| {
                        ui.set_width(t::SIDEBAR_WIDTH - 24.0);
                        ui.set_height((screen.height() - top - 24.0).max(120.0));
                        self.side_content(ui);
                    });
            });
    }

    /// Navigation plus the subscription list, shared by the docked sidebar and
    /// the hover drawer.
    fn side_content(&mut self, ui: &mut Ui) {
                // The panel starts at the window's top edge; on macOS the traffic
                // lights live in that corner, so leave room for them.
                #[cfg(target_os = "macos")]
                ui.add_space(26.0);
                ui.add_space(8.0);

                let active = self.route.nav_key();
                let items = [
                    ("subscriptions", "Subscriptions", Route::Subscriptions),
                    ("podcasts", "Podcasts", Route::Podcasts),
                    ("saved", "Saved", Route::Saved),
                    ("playlists", "Playlists", Route::Playlists),
                    ("notes", "Notes", Route::Notes),
                    ("projects", "Projects", Route::Projects),
                    ("history", "History", Route::History),
                    ("downloads", "Downloads", Route::Downloads),
                    ("stats", "Statistics", Route::Stats),
                    ("settings", "Settings", Route::Settings),
                ];
                for (key, label, route) in items {
                    if t::nav_row(ui, label, active == key).clicked() {
                        if key == "stats" {
                            self.stats = Load::Idle;
                        }
                        self.navigate(route);
                    }
                }

                ui.add_space(14.0);
                ui.separator();
                // Indent the heading so it shares a left edge with the nav
                // labels above and the channel avatars below.
                egui::Frame::NONE
                    .inner_margin(Margin {
                        left: SUB_ROW_INDENT,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        ui.add_space(t::SPACE_2);
                        t::caption(ui, "Subscriptions");
                    });

                // Now playing sits under the list, so it shows however long
                // the list is.
                let now_playing = if self.picture() == crate::pip::Picture::SoundOnly
                    || (self.player.is_active() && (self.player.is_external() || self.player.is_casting()))
                {
                    away::NOW_PLAYING_HEIGHT + 16.0
                } else {
                    0.0
                };
                let height = (ui.available_height() - t::SPACE_2 - now_playing).max(0.0);
                // Less than a row's room shows no row at all, not a sliver of one.
                let height = if height < t::ROW_HEIGHT { 0.0 } else { height };
                let mut open: Option<String> = None;
                egui::ScrollArea::vertical()
                    .id_salt("subs")
                    .max_height(height)
                    .min_scrolled_height(0.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.subs.is_empty() {
                            ui.label(
                                RichText::new("Channels you subscribe to appear here and sync across devices.")
                                    .size(12.0)
                                    .color(t::dim_2()),
                            );
                        }
                        let shown = match &self.route {
                            Route::Channel(id) => Some(id.clone()),
                            _ => None,
                        };
                        for sub in &self.subs {
                            let label = if sub.channel_name.is_empty() {
                                sub.channel_id.as_str()
                            } else {
                                sub.channel_name.as_str()
                            };
                            // The whole row, avatar included, opens the
                            // channel, and answers like a navigation row.
                            let width = ui.available_width();
                            let (row, response) =
                                ui.allocate_exact_size(Vec2::new(width, t::ROW_HEIGHT), Sense::click());
                            if !ui.is_rect_visible(row) {
                                continue;
                            }
                            let active = shown.as_deref() == Some(sub.channel_id.as_str());
                            t::paint_row_fill(ui.painter(), row, &response, active);
                            let avatar = Rect::from_min_size(
                                egui::pos2(row.left() + SUB_ROW_INDENT as f32, row.center().y - 11.0),
                                Vec2::splat(22.0),
                            );
                            let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(avatar));
                            self.paint_avatar(&mut cell, label, &sub.channel_avatar, 22.0);
                            let text_left = avatar.right() + 10.0;
                            let painter = ui.painter().with_clip_rect(Rect::from_min_max(
                                egui::pos2(text_left, row.top()),
                                egui::pos2(row.right() - t::SPACE_2, row.bottom()),
                            ));
                            let color = if active || response.hovered() { t::text() } else { t::dim() };
                            let name = elided(&painter, label, t::medium(13.0), color, row.right() - t::SPACE_2 - text_left, 1);
                            let name_top = row.center().y - name.size().y * 0.5;
                            painter.galley(egui::pos2(text_left, name_top), name, color);
                            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                open = Some(sub.channel_id.clone());
                            }
                        }
                    });
                if let Some(id) = open {
                    self.navigate(Route::Channel(id));
                }
                if now_playing > 0.0 {
                    ui.add_space(8.0);
                    self.now_playing(ui);
                }
    }

    fn paint_thumb(&self, ui: &mut Ui, rect: Rect, video_id: &str, quality: &str) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let url = format!("https://i.ytimg.com/vi/{video_id}/{quality}default.jpg");
        let key = format!("{video_id}-{quality}");
        match self.thumbs.get(&self.ctx, &key, url) {
            Some(texture) => {
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                    .corner_radius(CornerRadius::same(t::RADIUS_CARD))
                    .paint_at(ui, rect);
            }
            None => t::placeholder_thumbnail(ui.painter(), rect),
        }
    }

    /// Poster for the watch page: the full-resolution still when it has
    /// arrived, otherwise the already-cached card thumbnail, so the frame the
    /// opening animation lands on is never a grey placeholder.
    fn paint_poster(&self, ui: &mut Ui, rect: Rect, video_id: &str) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let url = format!("https://i.ytimg.com/vi/{video_id}/maxresdefault.jpg");
        let key = format!("{video_id}-maxres");
        match self.thumbs.get(&self.ctx, &key, url) {
            Some(texture) => {
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                    .corner_radius(CornerRadius::same(t::RADIUS_CARD))
                    .paint_at(ui, rect);
            }
            None => self.paint_thumb(ui, rect, video_id, "mq"),
        }
    }

    /// Circular channel avatar: real artwork when it loads, initials only as
    /// the fallback while the image is missing or still downloading.
    fn paint_avatar(&self, ui: &mut Ui, name: &str, url: &str, diameter: f32) {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::splat(diameter), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        if !url.is_empty() {
            let key = format!("avatar:{url}");
            if let Some(texture) = self.thumbs.get(&self.ctx, &key, url.to_string()) {
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                    .corner_radius(CornerRadius::same(
                        (diameter * 0.5).round().clamp(0.0, 255.0) as u8
                    ))
                    .paint_at(ui, rect);
                return;
            }
        }
        ui.painter()
            .circle_filled(rect.center(), diameter * 0.5, t::panel_2());
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            t::initials(name),
            t::semibold(diameter * 0.36),
            t::dim(),
        );
    }

    // -------------------------------------------------------------------- views

    fn view_search(&mut self, ui: &mut Ui, query: String) {
        t::h1(ui, &format!("Results for \"{query}\""));
        t::sub(ui, "Channels, playlists and videos from YouTube");
        ui.add_space(14.0);

        let failure = match &self.search {
            Load::Failed(err) => Some(err.clone()),
            _ => None,
        };
        if let Some(err) = failure {
            self.error_block(ui, &err, Which::Search);
            return;
        }
        let Some(results) = self.search.ready().cloned() else {
            t::spinner(ui);
            return;
        };

        if !results.channels.is_empty() {
            t::section(ui, "Channels");
            let mut open: Option<String> = None;
            // Explicit rows. The old `horizontal_wrapped` re-flowed whenever an
            // avatar finished downloading, because `paint_channel_icon` used
            // `ui.put`, which allocates inside the row: cards jumped and
            // overlapped a frame after the images arrived.
            let shown = &results.channels[..results.channels.len().min(6)];
            let per_row = (((ui.available_width() + 12.0) / 288.0).floor() as usize).clamp(1, 3);
            for row_channels in shown.chunks(per_row) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for channel in row_channels {
                        let (row, response) = ui.allocate_exact_size(
                            Vec2::new(276.0, 56.0),
                            Sense::click(),
                        );
                        let response =
                            response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        // `response.hovered()` can go false as soon as the button
                        // is on top; use the row rect so the button does not
                        // flicker while the pointer is over it.
                        let hovering = ui
                            .ctx()
                            .pointer_hover_pos()
                            .is_some_and(|pos| row.contains(pos));
                        if hovering {
                            ui.painter()
                                .rect_filled(row, CornerRadius::same(t::RADIUS), t::tint(t::TINT_HOVER));
                        }
                        let icon = Rect::from_min_size(
                            egui::pos2(row.left() + 8.0, row.center().y - 18.0),
                            Vec2::splat(36.0),
                        );
                        Self::paint_channel_icon(&self.thumbs, &self.ctx, ui, icon, channel);
                        // Reserve the subscribe control’s space only while
                        // hovering; otherwise let the channel name use it.
                        let button_rect = Rect::from_min_max(
                            egui::pos2(row.right() - 92.0, row.center().y - 13.0),
                            egui::pos2(row.right() - 8.0, row.center().y + 13.0),
                        );
                        let text_right = if hovering {
                            button_rect.left() - 8.0
                        } else {
                            row.right() - 4.0
                        };
                        let painter = ui.painter().with_clip_rect(Rect::from_min_max(
                            egui::pos2(row.left() + 4.0, row.top()),
                            egui::pos2(text_right, row.bottom()),
                        ));
                        painter.text(
                            egui::pos2(icon.right() + 10.0, row.center().y - 8.0),
                            Align2::LEFT_CENTER,
                            &channel.name,
                            t::medium(14.0),
                            t::text(),
                        );
                        painter.text(
                            egui::pos2(icon.right() + 10.0, row.center().y + 10.0),
                            Align2::LEFT_CENTER,
                            if channel.subscribers > 0 {
                                format!("{} subscribers", t::format_compact(channel.subscribers))
                            } else {
                                "Channel".to_string()
                            },
                            t::regular(11.0),
                            t::dim_2(),
                        );
                        if hovering {
                            let subscribed = self.subs.iter().any(|sub| sub.channel_id == channel.id);
                            // One row shows it at a time, so the accent
                            // marks one action on the page.
                            let (label, kind) = if subscribed {
                                ("Subscribed", t::Kind::Quiet)
                            } else {
                                ("Subscribe", t::Kind::Accent)
                            };
                            let button = t::button_at(ui, button_rect, kind, label, 12.0);
                            if button.clicked() {
                                self.toggle_subscription(
                                    &channel.id,
                                    &channel.name,
                                    &channel.avatar,
                                );
                            } else if response.clicked() && !button.hovered() {
                                open = Some(channel.id.clone());
                            }
                        } else if response.clicked() {
                            open = Some(channel.id.clone());
                        }
                    }
                });
                ui.add_space(4.0);
            }
            if let Some(id) = open {
                self.navigate(Route::Channel(id));
                return;
            }
            ui.add_space(14.0);
        }

        if !results.playlists.is_empty() {
            t::section(ui, "Playlists");
            let mut open: Option<String> = None;
            for playlist in results.playlists.iter().take(6) {
                let width = ui.available_width();
                let response = ui
                    .allocate_ui_with_layout(
                        Vec2::new(width, 64.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let (thumb, _) = ui
                                .allocate_exact_size(Vec2::new(112.0, 63.0), Sense::hover());
                            let texture = if playlist.thumbnail.is_empty() {
                                None
                            } else {
                                self.thumbs.get(
                                    &self.ctx,
                                    &format!("playlist-{}", playlist.id),
                                    playlist.thumbnail.clone(),
                                )
                            };
                            match texture {
                                Some(texture) => {
                                    egui::Image::from_texture(
                                        egui::load::SizedTexture::from_handle(&texture),
                                    )
                                    .corner_radius(CornerRadius::same(t::RADIUS_CARD))
                                    .paint_at(ui, thumb);
                                }
                                None => {
                                    ui.painter().rect_filled(
                                        thumb,
                                        CornerRadius::same(t::RADIUS),
                                        t::panel_2(),
                                    );
                                    t::paint_icon(
                                        ui.painter(),
                                        Rect::from_center_size(thumb.center(), Vec2::splat(26.0)),
                                        &t::Icon::Play,
                                        t::dim_2(),
                                    );
                                }
                            }
                            ui.add_space(10.0);
                            ui.vertical(|ui| {
                                ui.set_width((width - 150.0).max(120.0));
                                t::cut_label(ui, RichText::new(&playlist.title).size(14.0));
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {} videos",
                                        playlist.channel_name,
                                        playlist.video_count
                                    ))
                                    .size(12.0)
                                    .color(t::dim_2()),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                t::quiet_button(ui, "Open");
                            });
                        },
                    )
                    .response;
                if response
                    .interact(Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    open = Some(playlist.id.clone());
                }
                ui.separator();
            }
            if let Some(id) = open {
                self.navigate(Route::RemotePlaylist(id));
                return;
            }
            ui.add_space(14.0);
        }

        if results.videos.is_empty() {
            if results.channels.is_empty() && results.playlists.is_empty() {
                ui.label(RichText::new("No results.").color(t::dim()));
            }
            return;
        }

        t::section(ui, "Videos");
        self.video_grid(ui, &results.videos.clone(), Grid::Search);

        if self.search_more_loading {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                t::spinner(ui);
                ui.label(RichText::new("Loading more…").size(12.0).color(t::dim_2()));
            });
        } else if let (true, Some(token)) = (
            wants_more_page(
                ui.clip_rect().bottom(),
                ui.min_rect().bottom(),
                self.search_more_loading,
                self.search_next.is_some(),
            ),
            self.search_next.clone(),
        ) {
            self.search_more_loading = true;
            let youtube = self.youtube.clone();
            self.spawn(async move {
                // A failed request ends the results the way the last page
                // does, rather than asking again every frame.
                let more = youtube
                    .search_videos_more(&token)
                    .await
                    .unwrap_or(Page { items: Vec::new(), next: None });
                Msg::SearchMore(query, more)
            });
        }
    }

    /// The Podcasts page: New episodes, Following and Search, in a tab row
    /// like the Subscriptions page's. Nothing here touches subscriptions, and
    /// nothing is written to YouTube.
    fn view_podcasts(&mut self, ui: &mut Ui) {
        t::h1(ui, "Podcasts");
        t::sub(ui, "New episodes from the shows you follow, kept apart from your subscriptions");
        ui.add_space(14.0);
        let mut select = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);
            for tab in PodcastTab::ALL {
                if settings_tab_chip(ui, self.podcast_tab == tab, tab.label()).clicked() {
                    select = Some(tab);
                }
            }
        });
        if let Some(tab) = select {
            self.select_podcast_tab(tab);
        }
        ui.add_space(14.0);
        match self.podcast_tab {
            PodcastTab::Episodes => self.podcast_episodes_tab(ui),
            PodcastTab::Following => self.podcast_following_tab(ui),
            PodcastTab::Search => self.podcast_search_tab(ui),
        }
    }

    fn select_podcast_tab(&mut self, tab: PodcastTab) {
        if self.podcast_tab == tab {
            return;
        }
        self.podcast_tab = tab;
        self.unfollow_armed = None;
        match tab {
            PodcastTab::Episodes => self.refresh_podcasts(PodcastRefresh::Stale),
            PodcastTab::Search => self.podcast_search.focus = true,
            PodcastTab::Following => {}
        }
    }

    /// The newest episodes across the followed podcasts, as ordinary cards
    /// with the podcast's name where the channel's would be.
    fn podcast_episodes_tab(&mut self, ui: &mut Ui) {
        if self.podcasts.is_empty() {
            self.empty_block(
                ui,
                "Follow a podcast to see its new episodes here",
                "Podcasts you follow stay apart from your subscriptions, and nothing is written to YouTube.",
            );
            ui.add_space(12.0);
            if t::accent_button(ui, "Search podcasts").clicked() {
                self.select_podcast_tab(PodcastTab::Search);
            }
            return;
        }
        let mut refresh = false;
        ui.horizontal(|ui| {
            if self.podcast_refreshing {
                t::spinner(ui);
                ui.label(RichText::new("Refreshing…").size(12.0).color(t::dim_2()));
            } else {
                refresh = t::quiet_button(ui, "Refresh").clicked();
                if let Some(note) = &self.podcast_note {
                    ui.label(RichText::new(note).size(12.0).color(t::dim_2()));
                }
            }
        });
        if refresh {
            self.refresh_podcasts(PodcastRefresh::All);
        }
        ui.add_space(12.0);
        // Drawn from where the cards are kept, not from a copy per frame.
        let feed = std::mem::replace(&mut self.podcast_feed, Load::Idle);
        let shown = feed.ready().is_some_and(|cards| !cards.is_empty());
        if let Some(cards) = feed.ready() {
            self.video_grid(ui, cards, Grid::Other);
        }
        // Drawing a card can read the feed afresh; that newer list wins.
        if self.podcast_feed.is_idle() {
            self.podcast_feed = feed;
        }
        if !shown && !self.podcast_refreshing {
            ui.label(RichText::new("No episodes yet. Refresh to look for them.").color(t::dim()));
        }
    }

    /// The followed podcasts, newest follow first, each with Unfollow, which
    /// asks for a second click. A row opens the podcast's own page, wherever
    /// it is clicked: the channel's page has everything else the channel
    /// uploads, and is reached from the podcast's page.
    fn podcast_following_tab(&mut self, ui: &mut Ui) {
        if self.podcasts.is_empty() {
            self.empty_block(
                ui,
                "You don’t follow any podcasts yet",
                "Find a show in Search and press Follow. Following a podcast does not subscribe to its channel.",
            );
            ui.add_space(12.0);
            if t::accent_button(ui, "Search podcasts").clicked() {
                self.select_podcast_tab(PodcastTab::Search);
            }
            return;
        }
        let mut open: Option<String> = None;
        let mut press: Option<String> = None;
        for podcast in &self.podcasts {
            let armed = self.unfollow_armed.as_deref() == Some(podcast.playlist_id.as_str());
            let width = ui.available_width();
            let (row, response) = ui.allocate_exact_size(Vec2::new(width, 76.0), Sense::click());
            let hovering = ui.ctx().pointer_hover_pos().is_some_and(|pos| row.contains(pos));
            if hovering {
                ui.painter().rect_filled(row, CornerRadius::same(t::RADIUS), t::tint(t::TINT_HOVER));
            }
            let cover = Rect::from_min_size(egui::pos2(row.left() + 8.0, row.top() + 8.0), Vec2::splat(60.0));
            self.paint_cover(ui, cover, &podcast.playlist_id, &podcast.cover);
            let button = Rect::from_min_max(
                egui::pos2(row.right() - if armed { 172.0 } else { 96.0 }, row.center().y - 14.0),
                egui::pos2(row.right() - 8.0, row.center().y + 14.0),
            );
            let text_left = cover.right() + 14.0;
            let painter = ui.painter().with_clip_rect(Rect::from_min_max(
                egui::pos2(text_left, row.top()),
                egui::pos2(button.left() - 12.0, row.bottom()),
            ));
            let text_width = (button.left() - 12.0 - text_left).max(40.0);
            let title = elided(&painter, &podcast.title, t::medium(14.0), t::text(), text_width, 1);
            painter.galley(egui::pos2(text_left, row.center().y - 19.0), title, t::text());
            let channel = elided(&painter, &podcast.channel_name, t::regular(12.0), t::dim(), text_width, 1);
            painter.galley(egui::pos2(text_left, row.center().y + 3.0), channel, t::dim());
            let label = if armed { "Click again to unfollow" } else { "Unfollow" };
            let kind = if armed { t::Kind::Danger } else { t::Kind::Quiet };
            let unfollow = t::button_at(ui, button, kind, label, 12.0);
            if unfollow.clicked() {
                press = Some(podcast.playlist_id.clone());
            } else if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                open = Some(podcast.playlist_id.clone());
            }
            ui.add_space(4.0);
        }
        if let Some(id) = press {
            if self.unfollow_armed.as_deref() == Some(id.as_str()) {
                let podcast = db::Podcast { playlist_id: id, ..Default::default() };
                self.set_podcast_follow(&podcast, false);
            } else {
                self.unfollow_armed = Some(id);
            }
        } else if let Some(id) = open {
            self.navigate(Route::Podcast(id));
        }
    }

    /// The podcast search: its own field, results as tiles with Follow, and
    /// Load more at the end.
    fn podcast_search_tab(&mut self, ui: &mut Ui) {
        let mut submit = false;
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.podcast_search.input)
                    .hint_text(RichText::new("Search podcasts").color(t::dim_2()))
                    .desired_width(ui.available_width().min(420.0) - 90.0)
                    .margin(t::FIELD_MARGIN),
            );
            if std::mem::take(&mut self.podcast_search.focus) {
                response.request_focus();
            }
            submit = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if t::accent_button(ui, "Search").clicked() {
                submit = true;
            }
        });
        if submit {
            self.start_podcast_search();
        }
        ui.add_space(16.0);

        let search = &self.podcast_search;
        if search.loading {
            t::spinner(ui);
            return;
        }
        if search.query.is_empty() {
            ui.label(
                RichText::new("Find shows by name or topic. Only podcasts are listed, not other playlists.")
                    .size(13.0)
                    .color(t::dim()),
            );
            return;
        }
        if search.results.is_empty() {
            match search.failed.clone() {
                Some(error) => {
                    ui.label(RichText::new("Something went wrong").font(t::semibold(16.0)));
                    ui.add_space(4.0);
                    ui.label(RichText::new(error).size(13.0).color(t::dim()));
                    ui.add_space(10.0);
                    if t::quiet_button(ui, "Try again").clicked() {
                        self.podcast_search.input = self.podcast_search.query.clone();
                        self.start_podcast_search();
                    }
                }
                None => {
                    let query = search.query.clone();
                    let further = search.next.is_some();
                    ui.label(RichText::new(format!("No podcasts found for \"{query}\".")).color(t::dim()));
                    // The first pages held only ordinary playlists.
                    if further {
                        ui.add_space(8.0);
                        if t::quiet_button(ui, "Look further").clicked() {
                            self.more_podcast_results();
                        }
                    }
                }
            }
            return;
        }

        let (open, toggle) = self.podcast_tiles(ui, &self.podcast_search.results);
        if let Some(card) = toggle {
            self.toggle_podcast_follow(card);
        } else if let Some(id) = open {
            self.navigate(Route::Podcast(id));
            return;
        }

        ui.add_space(16.0);
        let search = &self.podcast_search;
        if search.more_loading {
            ui.horizontal(|ui| {
                t::spinner(ui);
                ui.label(RichText::new("Loading more…").size(12.0).color(t::dim_2()));
            });
        } else if search.next.is_some() {
            if let Some(error) = &search.failed {
                ui.label(RichText::new(format!("More results could not be loaded: {error}")).size(12.0).color(t::dim_2()));
                ui.add_space(6.0);
            }
            if t::quiet_button(ui, "Load more").clicked() {
                self.more_podcast_results();
            }
        }
    }

    /// Follows the podcast of a tile, or unfollows it when it is followed.
    fn toggle_podcast_follow(&mut self, card: PodcastCard) {
        let follow = !self.podcast_ids.contains(&card.id);
        let podcast = db::Podcast {
            playlist_id: card.id,
            title: card.title,
            channel_id: card.channel_id,
            channel_name: card.channel_name,
            cover: card.cover,
            ..Default::default()
        };
        self.set_podcast_follow(&podcast, follow);
    }

    /// Podcasts as tiles, for the podcast search and a channel's Podcasts
    /// tab: a square cover, the title, the channel and the episode count,
    /// and Follow. Returns the podcast to open and the podcast whose Follow
    /// was pressed. A tile opens the podcast's own page wherever it is
    /// clicked, as a row of Following does.
    fn podcast_tiles(&self, ui: &mut Ui, cards: &[PodcastCard]) -> (Option<String>, Option<PodcastCard>) {
        let mut open = None;
        let mut toggle = None;
        let gap = 18.0;
        let available = ui.available_width();
        let columns = (((available + gap) / (180.0 + gap)).floor() as usize).clamp(1, 8);
        let width = ((available - gap * (columns - 1) as f32) / columns as f32).min(240.0);
        for row in cards.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for card in row {
                    let (tile, response) = ui.allocate_exact_size(Vec2::new(width, width + 118.0), Sense::click());
                    let cover = Rect::from_min_size(tile.min, Vec2::splat(width));
                    self.paint_cover(ui, cover, &card.id, &card.cover);
                    let painter = ui.painter().with_clip_rect(tile);
                    // Two lines of title at most, whatever its length; the
                    // lines under it follow it up.
                    let title = elided(&painter, &card.title, t::medium(14.0), t::text(), width, 2);
                    let mut y = cover.bottom() + 8.0;
                    let title_height = title.size().y;
                    painter.galley(egui::pos2(tile.left(), y), title, t::text());
                    y += title_height + 3.0;
                    let channel_name = if card.channel_name.is_empty() { "Podcast" } else { card.channel_name.as_str() };
                    let byline = elided(&painter, channel_name, t::regular(12.0), t::dim(), width, 1);
                    let byline_height = byline.size().y;
                    painter.galley(egui::pos2(tile.left(), y), byline, t::dim());
                    y += byline_height + 1.0;
                    if card.episode_count > 0 {
                        let count = elided(&painter, &episode_count_text(card.episode_count), t::regular(12.0), t::dim_2(), width, 1);
                        painter.galley(egui::pos2(tile.left(), y), count, t::dim_2());
                    }
                    let followed = self.podcast_ids.contains(&card.id);
                    let button_rect = Rect::from_min_size(
                        egui::pos2(tile.left(), tile.bottom() - 28.0),
                        Vec2::new(if followed { 92.0 } else { 74.0 }, 28.0),
                    );
                    let label = if followed { "Following" } else { "Follow" };
                    let button = t::button_at(ui, button_rect, t::Kind::Quiet, label, 12.0);
                    if button.clicked() {
                        toggle = Some(card.clone());
                    } else if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        open = Some(card.id.clone());
                    }
                }
            });
            ui.add_space(14.0);
        }
        (open, toggle)
    }

    /// The heading of a podcast's page: the cover, the title, the channel,
    /// the counts, Follow, and the description.
    fn podcast_header(&mut self, ui: &mut Ui, playlist: &RemotePlaylist, watched: usize) {
        let Some(info) = &playlist.podcast else { return };
        let mut back = false;
        let mut channel = false;
        let mut toggle = false;
        let followed = self.podcast_ids.contains(&playlist.id);
        ui.horizontal(|ui| {
            back = t::quiet_button(ui, "Back").clicked();
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let (cover, _) = ui.allocate_exact_size(Vec2::splat(148.0), Sense::hover());
            let image = if info.cover.is_empty() { &playlist.thumbnail } else { &info.cover };
            self.paint_cover(ui, cover, &playlist.id, image);
            ui.add_space(18.0);
            ui.vertical(|ui| {
                ui.add_space(4.0);
                t::caption(ui, "Podcast");
                ui.add(egui::Label::new(RichText::new(&playlist.title).font(t::semibold(24.0))).wrap());
                if !playlist.channel_name.is_empty() {
                    let link = ui
                        .add(
                            egui::Label::new(RichText::new(&playlist.channel_name).size(13.0).color(t::dim()))
                                .sense(Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    channel = link.clicked() && !playlist.channel_id.is_empty();
                }
                let episodes = if info.episode_count > 0 { info.episode_count } else { playlist.videos.len() as i64 };
                ui.label(
                    RichText::new(format!(
                        "{} · {watched} watched · newest first · from YouTube",
                        episode_count_text(episodes)
                    ))
                    .size(12.0)
                    .color(t::dim_2()),
                );
                ui.add_space(8.0);
                let (label, kind) = if followed { ("Following", t::Kind::Quiet) } else { ("Follow", t::Kind::Accent) };
                toggle = t::button(ui, kind, label, 13.0, Vec2::new(96.0, 30.0)).clicked();
            });
        });
        if !info.description.is_empty() {
            ui.add_space(12.0);
            let width = ui.available_width().min(760.0);
            ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
                ui.label(RichText::new(short_description(&info.description)).size(13.0).color(t::dim()));
            });
        }
        if back {
            self.back();
        } else if channel {
            self.open_channel_podcasts(playlist.channel_id.clone());
        } else if toggle {
            let podcast = db::Podcast {
                playlist_id: playlist.id.clone(),
                title: playlist.title.clone(),
                channel_id: playlist.channel_id.clone(),
                channel_name: playlist.channel_name.clone(),
                cover: info.cover.clone(),
                ..Default::default()
            };
            self.set_podcast_follow(&podcast, !followed);
        }
    }

    /// Opens a channel on its Podcasts tab. Where a podcast's page leads, so
    /// that going from a podcast to its channel shows the channel's podcasts
    /// and not everything it uploads.
    fn open_channel_podcasts(&mut self, id: String) {
        self.navigate(Route::Channel(id));
        self.channel_tab = ChannelTab::Podcasts;
    }

    /// The Podcasts tab of a channel's page: the podcasts YouTube lists on
    /// the channel's own Podcasts tab, as the tiles of the podcast search.
    /// They are asked for when the tab is first shown.
    fn channel_podcasts_tab(&mut self, ui: &mut Ui, channel_id: &str) {
        if self.channel_podcasts.is_idle() {
            self.channel_podcasts = Load::Loading;
            let youtube = self.youtube.clone();
            let id = channel_id.to_string();
            self.spawn(async move {
                let found = youtube.channel_podcasts(&id).await;
                Msg::ChannelPodcasts(id, found)
            });
        }
        // The tiles only read `self`, so the list is borrowed where it is.
        let mut picked = (None, None);
        let mut retry = false;
        match &self.channel_podcasts {
            Load::Idle | Load::Loading => {
                t::spinner(ui);
            }
            Load::Failed(error) => {
                ui.label(RichText::new(error).size(13.0).color(t::dim()));
                ui.add_space(8.0);
                retry = t::quiet_button(ui, "Try again").clicked();
            }
            Load::Ready(cards) if cards.is_empty() => {
                ui.label(RichText::new("This channel lists no podcasts.").color(t::dim()));
            }
            Load::Ready(cards) => picked = self.podcast_tiles(ui, cards),
        }
        // Idle again after Try again, which asks once more on the next frame.
        if retry {
            self.channel_podcasts = Load::Idle;
        }
        match picked {
            (_, Some(card)) => self.toggle_podcast_follow(card),
            (Some(id), None) => self.navigate(Route::Podcast(id)),
            (None, None) => {}
        }
    }

    /// A podcast's cover, square, cut from the middle when the picture is
    /// not square so that it is never stretched.
    fn paint_cover(&self, ui: &Ui, rect: Rect, id: &str, url: &str) {
        let texture = if url.is_empty() { None } else { self.thumbs.get(&self.ctx, &format!("cover-{id}"), url.to_string()) };
        match texture {
            Some(texture) => {
                let [width, height] = texture.size();
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                    .uv(cover_uv(width as f32, height as f32, rect.aspect_ratio()))
                    .corner_radius(CornerRadius::same(t::RADIUS_CARD))
                    .paint_at(ui, rect);
            }
            None => {
                ui.painter().rect_filled(rect, CornerRadius::same(t::RADIUS_CARD), t::panel_2());
                t::paint_icon(
                    ui.painter(),
                    Rect::from_center_size(rect.center(), Vec2::splat((rect.width() * 0.3).min(32.0))),
                    &t::Icon::Play,
                    t::dim_2(),
                );
            }
        }
    }

    fn view_subscriptions(&mut self, ui: &mut Ui) {
        t::h1(ui, "Subscriptions");
        t::sub(ui, "Latest uploads from channels you follow");
        ui.add_space(14.0);
        self.feed_tab_row(ui);
        if self.tab_editor.is_some() {
            ui.add_space(10.0);
            self.tab_editor_panel(ui);
        } else if self.all_editor.is_some() {
            ui.add_space(10.0);
            self.all_editor_panel(ui);
        }
        ui.add_space(14.0);

        let tab = match &self.feed_tab {
            Some(tab) => tab.clone(),
            None => return self.view_all_feed(ui),
        };
        if self.feed_tab_size == 0 {
            self.empty_block(
                ui,
                "This tab has no channels yet",
                "Pick some from your subscriptions, or use Add to tab on any channel’s page.",
            );
            ui.add_space(12.0);
            if self.tab_editor.is_none() && t::accent_button(ui, "Add channels").clicked() {
                self.open_tab_editor();
            }
            return;
        }
        if self.feed_refresh_row(ui) {
            self.refresh_feed(FeedRefresh::Tab(tab));
        }
        ui.add_space(12.0);
        if !self.feed_grid(ui) && !self.feed_refreshing {
            ui.label(RichText::new("No recent videos from these channels yet.").color(t::dim()));
        }
    }

    /// The "All" tab: the Continue watching shelf, then every subscription's
    /// newest videos.
    fn view_all_feed(&mut self, ui: &mut Ui) {
        let resume = self.continue_watching.ready().cloned().unwrap_or_default();
        if !resume.is_empty() {
            t::section(ui, "Continue watching");
            let mut open: Option<(VideoCard, Rect)> = None;
            // Top-aligned: `horizontal_wrapped` centres each card on the row
            // so far, which dropped the second card half a card lower.
            let shelf = Layout::left_to_right(Align::Min).with_main_wrap(true);
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 0.0), shelf, |ui| {
                ui.spacing_mut().item_spacing.x = t::SPACE_4;
                for entry in resume.iter().take(6) {
                    if let Some(thumb) = self.continue_card(ui, entry, 230.0) {
                        open = Some((Self::history_card(entry), thumb));
                    }
                }
            });
            if let Some((card, rect)) = open {
                self.begin_open(card, rect);
                return;
            }
            ui.add_space(18.0);
        }

        if self.subs.is_empty() {
            self.empty_block(
                ui,
                "No subscriptions yet",
                "Open a video and press Subscribe. Your channels sync across devices.",
            );
            ui.add_space(12.0);
            ui.add_enabled_ui(!self.library_busy, |ui| {
                if t::quiet_button(ui, "Import from Google Takeout…").clicked() {
                    self.start_library_job(LibraryJob::Takeout);
                }
            });
            return;
        }

        if self.feed_refresh_row(ui) {
            self.refresh_feed(FeedRefresh::All);
        }
        ui.add_space(12.0);
        if !self.feed_grid(ui) && !self.feed_refreshing {
            ui.label(RichText::new("Nothing new right now.").color(t::dim()));
        }
    }

    /// The Refresh button, or the spinner while a refresh runs, and what the
    /// last refresh had to say. True when Refresh was pressed.
    fn feed_refresh_row(&mut self, ui: &mut Ui) -> bool {
        let mut refresh = false;
        ui.horizontal(|ui| {
            if self.feed_refreshing {
                t::spinner(ui);
                ui.label(RichText::new("Refreshing…").size(12.0).color(t::dim_2()));
            } else {
                refresh = t::quiet_button(ui, "Refresh").clicked();
                if let Some(note) = &self.feed_note {
                    ui.label(RichText::new(note).size(12.0).color(t::dim_2()));
                }
            }
        });
        refresh
    }

    /// The feed's cards, drawn from where they are kept rather than from a
    /// copy made each frame. False when there are none.
    fn feed_grid(&mut self, ui: &mut Ui) -> bool {
        let feed = std::mem::replace(&mut self.feed, Load::Idle);
        let shown = feed.ready().is_some_and(|cards| !cards.is_empty());
        if let Some(cards) = feed.ready() {
            self.video_grid(ui, cards, Grid::Other);
        }
        // Drawing a card can read the feed afresh; that newer list wins.
        if self.feed.is_idle() {
            self.feed = feed;
        }
        shown
    }

    /// "All", the user's tabs, "+", and Edit tab while a tab is shown, or
    /// Edit feed and how many channels are hidden while "All" is. The chips
    /// are the Settings page's; the row wraps when it runs out of room.
    fn feed_tab_row(&mut self, ui: &mut Ui) {
        let mut select: Option<Option<String>> = None;
        let mut open_new = false;
        let mut create = false;
        let mut cancel = false;
        let mut toggle_editor = false;
        let mut toggle_all_editor = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);
            if settings_tab_chip(ui, self.feed_tab.is_none(), "All").clicked() {
                select = Some(None);
            }
            for tab in &self.feed_tabs {
                let selected = self.feed_tab.as_deref() == Some(tab.tab_id.as_str());
                if settings_tab_chip(ui, selected, &tab.name).clicked() {
                    select = Some(Some(tab.tab_id.clone()));
                }
            }
            match &mut self.new_tab {
                Some(field) => {
                    let (enter, escape) = tab_name_input(ui, field, "New tab name", 170.0);
                    create = enter || t::accent_button(ui, "Create").clicked();
                    cancel = escape || t::quiet_button(ui, "Cancel").clicked();
                }
                None => {
                    if settings_tab_chip(ui, false, "+").hint("New tab").clicked() {
                        open_new = true;
                    }
                }
            }
            if self.feed_tab.is_some() {
                ui.add_space(6.0);
                let label = if self.tab_editor.is_some() { "Done" } else { "Edit tab" };
                toggle_editor = t::quiet_button(ui, label).clicked();
            } else if !self.subs.is_empty() {
                ui.add_space(6.0);
                let label = if self.all_editor.is_some() { "Done" } else { "Edit feed" };
                toggle_all_editor = t::quiet_button(ui, label)
                    .hint("Choose which subscriptions show in All")
                    .clicked();
                let note = match self.feed_hidden.len() {
                    0 => None,
                    1 => Some("1 channel hidden".to_string()),
                    hidden => Some(format!("{hidden} channels hidden")),
                };
                if let Some(note) = note {
                    ui.label(RichText::new(note).size(12.0).color(t::dim_2()));
                }
            }
        });
        if let Some(error) = self.new_tab.as_ref().and_then(|field| field.error.as_deref()) {
            ui.label(RichText::new(error).size(12.0).color(t::danger()));
        }

        if let Some(tab) = select {
            self.select_feed_tab(tab);
        }
        if open_new {
            self.new_tab = Some(TabNameField::focused(""));
        }
        if cancel {
            self.new_tab = None;
        } else if create {
            self.create_tab_from_row();
        }
        if toggle_editor {
            if self.tab_editor.is_some() {
                self.tab_editor = None;
            } else {
                self.open_tab_editor();
            }
        }
        if toggle_all_editor {
            if self.all_editor.is_some() {
                self.all_editor = None;
            } else {
                self.open_all_editor();
            }
        }
    }

    /// Makes the tab named in the row's "+" field, shows it and opens its
    /// channel list. A refused name stays in the field with the reason.
    fn create_tab_from_row(&mut self) {
        let Some(name) = self.new_tab.as_ref().map(|field| field.text.clone()) else {
            return;
        };
        let refused = match self.with_db(|conn| db::create_feed_tab(conn, &name)) {
            Some(Ok(tab)) => {
                self.new_tab = None;
                self.reload_feed_tabs();
                self.select_feed_tab(Some(tab.tab_id));
                self.open_tab_editor();
                return;
            }
            Some(Err(why)) => why,
            None => "The tab could not be saved".into(),
        };
        if let Some(field) = self.new_tab.as_mut() {
            field.error = Some(refused);
            field.focus = true;
        }
    }

    /// Reads the tabs again after one changed here or the library changed
    /// underneath. A shown tab that is gone falls back to "All", and an
    /// editor of a tab that is gone closes.
    fn reload_feed_tabs(&mut self) {
        self.feed_tabs = self.with_db(db::list_feed_tabs).unwrap_or_default();
        self.channel_tabs = None;
        let exists = |id: &str| self.feed_tabs.iter().any(|tab| tab.tab_id == id);
        if self.tab_editor.as_ref().is_some_and(|editor| !exists(&editor.tab_id)) {
            self.tab_editor = None;
        }
        if self.feed_tab.as_deref().is_some_and(|tab| !exists(tab)) {
            self.show_feed_tab(None);
        }
    }

    /// Shows a tab, or "All" for `None`, and remembers it on this device.
    fn select_feed_tab(&mut self, tab: Option<String>) {
        if tab == self.feed_tab {
            return;
        }
        self.show_feed_tab(tab);
        let stored = self.feed_tab.clone().unwrap_or_default();
        if let Some(Err(err)) = self.with_db(|conn| db::set_setting(conn, FEED_TAB_KEY, &stored)) {
            eprintln!("[feed] could not remember the tab: {err}");
        }
    }

    /// Shows a tab without remembering it. A tab with channels whose feed was
    /// never fetched starts a fetch of the never-fetched channels.
    fn show_feed_tab(&mut self, tab: Option<String>) {
        if self.tab_editor.as_ref().is_some_and(|editor| Some(&editor.tab_id) != tab.as_ref()) {
            self.tab_editor = None;
        }
        if tab.is_some() {
            self.all_editor = None;
        }
        self.feed_tab = tab;
        self.read_feed();
        let unfetched = match &self.feed_tab {
            Some(tab) => self.with_db(|conn| !db::unfetched_tab_channels(conn, tab).is_empty()).unwrap_or(false),
            None => false,
        };
        if unfetched {
            self.refresh_feed(FeedRefresh::Missing);
        }
    }

    /// Opens the editor of the shown tab, with the channel list read now.
    fn open_tab_editor(&mut self) {
        let Some(tab_id) = self.feed_tab.clone() else {
            return;
        };
        let Some(tab) = self.feed_tabs.iter().find(|tab| tab.tab_id == tab_id) else {
            return;
        };
        let rename = TabNameField { text: tab.name.clone(), error: None, focus: false };
        let members = self.with_db(|conn| db::list_feed_tab_channels(conn, &tab_id)).unwrap_or_default();
        let rows = picker_rows(&self.subs, &members);
        let shown = filter_picker(&rows, "");
        self.tab_editor = Some(TabEditor {
            tab_id,
            rename,
            confirm_delete: false,
            filter: String::new(),
            rows,
            shown,
        });
    }

    /// The editor of the shown tab: rename, move, delete, and its channels.
    /// Every change is saved at once; deleting a tab never unsubscribes.
    fn tab_editor_panel(&mut self, ui: &mut Ui) {
        // Taken out for the frame so the list can be drawn by `self`.
        let Some(mut editor) = self.tab_editor.take() else {
            return;
        };
        let index = self.feed_tabs.iter().position(|tab| tab.tab_id == editor.tab_id);
        let Some(index) = index else {
            return;
        };
        let last = self.feed_tabs.len() - 1;
        let current_name = self.feed_tabs[index].name.clone();
        let mut rename = false;
        let mut step = 0;
        let mut delete = false;
        let mut toggled: Vec<usize> = Vec::new();

        t::card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            t::sunken_fields(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                ui.label(RichText::new("Name").size(13.0).color(t::dim()));
                let (enter, _) = tab_name_input(ui, &mut editor.rename, "Tab name", 220.0);
                let changed = editor.rename.text.trim() != current_name;
                let clicked = |ui: &mut Ui, enabled: bool, label: &str| {
                    ui.add_enabled_ui(enabled, |ui| t::quiet_button(ui, label)).inner.clicked()
                };
                rename = clicked(ui, changed, "Rename") || (enter && changed);
                ui.add_space(12.0);
                step -= i64::from(clicked(ui, index > 0, "Move left"));
                step += i64::from(clicked(ui, index < last, "Move right"));
                ui.add_space(12.0);
                let label = if editor.confirm_delete { "Click again to delete" } else { "Delete tab" };
                if t::danger_button(ui, label)
                    .hint("Deletes the tab only. Your subscriptions stay.")
                    .clicked()
                {
                    delete = editor.confirm_delete;
                    editor.confirm_delete = true;
                }
            });
            if let Some(error) = &editor.rename.error {
                ui.label(RichText::new(error).size(12.0).color(t::danger()));
            }
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            toggled = self.channel_picker(
                ui,
                "tab-picker",
                "Channels in this tab",
                "Subscribe to channels, or use Add to tab on a channel’s page.",
                &mut editor.filter,
                &editor.rows,
                &mut editor.shown,
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Changes are saved as you tick. Removing a channel or the tab never unsubscribes.")
                    .size(11.0)
                    .color(t::dim_2()),
            );
        });

        let tab_id = editor.tab_id.clone();
        let mut added = false;
        let mut changed = false;
        let mut failed = false;
        for row_index in toggled {
            let row = &mut editor.rows[row_index];
            let saved = self.with_db(|conn| {
                db::set_feed_tab_channel(conn, &tab_id, &row.channel_id, &row.name, &row.avatar, !row.inside)
            });
            match saved {
                Some(Ok(())) => {
                    row.inside = !row.inside;
                    added |= row.inside;
                    changed = true;
                }
                Some(Err(err)) => {
                    eprintln!("[feed] could not change the tab: {err}");
                    failed = true;
                }
                None => failed = true,
            }
        }
        if failed {
            self.toast("Couldn’t save that change to the tab");
        }

        self.tab_editor = Some(editor);
        if rename {
            self.rename_shown_tab();
        }
        if step != 0 {
            match self.with_db(|conn| db::move_feed_tab(conn, &tab_id, step)) {
                Some(Ok(())) => self.reload_feed_tabs(),
                _ => self.toast("Couldn’t move the tab"),
            }
        }
        if delete {
            match self.with_db(|conn| db::delete_feed_tab(conn, &tab_id)) {
                Some(Ok(())) => {
                    self.tab_editor = None;
                    self.select_feed_tab(None);
                    self.reload_feed_tabs();
                    self.toast("Tab deleted");
                }
                _ => self.toast("Couldn’t delete the tab"),
            }
        }
        if changed {
            self.channel_tabs = None;
            self.read_feed();
        }
        if added {
            self.refresh_feed(FeedRefresh::Missing);
        }
    }

    /// The channel list of an editor: a heading with how many are ticked, the
    /// filter field, and a row per channel. `none` is what an empty list says.
    /// `id_salt` keeps each editor's scroll position its own.
    /// Returns the rows whose tick or name was clicked, as indices.
    fn channel_picker(
        &self,
        ui: &mut Ui,
        id_salt: &str,
        heading: &str,
        none: &str,
        filter: &mut String,
        rows: &[PickerRow],
        shown: &mut Vec<usize>,
    ) -> Vec<usize> {
        let mut toggled = Vec::new();
        let inside = rows.iter().filter(|row| row.inside).count();
        ui.horizontal(|ui| {
            ui.label(RichText::new(heading).font(t::semibold(13.0)));
            ui.label(RichText::new(format!("{inside} of {}", rows.len())).size(12.0).color(t::dim_2()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(filter)
                        .hint_text(RichText::new("Filter channels").color(t::dim_2()))
                        .desired_width(200.0)
                        .margin(t::FIELD_MARGIN),
                );
                if field.changed() {
                    *shown = filter_picker(rows, filter);
                }
            });
        });
        ui.add_space(6.0);
        if rows.is_empty() {
            ui.label(RichText::new(none).size(12.0).color(t::dim_2()));
        } else if shown.is_empty() {
            ui.label(RichText::new("No channel matches.").size(12.0).color(t::dim_2()));
        }
        let spacing = ui.spacing().item_spacing.y;
        tall_list(ui, 0.55)
            .id_salt(id_salt)
            .auto_shrink([false, true])
            .show_rows(ui, TAB_PICKER_ROW - spacing, shown.len(), |ui, range| {
                for &row_index in &shown[range] {
                    if self.tab_picker_row(ui, &rows[row_index]) {
                        toggled.push(row_index);
                    }
                }
            });
        toggled
    }

    /// Opens the editor of what "All" shows, with the subscriptions read now.
    fn open_all_editor(&mut self) {
        let mut rows = picker_rows(&self.subs, &[]);
        for row in &mut rows {
            row.inside = !self.feed_hidden.contains(&row.channel_id);
        }
        let shown = filter_picker(&rows, "");
        self.all_editor = Some(AllEditor { filter: String::new(), rows, shown });
    }

    /// The editor of what "All" shows: a tick per subscription. Unticking a
    /// channel leaves it out of "All" only: it stays subscribed and stays in
    /// its tabs, and ticking it shows it again. Every change is saved at once.
    fn all_editor_panel(&mut self, ui: &mut Ui) {
        // Taken out for the frame so the list can be drawn by `self`.
        let Some(mut editor) = self.all_editor.take() else {
            return;
        };
        let mut toggled: Vec<usize> = Vec::new();
        t::card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            t::sunken_fields(ui);
            toggled = self.channel_picker(
                ui,
                "all-picker",
                "Channels shown in All",
                "Subscribe to channels to choose which ones show here.",
                &mut editor.filter,
                &editor.rows,
                &mut editor.shown,
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Changes are saved as you tick. A channel you untick stays subscribed and stays in your tabs.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
        });

        let mut changed = false;
        let mut failed = false;
        for row_index in toggled {
            let row = &mut editor.rows[row_index];
            // A ticked channel is shown, so clicking its tick hides it.
            let hide = row.inside;
            match self.with_db(|conn| db::set_feed_hidden(conn, &row.channel_id, hide)) {
                Some(Ok(())) => {
                    row.inside = !row.inside;
                    changed = true;
                }
                Some(Err(err)) => {
                    eprintln!("[feed] could not change what All shows: {err}");
                    failed = true;
                }
                None => failed = true,
            }
        }
        if failed {
            self.toast("Couldn’t save that change to the feed");
        }
        self.all_editor = Some(editor);
        if changed {
            self.reload_feed_hidden();
            self.read_feed();
        }
    }

    /// Leaves a subscription out of "All" or shows it there again, from the
    /// channel's page.
    fn set_channel_hidden(&mut self, channel_id: &str, hidden: bool) {
        let saved = self.with_db(|conn| db::set_feed_hidden(conn, channel_id, hidden));
        if !matches!(saved, Some(Ok(()))) {
            if let Some(Err(err)) = saved {
                eprintln!("[feed] could not change what All shows: {err}");
            }
            self.toast("Couldn’t save that change to the feed");
            return;
        }
        self.reload_feed_hidden();
        // An open editor would show the old tick.
        self.all_editor = None;
        // The page reads it afresh when it is next shown.
        self.feed = Load::Idle;
        self.toast(if hidden { "Hidden from the All feed. You’re still subscribed." } else { "Showing in the All feed again" });
    }

    /// One channel of the editor's list: its tick, avatar and name, and
    /// "not subscribed" for a channel that is only in tabs. True when the
    /// tick or the name was clicked.
    fn tab_picker_row(&self, ui: &mut Ui, row: &PickerRow) -> bool {
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.set_height(TAB_PICKER_ROW - ui.spacing().item_spacing.y);
            let mut inside = row.inside;
            clicked |= t::checkbox(ui, &mut inside, "").changed();
            self.paint_avatar(ui, &row.name, &row.avatar, 22.0);
            let note_width = if row.subscribed { 0.0 } else { 104.0 };
            let name_width = (ui.available_width() - note_width).max(40.0);
            ui.allocate_ui_with_layout(Vec2::new(name_width, 22.0), Layout::left_to_right(Align::Center), |ui| {
                let name = t::cut_label_with(ui, RichText::new(&row.name).size(13.0), |label| label.sense(Sense::click()));
                clicked |= name.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            });
            if !row.subscribed {
                ui.label(RichText::new("not subscribed").size(11.0).color(t::dim_2()));
            }
        });
        clicked
    }

    fn rename_shown_tab(&mut self) {
        let Some((tab_id, name)) =
            self.tab_editor.as_ref().map(|editor| (editor.tab_id.clone(), editor.rename.text.clone()))
        else {
            return;
        };
        let result = match self.with_db(|conn| db::rename_feed_tab(conn, &tab_id, &name)) {
            Some(result) => result,
            None => Err("The name could not be saved".into()),
        };
        if let Some(editor) = self.tab_editor.as_mut() {
            match result {
                Ok(()) => editor.rename = TabNameField { text: name.trim().to_string(), error: None, focus: false },
                Err(why) => editor.rename.error = Some(why),
            }
        }
        self.reload_feed_tabs();
    }

    /// "Add to tab" beside Subscribe on a channel's page: a menu with a tick
    /// per tab and "New tab…". A channel need not be subscribed to: one that
    /// is only in tabs stays out of "All" and out of the subscriptions.
    fn add_to_tab_button(&mut self, ui: &mut Ui, channel_id: &str, name: &str, avatar: &str) {
        if self.channel_tabs.as_ref().is_none_or(|(id, _)| id != channel_id) {
            let tabs = self.with_db(|conn| db::feed_tabs_of_channel(conn, channel_id)).unwrap_or_default();
            self.channel_tabs = Some((channel_id.to_string(), tabs.into_iter().collect()));
        }
        let count = self.channel_tabs.as_ref().map_or(0, |(_, tabs)| tabs.len());
        let label = match count {
            0 => "Add to tab".to_string(),
            1 => "In 1 tab".to_string(),
            n => format!("In {n} tabs"),
        };
        let response = t::quiet_button(ui, &label).hint("Group this channel in a Subscriptions tab");

        let mut toggle: Option<(String, bool)> = None;
        let mut create = false;
        let mut open_field = false;
        let shown = egui::Popup::menu(&response)
            .frame(t::panel_menu_frame())
            .align(egui::RectAlign::BOTTOM_END)
            .gap(6.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(230.0);
                t::sunken_fields(ui);
                ui.label(RichText::new("Subscriptions tabs").font(t::semibold(13.0)));
                ui.add_space(4.0);
                if self.feed_tabs.is_empty() {
                    ui.label(RichText::new("No tabs yet.").size(12.0).color(t::dim_2()));
                }
                let member = self.channel_tabs.as_ref().map(|(_, tabs)| tabs);
                for tab in &self.feed_tabs {
                    let mut inside = member.is_some_and(|tabs| tabs.contains(&tab.tab_id));
                    if t::checkbox(ui, &mut inside, &tab.name).changed() {
                        toggle = Some((tab.tab_id.clone(), inside));
                    }
                }
                ui.add_space(4.0);
                ui.separator();
                match &mut self.channel_tab_name {
                    Some(field) => {
                        ui.horizontal(|ui| {
                            let (enter, _) = tab_name_input(ui, field, "New tab name", 150.0);
                            create = enter || t::accent_button(ui, "Add").clicked();
                        });
                        if let Some(error) = &field.error {
                            ui.label(RichText::new(error).size(12.0).color(t::danger()));
                        }
                    }
                    None => {
                        open_field = t::quiet_button(ui, "New tab…").clicked();
                    }
                }
            })
            .is_some();
        if !shown {
            self.channel_tab_name = None;
        } else if open_field {
            self.channel_tab_name = Some(TabNameField::focused(""));
        }

        if let Some((tab_id, inside)) = toggle {
            self.put_channel_in_tab(&tab_id, channel_id, name, avatar, inside);
        }
        if create {
            let text = self.channel_tab_name.as_ref().map(|field| field.text.clone()).unwrap_or_default();
            match self.with_db(|conn| db::create_feed_tab(conn, &text)) {
                Some(Ok(tab)) => {
                    self.channel_tab_name = None;
                    self.reload_feed_tabs();
                    self.put_channel_in_tab(&tab.tab_id, channel_id, name, avatar, true);
                }
                Some(Err(why)) => {
                    if let Some(field) = self.channel_tab_name.as_mut() {
                        field.error = Some(why);
                        field.focus = true;
                    }
                }
                None => self.toast("Couldn’t save the tab"),
            }
        }
    }

    /// Puts a channel in a tab or takes it out, from the channel's page.
    fn put_channel_in_tab(&mut self, tab_id: &str, channel_id: &str, name: &str, avatar: &str, inside: bool) {
        let saved = self.with_db(|conn| db::set_feed_tab_channel(conn, tab_id, channel_id, name, avatar, inside));
        if !matches!(saved, Some(Ok(()))) {
            if let Some(Err(err)) = saved {
                eprintln!("[feed] could not change the tab: {err}");
            }
            self.toast("Couldn’t save that change to the tab");
            return;
        }
        if let Some((_, tabs)) = self.channel_tabs.as_mut() {
            if inside {
                tabs.insert(tab_id.to_string());
            } else {
                tabs.remove(tab_id);
            }
        }
        let tab_name = self.feed_tabs.iter().find(|tab| tab.tab_id == tab_id).map(|tab| tab.name.clone());
        let tab_name = tab_name.unwrap_or_else(|| "the tab".into());
        self.toast(if inside { format!("Added to {tab_name}") } else { format!("Removed from {tab_name}") });
        // The page reads it afresh when it is next shown.
        self.feed = Load::Idle;
        if inside {
            self.refresh_feed(FeedRefresh::Missing);
        }
    }

    fn view_channel(&mut self, ui: &mut Ui, id: String) {
        let failure = match &self.channel {
            Load::Failed(err) => Some(err.clone()),
            _ => None,
        };
        let Some(channel) = self.channel.ready().cloned() else {
            if let Some(err) = failure {
                self.error_block(ui, &err, Which::Channel);
            } else {
                t::spinner(ui);
            }
            return;
        };

        let subscribed = self.subs.iter().any(|sub| sub.channel_id == id);

        // Only claim the space when there is a banner to show: an empty grey
        // 120px band read as a broken image.
        if !channel.banner.is_empty() {
            let (banner, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
            match self.thumbs.get(
                &self.ctx,
                &format!("banner-{id}"),
                channel.banner.clone(),
            ) {
                Some(texture) => {
                    egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                        .corner_radius(CornerRadius::same(t::RADIUS_CARD))
                        .paint_at(ui, banner);
                }
                None => {
                    ui.painter()
                        .rect_filled(banner, CornerRadius::same(t::RADIUS_CARD), t::panel_2());
                }
            }
            ui.add_space(10.0);
        }

        ui.horizontal(|ui| {
            self.paint_avatar(ui, &channel.name, &channel.avatar, 64.0);
            ui.vertical(|ui| {
                t::h1(ui, &channel.name);
                let mut meta = Vec::new();
                if channel.subscribers > 0 {
                    meta.push(format!("{} subscribers", t::format_compact(channel.subscribers)));
                }
                if !channel.videos.is_empty() {
                    meta.push(format!("{} recent videos", channel.videos.len()));
                }
                t::sub(ui, &meta.join(" · "));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if subscribed { "Subscribed" } else { "Subscribe" };
                let button = if subscribed {
                    t::quiet_button(ui, label)
                } else {
                    t::accent_button(ui, label)
                };
                if button.clicked() {
                    self.toggle_subscription(&id, &channel.name, &channel.avatar);
                }
                self.add_to_tab_button(ui, &id, &channel.name, &channel.avatar);
                if subscribed {
                    let hidden = self.feed_hidden.contains(&id);
                    let (label, hint) = if hidden {
                        ("Show in feed", "Show this channel’s videos in the All tab of Subscriptions again")
                    } else {
                        ("Hide from feed", "Stay subscribed, but leave this channel’s videos out of the All tab of Subscriptions")
                    };
                    if t::quiet_button(ui, label).hint(hint).clicked() {
                        self.set_channel_hidden(&id, !hidden);
                    }
                }
            });
        });

        if !channel.description.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(&channel.description).size(13.0).color(t::dim()));
        }

        // YouTube gives a channel a Podcasts tab only when it has podcasts,
        // and so does this page.
        let tab = if channel.has_podcasts { self.channel_tab } else { ChannelTab::Videos };
        if channel.has_podcasts {
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for option in ChannelTab::ALL {
                    if settings_tab_chip(ui, tab == option, option.label()).clicked() {
                        self.channel_tab = option;
                    }
                }
            });
        }
        ui.add_space(18.0);
        if tab == ChannelTab::Podcasts {
            self.channel_podcasts_tab(ui, &id);
            return;
        }
        let videos = if self.channel_videos.is_empty() {
            channel.videos.clone()
        } else {
            self.channel_videos.clone()
        };
        let has_videos = !videos.is_empty();
        self.video_grid(ui, &videos, Grid::Other);

        if has_videos {
            if self.channel_more_loading {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    t::spinner(ui);
                    ui.label(RichText::new("Loading more…").size(12.0).color(t::dim_2()));
                });
            } else if let (true, Some(token)) = (
                wants_more_page(
                    ui.clip_rect().bottom(),
                    ui.min_rect().bottom(),
                    self.channel_more_loading,
                    self.channel_next.is_some(),
                ),
                self.channel_next.clone(),
            ) {
                self.channel_more_loading = true;
                let youtube = self.youtube.clone();
                // A channel's own page leaves its name and avatar off each
                // video, so the next page is told whose uploads these are.
                let owner = ChannelCard {
                    id: id.clone(),
                    name: channel.name.clone(),
                    avatar: channel.avatar.clone(),
                    ..Default::default()
                };
                self.spawn(async move {
                    // A failed request ends the list the way the last page
                    // does, rather than asking again every frame.
                    let more = youtube
                        .channel_more(&owner, &token)
                        .await
                        .unwrap_or(Page { items: Vec::new(), next: None });
                    Msg::ChannelMore(owner.id, more)
                });
            }
        }
    }

    /// MPV-style controls that sit on the video instead of taking up another
    /// row below it. They appear while the pointer is over the picture, and
    /// stay visible when playback is paused.
    fn has_player_hud(poster: Rect) -> bool {
        poster.width() >= 280.0 && poster.height() >= 130.0
    }

    fn video_hud(
        &mut self,
        ui: &mut Ui,
        card: &VideoCard,
        poster: Rect,
        snapshot: crate::embed::Snapshot,
    ) -> Option<Rect> {
        // No transport controls over a picture that is not on screen yet; the
        // poster and its "Starting…" badge own that state.
        if !snapshot.started || !Self::has_player_hud(poster) {
            self.playback_menu_open = false;
            self.scrubbing = false;
            return None;
        }

        let inset = 14.0;
        let rect = Rect::from_min_max(
            egui::pos2(poster.left() + inset, poster.bottom() - 94.0),
            egui::pos2(poster.right() - inset, poster.bottom() - inset),
        );
        let pointer = ui.ctx().pointer_hover_pos();
        let pointer_over = pointer.is_some_and(|pos| poster.contains(pos));
        let over_hud = pointer.is_some_and(|pos| rect.contains(pos));
        let menu_open = self.playback_menu_open
            || self.bookmark_menu_open
            || self.share_menu_open
            || self.cast.menu_open
            || over_hud;
        // Show on movement over the picture, while paused, or while using the
        // menu. Resting lets them fade; resting on the controls keeps them up.
        let show = snapshot.paused
            || self.shot_path.is_some()
            || self.scrubbing
            || menu_open
            || (pointer_over
                && (self.last_pointer_move.elapsed() < Duration::from_millis(2200) || over_hud));
        let alpha = ui.ctx().animate_bool_with_time(
            egui::Id::new("video-hud-alpha"),
            show,
            0.18,
        );
        if alpha <= 0.004 {
            return None;
        }
        // A floating transport panel keeps controls legible without shading the whole picture.
        let radius = CornerRadius::same(t::RADIUS_FLOAT);
        ui.painter().rect_filled(rect, radius, t::scrim((207.0 * alpha) as u8));
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0_f32, t::media_line().gamma_multiply(alpha)), egui::StrokeKind::Inside);

        let mut hud = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("video-hud")
                .max_rect(rect.shrink2(Vec2::new(14.0, 8.0)))
                .layout(Layout::top_down(Align::Min)),
        );
        hud.set_opacity(alpha);
        hud.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);

        // A live stream has no length. With none, the bar below stays empty
        // and seeks nowhere, and the clock says LIVE instead of a time.
        let live = self.is_live(&card.id);
        let duration = if live {
            0.0
        } else if snapshot.duration > 0.0 {
            snapshot.duration
        } else {
            card.duration as f64
        };
        let fraction = if duration > 0.0 {
            (snapshot.position / duration) as f32
        } else {
            0.0
        };

        let (seek_response, seek_line, target) =
            t::progress(&mut hud, rect.width() - 28.0, fraction, 4.0, t::accent());
        self.scrubbing = seek_response.dragged();
        if let Some(target) = target {
            if duration > 0.0 {
                self.player.seek_to(target as f64 * duration);
            }
        }
        if (seek_response.hovered() || seek_response.dragged()) && duration > 0.0 {
            if let Some(pointer) = hud.ctx().pointer_hover_pos() {
                let target = ((pointer.x - seek_line.left()) / seek_line.width())
                    .clamp(0.0, 1.0) as f64;
                let label = t::format_clock(target * duration);
                let galley = hud.painter().layout_no_wrap(
                    label,
                    t::semibold(12.0),
                    t::ON_MEDIA,
                );
                let padding = Vec2::new(7.0, 3.0);
                let size = galley.size() + padding * 2.0;
                let x = (seek_line.left() + seek_line.width() * target as f32 - size.x / 2.0)
                    .clamp(rect.left() + 4.0, rect.right() - size.x - 4.0);
                let tooltip = Rect::from_min_size(
                    egui::pos2(x, seek_line.top() - size.y - 6.0),
                    size,
                );
                hud.painter().rect_filled(tooltip, CornerRadius::same(t::RADIUS), t::scrim(230));
                hud.painter()
                    .galley(tooltip.min + padding, galley, t::ON_MEDIA);
            }
        }

        // Small ticks on the seek bar mark timestamped notes, so a long
        // walkthrough shows where the useful bits are before you scrub.
        if duration > 0.0 && self.notes_for == card.id {
            let marks: Vec<f64> = self
                .notes
                .ready()
                .map(|notes| notes.iter().map(|note| note.seconds).collect())
                .unwrap_or_default();
            for seconds in marks {
                if seconds <= 0.0 || seconds >= duration {
                    continue;
                }
                let x = seek_line.left()
                    + seek_line.width() * (seconds as f32 / duration as f32).clamp(0.0, 1.0);
                hud.painter().circle_filled(egui::pos2(x, seek_line.center().y), 2.6, t::ON_MEDIA);
            }
        }

        let hud_width = hud.available_width();
        hud.add_space(3.0);
        hud.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (kind, label) = if snapshot.paused {
                (t::Icon::Play, "Play (Space)")
            } else {
                (t::Icon::Pause, "Pause (Space)")
            };
            if t::player_primary_button(ui, kind, 38.0)
                .hint(label)
                .clicked()
            {
                self.player.toggle_pause();
            }
            if hud_width >= 380.0 {
                ui.add_space(4.0);
                if t::player_icon_button(ui, t::Icon::SkipBack, 34.0)
                    .hint("Back 10 seconds (J)")
                    .clicked()
                {
                    self.seek_by(-10.0);
                }
                if t::player_icon_button(ui, t::Icon::SkipForward, 34.0)
                    .hint("Forward 10 seconds (L)")
                    .clicked()
                {
                    self.seek_by(10.0);
                }
            }

            ui.add_space(14.0);
            // The row's width, measured: play and the skips at the left, the
            // round buttons (one fewer in fullscreen) and the volume rail at
            // the right. A narrow player gives up the rail first, then the
            // length of the video, so the time itself is always whole.
            let volume_rail = hud_width >= HUD_VOLUME_WIDTH;
            // While casting the picture is on the device: no fullscreen and
            // no pop-out.
            let casting = self.player.is_casting();
            let buttons = if casting {
                5.0
            } else if self.fullscreen {
                6.0
            } else {
                7.0
            };
            let right_width = buttons * 34.0 + (buttons - 1.0) * 2.0 + if volume_rail { 74.0 } else { 0.0 };
            let left_width = 38.0 + 14.0 + if hud_width >= 380.0 { 72.0 } else { 0.0 };
            let room = (hud_width - left_width - right_width - t::SPACE_1).max(24.0);
            let whole_clock = room >= HUD_CLOCK_WIDTH;
            let mut time = egui::text::LayoutJob::default();
            time.append(
                &if live { "LIVE".to_string() } else { t::format_clock(snapshot.position) },
                0.0,
                egui::TextFormat {
                    font_id: t::semibold(13.0),
                    color: t::ON_MEDIA,
                    ..Default::default()
                },
            );
            if duration > 0.0 && whole_clock {
                time.append(
                    " / ",
                    0.0,
                    egui::TextFormat {
                        font_id: t::medium(11.0),
                        color: t::ON_MEDIA.gamma_multiply(0.65),
                        ..Default::default()
                    },
                );
                time.append(
                    &t::format_clock(duration),
                    0.0,
                    egui::TextFormat {
                        font_id: t::medium(12.0),
                        color: t::ON_MEDIA.gamma_multiply(0.75),
                        ..Default::default()
                    },
                );
            }
            ui.allocate_ui_with_layout(
                Vec2::new(room.min(112.0), 38.0),
                Layout::left_to_right(Align::Center),
                |ui| { t::cut_label_with(ui, time, |label| label.selectable(false)); },
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let full = self.fullscreen;
                let (full_icon, full_hint) = if full {
                    (t::Icon::ExitFullscreen, "Exit fullscreen (Esc)")
                } else {
                    (t::Icon::Fullscreen, "Fullscreen (F)")
                };
                if !casting
                    && t::player_icon_button(ui, full_icon, 34.0)
                        .hint(full_hint)
                        .clicked()
                {
                    self.toggle_fullscreen(ui.ctx());
                }
                if !full
                    && !casting
                    && t::player_icon_button(ui, t::Icon::PopOut, 34.0)
                        .hint("Pop out")
                        .clicked()
                {
                    self.pop_out();
                }
                self.cast_button(ui);
                let settings = t::player_icon_button(ui, t::Icon::Settings, 34.0)
                    .hint("Playback settings");
                let mut popup = egui::Popup::menu(&settings)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .align(egui::RectAlign::TOP_END)
                    .gap(34.0)
                    .frame(t::float_frame(t::RADIUS_FLOAT).inner_margin(Margin::same(16)));
                // `UNLISTD_SHOT_MENU=bookmark` opens the bookmark's menu instead,
                // and `card:<video id>` a card's.
                if self.shot_path.is_some()
                    && std::env::var("UNLISTD_SHOT_MENU")
                        .is_ok_and(|menu| {
                            !matches!(menu.trim(), "bookmark" | "bookmark-title" | "queue" | "description" | "cast")
                                && !menu.starts_with("card:")
                        })
                {
                    popup = popup.open(true);
                }
                let menu = popup.show(|ui| {
                    ui.set_width(250.0);
                    ui.spacing_mut().item_spacing = Vec2::new(t::SPACE_1, t::SPACE_1);
                    ui.spacing_mut().button_padding = Vec2::new(t::SPACE_2, t::SPACE_1);
                    ui.label(
                        RichText::new("Playback settings")
                            .font(t::semibold(14.0))
                            .color(t::text()),
                    );
                    ui.add_space(2.0);

                    let volume = self.player.volume();
                    let top = self.player.volume_max() as f32;
                    t::caption(ui, "Volume");
                    ui.horizontal(|ui| {
                        let rail = (ui.available_width() - 42.0).max(80.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(rail, 24.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                let (_, _, target) =
                                    t::progress(ui, rail, volume as f32 / top, 3.0, t::text());
                                if let Some(target) = target {
                                    self.set_volume((target * top).round() as i32);
                                }
                            },
                        );
                        t::steady_text(ui, &format!("{volume}%"), t::medium(12.0), t::dim());
                    });

                    ui.add_space(t::SPACE_2);
                    t::caption(ui, "Quality");
                    let qualities = Quality::ALL.map(Quality::label);
                    t::choice_chip_rows(ui, &qualities, |ui, index, label| {
                        let option = Quality::ALL[index];
                        if t::choice_chip(ui, self.player.quality == option, label).clicked() {
                            self.set_quality(option);
                            ui.close();
                        }
                    });

                    ui.add_space(t::SPACE_2);
                    t::caption(ui, "Speed");
                    const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                    let speeds = ["0.5×", "0.75×", "1×", "1.25×", "1.5×", "2×"];
                    t::choice_chip_rows(ui, &speeds, |ui, index, label| {
                        let preset = SPEEDS[index];
                        if t::choice_chip(ui, (self.player.speed - preset).abs() < 0.001, label).clicked() {
                            self.set_speed(preset);
                        }
                    });

                    ui.add_space(t::SPACE_2);
                    t::caption(ui, "Sleep timer");
                    const SLEEP: [u32; 5] = [0, 15, 30, 60, 999];
                    let sleeps = ["Off", "15m", "30m", "60m", "End"];
                    let active = self.sleep_end || self.sleep_minutes.is_some();
                    t::choice_chip_rows(ui, &sleeps, |ui, index, label| {
                        let choice = SLEEP[index];
                        let selected = match choice {
                            0 => !active,
                            999 => self.sleep_end,
                            minutes => self.sleep_minutes == Some(minutes),
                        };
                        if t::choice_chip(ui, selected, label).clicked() {
                            self.set_sleep(choice);
                        }
                    });

                    if self.settings.sponsor_enabled {
                        ui.add_space(t::SPACE_2);
                        t::caption(ui, "SponsorBlock");
                        let segments = self
                            .sponsor
                            .get(&card.id)
                            .and_then(|state| state.ready())
                            .cloned()
                            .unwrap_or_default();
                        if segments.is_empty() {
                            ui.label(
                                RichText::new("No skip segments for this video.")
                                    .font(t::medium(11.0))
                                    .color(t::dim_2()),
                            );
                        } else {
                            for segment in segments.iter().take(4) {
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {}–{}",
                                        segment.category,
                                        t::format_clock(segment.start),
                                        t::format_clock(segment.end)
                                    ))
                                    .font(t::medium(11.0))
                                    .color(t::dim()),
                                );
                            }
                        }
                    }
                });
                self.playback_menu_open = menu.is_some();

                self.watch_bookmark(ui, card, Some(rect));
                self.watch_share(ui, card);
                let muted = self.player.is_muted();
                let (mute_icon, mute_hint) = if muted {
                    (t::Icon::VolumeMuted, "Unmute (M)")
                } else {
                    (t::Icon::Volume, "Mute (M)")
                };
                if t::player_icon_button(ui, mute_icon, 34.0)
                    .hint(mute_hint)
                    .clicked()
                {
                    self.set_muted(!muted);
                }
                // The volume itself, beside its mute button. Without it the
                // only slider is inside the playback menu, where nobody looks.
                // Dragging it while muted unmutes, as `set_volume` does.
                let volume = self.player.volume();
                let top = self.player.volume_max() as f32;
                let shown = if muted { 0.0 } else { volume as f32 / top };
                if volume_rail {
                    let (slider, _, target) = t::progress(ui, 72.0, shown, 3.0, t::ON_MEDIA);
                    slider.hint(format!("Volume {volume}% (Up / Down)"));
                    if let Some(target) = target {
                        self.set_volume((target * top).round() as i32);
                    }
                }
            });
        });

        Some(rect)
    }

    /// The bookmark on the watch page: in the player's control bar `bar`
    /// while the video plays there, otherwise under the title.
    fn watch_bookmark(&mut self, ui: &mut Ui, card: &VideoCard, bar: Option<Rect>) {
        let saved = self.saved_ids.contains(&card.id);
        let icon = if saved { t::Icon::BookmarkCheck } else { t::Icon::Bookmark };
        let response = t::player_icon_button(ui, icon, 34.0)
            .hint(if saved { "Saved · playlists and projects" } else { "Save, or add to a playlist or project" });
        // From the control bar the menu opens clear of the whole bar, not
        // just of the button, so it never covers the controls.
        let anchor = bar.unwrap_or(response.rect);
        let place = bookmark_menu_place(self.menu_area(ui.ctx()), anchor, response.rect);
        let mut popup = egui::Popup::menu(&response)
            .frame(t::panel_menu_frame())
            .align(place.align)
            .align_alternatives(&[])
            .gap(place.gap)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        // Debug aid for captures, which cannot click the bookmark:
        // `UNLISTD_SHOT_MENU=bookmark` opens the one in the control bar,
        // `bookmark-title` the one under the title.
        let aid = if bar.is_some() { "bookmark" } else { "bookmark-title" };
        if self.shot_menu(aid) {
            popup = popup.open(true);
        }
        self.bookmark_menu_open = popup.show(|ui| self.bookmark_menu(ui, card, place.room, true)).is_some();
    }

    /// The share button in the player's control bar: the video's YouTube link
    /// to copy, from the start or from where it is now, or to open.
    fn watch_share(&mut self, ui: &mut Ui, card: &VideoCard) {
        let response = t::player_icon_button(ui, t::Icon::Share, 34.0).hint("Share");
        let popup = egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::TOP_END)
            .gap(34.0)
            .frame(t::float_frame(t::RADIUS_FLOAT).inner_margin(Margin::same(12)));
        let position = self.player.snapshot().position.max(0.0).floor() as u64;
        let link = youtube_link(&card.id);
        let shown = popup.show(|ui| {
            ui.set_width(240.0);
            ui.spacing_mut().item_spacing.y = t::SPACE_1;
            ui.label(RichText::new("Share").font(t::semibold(14.0)).color(t::text()));
            t::cut_label(ui, RichText::new(&link).size(12.0).color(t::dim()));
            ui.add_space(2.0);
            let mut copied = None;
            if t::menu_item(ui, "Copy link").clicked() {
                copied = Some(link.clone());
            }
            if position > 0
                && t::menu_item(ui, &format!("Copy link at {}", t::format_clock(position as f64))).clicked()
            {
                copied = Some(format!("{link}&t={position}s"));
            }
            if let Some(text) = copied {
                ui.ctx().copy_text(text);
                self.toast("Link copied");
                ui.close();
            }
            if t::menu_item(ui, "Open on YouTube").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&link));
                ui.close();
            }
        });
        self.share_menu_open = shown.is_some();
    }

    /// Where a menu may go: the page, below the top bar, inside the page's
    /// margins. In fullscreen there is no top bar and the page is the screen.
    fn menu_area(&self, ctx: &egui::Context) -> Rect {
        let screen = ctx.screen_rect();
        let page = self.page_rect.unwrap_or(screen);
        if self.fullscreen {
            return page;
        }
        Rect::from_min_max(egui::pos2(page.left(), page.top().max(screen.top() + t::TOP_BAR_HEIGHT)), page.max)
    }

    /// Saves or unsaves a video, with the toast that says which. The one way
    /// every save control changes Saved, so the saved ids stay in step.
    fn set_saved(&mut self, card: &VideoCard, save: bool) -> bool {
        let mut ids = std::mem::take(&mut self.saved_ids);
        let result = self.with_db(|conn| store_saved(conn, &mut ids, card, save));
        self.saved_ids = ids;
        match result {
            Some(Ok(saved)) => {
                self.saved = Load::Idle;
                self.toast(if saved { "Saved" } else { "Removed from Saved" });
                true
            }
            Some(Err(err)) => {
                eprintln!("[saved] {err}");
                self.toast("Couldn’t update Saved");
                false
            }
            None => {
                self.toast("Couldn’t update Saved");
                false
            }
        }
    }

    /// Re-reads the saved ids after the library changed underneath: a sync,
    /// an import, or a merge.
    fn reload_saved_ids(&mut self) {
        match self.with_db(db::saved_ids) {
            Some(Ok(ids)) => self.saved_ids = ids.into_iter().collect(),
            Some(Err(err)) => eprintln!("[saved] could not read the saved videos: {err}"),
            None => {}
        }
    }

    /// The bookmark's menu, on the watch page and on every card: Save or
    /// Remove, download, and the local playlists. It is a panel of its own
    /// width with room around every row, not a strip of small buttons.
    /// `room` is the most height it may take; the list of playlists scrolls
    /// within what the rest leaves of it. On the watch page (`projects`) it
    /// also adds the video to projects.
    fn bookmark_menu(&mut self, ui: &mut Ui, card: &VideoCard, room: f32, projects: bool) {
        const MARGIN: i8 = 10;
        egui::Frame::NONE.inner_margin(egui::Margin::same(MARGIN)).show(ui, |ui| {
            let top = ui.cursor().top();
            // Short of room, as under a short player in a small window, the
            // video's title and the Playlists heading go and the gaps close
            // up: the heading, the rows, a playlist and the field are what
            // the menu is for.
            let compact = room + POPUP_FRAME_ALLOWANCE < BOOKMARK_MENU_MIN_HEIGHT;
            let gap = if compact { t::SPACE_1 } else { t::SPACE_2 };
            ui.set_width(BOOKMARK_MENU_WIDTH);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, gap);
            ui.spacing_mut().button_padding = Vec2::new(14.0, 9.0);
            t::sunken_fields(ui);
            ui.label(RichText::new("Save video").font(t::semibold(15.0)));
            if !compact {
                t::cut_label(ui, RichText::new(&card.title).size(12.0).color(t::dim()));
                ui.add_space(4.0);
            }
            let saved = self.saved_ids.contains(&card.id);
            let upcoming = self.detail_upcoming && self.detail_id == card.id;
            // Rows as wide as the menu, so each is an easy target.
            ui.spacing_mut().item_spacing.y = t::SPACE_1;
            if t::menu_item(ui, if saved { "Remove from Saved" } else { "Save for later" }).clicked()
                && self.set_saved(card, !saved)
            {
                ui.close();
            }
            self.download_entry(ui, card, upcoming);
            ui.spacing_mut().item_spacing.y = gap;
            if !compact {
                ui.add_space(4.0);
            }
            ui.separator();
            if !compact {
                ui.add_space(2.0);
            }
            if projects {
                let bottom = top + room - 2.0 * f32::from(MARGIN);
                let left = bottom - ui.cursor().top() - BOOKMARK_PROJECTS_RESERVE;
                self.project_picker_panel(ui, card, compact, project_list_height(left));
                ui.separator();
                if !compact {
                    ui.add_space(2.0);
                }
            }
            self.playlist_picker_panel(ui, card, top + room - 2.0 * f32::from(MARGIN), compact);
        });
    }

    /// The save button on a card's picture or at a row's end: a click saves
    /// or unsaves at once, a right-click opens the bookmark's menu. It shows
    /// while the card is hovered or it has focus, and always once the video
    /// is saved. Returns the button's rect, which the card leaves to it: no
    /// hover preview and no opening the video from there.
    ///
    /// `card` builds the video's card; it is called only on a click or while
    /// the menu is open, so a list that stores plain rows pays nothing for
    /// it on an ordinary frame.
    fn card_save_button(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        video_id: &str,
        card_hovered: bool,
        card: impl Fn() -> VideoCard,
    ) -> Rect {
        let id = ui.id().with(("card-save", video_id));
        let response = ui
            .interact(rect, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let saved = self.saved_ids.contains(video_id);
        let menu_open = self.card_picker.as_deref() == Some(video_id);
        let visible = saved || card_hovered || response.hovered() || response.has_focus() || menu_open;
        if visible {
            let hot = response.hovered() || response.has_focus();
            let held = response.is_pointer_button_down_on();
            let strength = if held { 250 } else if hot { 235 } else { 190 };
            ui.painter().rect_filled(rect, CornerRadius::same(t::RADIUS), t::scrim(strength));
            let icon = if saved { t::Icon::BookmarkCheck } else { t::Icon::Bookmark };
            let color = if saved { t::accent_soft() } else { t::ON_MEDIA };
            let glyph = rect.width() * if held { 0.56 } else { 0.62 };
            t::paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(glyph)), &icon, color);
        }
        let response = response.hint(if saved {
            "Saved · click to remove, right-click for playlists"
        } else {
            "Save for later · right-click for playlists"
        });
        if response.clicked() {
            self.set_saved(&card(), !saved);
        }
        let mut popup =
            egui::Popup::context_menu(&response)
                .frame(t::panel_menu_frame())
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        // Debug aid for captures, which cannot right-click:
        // `UNLISTD_SHOT_MENU=card:<video id>` opens that card's menu where a
        // right-click on its save button would.
        if self.shot_path.is_some()
            && std::env::var("UNLISTD_SHOT_MENU").is_ok_and(|menu| menu.strip_prefix("card:") == Some(video_id))
        {
            popup = popup.open(true).at_position(rect.center());
        }
        // Where a right-click opened it, as egui keeps it; then the side of
        // that point with room, inside the page.
        let area = self.menu_area(ui.ctx());
        let at = egui::Popup::position_of_id(ui.ctx(), popup.get_id()).unwrap_or(rect.center());
        let point = Rect::from_center_size(area.clamp(at), Vec2::ZERO);
        let place = bookmark_menu_place(area, point, point);
        let popup = popup.at_position(point.center()).align(place.align).align_alternatives(&[]).gap(place.gap);
        let open = popup.show(|ui| self.bookmark_menu(ui, &card(), place.room, false)).is_some();
        if open {
            if !menu_open {
                self.card_picker = Some(video_id.to_string());
            }
        } else if menu_open {
            self.card_picker = None;
        }
        rect
    }

    /// The copy button on a card's picture: a click puts the video's YouTube
    /// link on the clipboard. It shows while the card is hovered or it has
    /// focus. Returns the button's rect, which the card leaves to it.
    fn card_copy_button(&mut self, ui: &mut Ui, rect: Rect, video_id: &str, card_hovered: bool) -> Rect {
        let id = ui.id().with(("card-copy", video_id));
        let response = ui
            .interact(rect, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if card_hovered || response.hovered() || response.has_focus() {
            let hot = response.hovered() || response.has_focus();
            let held = response.is_pointer_button_down_on();
            let strength = if held { 250 } else if hot { 235 } else { 190 };
            ui.painter().rect_filled(rect, CornerRadius::same(t::RADIUS), t::scrim(strength));
            let glyph = rect.width() * if held { 0.5 } else { 0.56 };
            t::paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(glyph)), &t::Icon::Copy, t::ON_MEDIA);
        }
        if response.hint("Copy the YouTube link").clicked() {
            ui.ctx().copy_text(youtube_link(video_id));
            self.toast("Link copied");
        }
        rect
    }

    fn watch_queue(&mut self, ui: &mut Ui) {
        let label = if self.queue.is_empty() {
            "Queue".to_string()
        } else {
            format!("Queue · {}", self.queue.len())
        };
        let response = t::quiet_button(ui, &label)
            .hint("Videos lined up after this one");
        let mut play: Option<usize> = None;
        let mut hovered: Option<(String, bool)> = None;
        let mut remove: Option<usize> = None;
        let mut clear = false;
        let mut popup = egui::Popup::menu(&response)
            .frame(t::panel_menu_frame())
            .align(egui::RectAlign::BOTTOM_START)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if self.shot_menu("queue") {
            popup = popup.open(true);
        }
        popup
            .show(|ui| {
                ui.set_width(330.0);
                ui.label(RichText::new("Play queue").font(t::semibold(13.0)));
                ui.label(
                    RichText::new("Play all or Queue on a playlist fills this list.")
                        .size(11.0)
                        .color(t::dim_2()),
                );
                ui.add_space(6.0);
                if self.queue.is_empty() {
                    ui.label(
                        RichText::new("Nothing queued.")
                            .size(12.0)
                            .color(t::dim_2()),
                    );
                } else {
                    // Clear queue and the autoplay switch sit under the list.
                    menu_list(ui, QUEUE_MENU_AROUND).show(ui, |ui| {
                        for (index, queued) in self.queue.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let title = t::cut_label_with(ui, RichText::new(&queued.title).size(12.0), |label| {
                                    label.sense(Sense::click())
                                });
                                if title.clicked() {
                                    play = Some(index);
                                }
                                if title.hovered() {
                                    hovered = Some((queued.id.clone(), queued.live));
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if t::remove_button(ui, "Take it out of the queue").clicked() {
                                        remove = Some(index);
                                    }
                                });
                            });
                        }
                    });
                    ui.add_space(4.0);
                    clear = t::quiet_button(ui, "Clear queue").clicked();
                }
                ui.add_space(6.0);
                let mut autoplay = self.autoplay_next;
                if t::checkbox(ui, &mut autoplay, "Autoplay queued videos")
                    .changed()
                {
                    self.autoplay_next = autoplay;
                    let value = if autoplay { "1" } else { "0" };
                    let _ = self.with_db(|conn| db::set_setting(conn, "autoplay_next", value));
                }
            });
        if let Some((id, live)) = hovered {
            self.prefetch_hover(&id, live);
        }
        if clear {
            self.queue.clear();
        }
        if let Some(index) = remove {
            if index < self.queue.len() {
                self.queue.remove(index);
            }
        }
        if clear || remove.is_some() || play.is_some() {
            self.persist_queue();
        }
        if let Some(index) = play {
            if let Some(next) = self.queue.get(index).cloned().filter(|next| !self.away_refuses(&next.id)) {
                self.queue.remove(index);
                self.persist_queue();
                // Started before the page is left, as in open_without_motion,
                // and after any card still flying open is called off, whose
                // cancelling would stop this one too.
                self.cancel_opening();
                if self.attempted.as_deref() != Some(next.id.as_str()) {
                    self.start_playback(&next);
                }
                self.navigate(Route::Watch(next.id.clone()));
            }
        }
    }

    fn watch_notes(&mut self, ui: &mut Ui, card: &VideoCard, playing_this: bool) {
        if self.notes_for != card.id {
            self.load_notes(&card.id);
        }
        let notes = self.notes.ready().cloned().unwrap_or_default();
        let label = if notes.is_empty() {
            "Notes".to_string()
        } else {
            format!("Notes · {}", notes.len())
        };
        let response = t::quiet_button(ui, &label)
            .hint("Timestamped notes for this video");
        let at = if playing_this {
            self.player.snapshot().position
        } else {
            0.0
        };
        let mut add = false;
        let mut seek: Option<f64> = None;
        let mut delete: Option<String> = None;
        egui::Popup::menu(&response)
            .frame(t::panel_menu_frame())
            .align(egui::RectAlign::BOTTOM_START)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(350.0);
                ui.label(RichText::new("Timestamped notes").font(t::semibold(13.0)));
                ui.label(
                    RichText::new("Local to this machine. Click a time to jump there.")
                        .size(11.0)
                        .color(t::dim_2()),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.note_draft)
                            .hint_text("Key behind the waterfall…")
                            .desired_width(200.0)
                            .margin(t::FIELD_MARGIN),
                    );
                    let entered =
                        field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if t::quiet_button(ui, &format!("Add at {}", t::format_clock(at))).clicked()
                        || entered
                    {
                        add = true;
                    }
                });
                ui.add_space(6.0);
                if notes.is_empty() {
                    ui.label(
                        RichText::new("No notes yet.")
                            .size(12.0)
                            .color(t::dim_2()),
                    );
                } else {
                    menu_list(ui, NOTES_MENU_AROUND).show(ui, |ui| {
                        for note in &notes {
                            ui.horizontal(|ui| {
                                if ui.link(t::format_clock(note.seconds)).clicked() {
                                    seek = Some(note.seconds);
                                }
                                t::cut_label(ui, RichText::new(&note.note).size(12.0));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        delete = Some(note.id.clone());
                                    }
                                });
                            });
                        }
                    });
                }
            });
        if add {
            let text = self.note_draft.trim().to_string();
            if !text.is_empty() {
                let _ = self.with_db(|conn| {
                    // The Notes page shows the title even when the video is in
                    // neither history nor Saved.
                    if let Err(err) = db::remember_note_video(conn, &note_video(card)) {
                        eprintln!("[notes] could not keep the video's title: {err}");
                    }
                    db::add_note(conn, &card.id, at, &text)
                });
                self.note_draft.clear();
                self.load_notes(&card.id);
                self.toast(format!("Note added at {}", t::format_clock(at)));
            }
        }
        if let Some(id) = delete {
            let _ = self.with_db(|conn| db::delete_note(conn, &id));
            self.load_notes(&card.id);
        }
        if let Some(seconds) = seek {
            if playing_this {
                self.player.seek_to(seconds);
            } else {
                self.start_playback_at(card, Some(seconds));
                self.navigate(Route::Watch(card.id.clone()));
            }
        }
    }

    // ------------------------------------------------------------------ notes

    /// Makes `video`'s note the one in the editor. The note open before it is
    /// written first, so switching videos never loses words.
    fn open_note(&mut self, video: db::NoteVideo) {
        if let Some(note) = self.note.as_mut() {
            if note.video.video_id == video.video_id {
                // The watch page learns the title after the note was opened.
                if note.video.title.is_empty() && !video.title.is_empty() {
                    note.video = video;
                }
                return;
            }
        }
        self.flush_note();
        let note = match self.with_db(|conn| db::load_note_page(conn, &video.video_id)) {
            Some(Ok(page)) => NoteEditor::new(video, page),
            Some(Err(err)) => NoteEditor::unreadable(video, format!("Couldn’t read this note: {err}")),
            None => NoteEditor::unreadable(video, "Couldn’t open the notes database".to_string()),
        };
        self.note = Some(note);
    }

    /// The same check as `open_note` without building a `NoteVideo` every
    /// frame: only when the editor holds another video, or lacks the title.
    fn open_note_for_card(&mut self, card: &VideoCard) {
        let current = self
            .note
            .as_ref()
            .is_some_and(|note| note.video.video_id == card.id && !(note.video.title.is_empty() && !card.title.is_empty()));
        if !current {
            self.open_note(note_video(card));
        }
    }

    /// Writes the note in the editor if it has edits not yet saved.
    fn flush_note(&mut self) {
        if self.note.as_ref().is_some_and(|note| note.dirty) {
            self.write_note();
        }
    }

    fn write_note(&mut self) {
        let Some(note) = self.note.as_mut() else {
            return;
        };
        let result = match self.db.lock() {
            Ok(conn) => db::save_note_page(&conn, &note.video, &note.body, &note.tags).map_err(|err| err.to_string()),
            Err(_) => Err("database lock poisoned".to_string()),
        };
        let mut warn = false;
        match &result {
            Ok(_) => {
                note.dirty = false;
                note.save = NoteSave::Saved;
            }
            Err(err) => {
                // Only the database's reason, never the note: a log line or a
                // message must not carry what the user wrote.
                eprintln!("[notes] could not save a note: {err}");
                // A note no longer on screen has no status line to show this.
                warn = !note.shown && !matches!(note.save, NoteSave::Failed(_));
                note.save = NoteSave::Failed(format!("Couldn’t save: {err}"));
                // Tried again after another pause, not on every frame.
                note.edited = Instant::now();
            }
        }
        if warn {
            self.toast("Couldn’t save your note. UnlistD keeps trying.");
        }
        if result.is_ok() && self.route == Route::Notes {
            self.reload_notes_page();
        }
    }

    /// Once a frame, after the page was drawn: saves the note after a pause in
    /// the typing, or at once when it was not drawn this frame because another
    /// page or video took its place. A note left with nothing unsaved is let go.
    fn tick_note(&mut self, ctx: &egui::Context) {
        let Some(note) = self.note.as_mut() else {
            return;
        };
        let leaving = !note.shown;
        note.shown = false;
        let failed = matches!(note.save, NoteSave::Failed(_));
        let idle = note.edited.elapsed();
        // A failed write is retried after the pause even when leaving, so a
        // broken database is not hammered every frame.
        let due = notes::should_save(note.dirty, idle, leaving && !failed);
        if note.dirty && !due {
            ctx.request_repaint_after(notes::AUTOSAVE_DELAY.saturating_sub(idle));
        }
        if due {
            self.write_note();
        }
        if leaving && self.note.as_ref().is_some_and(|note| !note.dirty) {
            self.note = None;
        }
    }

    /// A link clicked in a note: a YouTube video opens here, a web page in the
    /// browser, and anything else not at all.
    fn follow_note_link(&mut self, url: &str) {
        match notes::classify_link(url) {
            LinkAction::Browser => self.ctx.open_url(egui::OpenUrl::new_tab(url)),
            LinkAction::InApp { video_id, seconds } => {
                let card = self
                    .find_card(&video_id)
                    .unwrap_or_else(|| Self::stored_card(&video_id, "", "", "", 0));
                self.open_video_at(&card, seconds);
            }
            LinkAction::Refused => self.toast("Only web links open from a note"),
        }
    }

    /// Opens a video from the notes, at `at` seconds or its resume point. The
    /// video already playing just seeks.
    fn open_video_at(&mut self, card: &VideoCard, at: Option<f64>) {
        if self.away_refuses(&card.id) {
            return;
        }
        let playing = self.player.now().is_some_and(|now| now.video_id == card.id);
        if playing && self.route == Route::Watch(card.id.clone()) {
            if let Some(seconds) = at {
                self.player.seek_to(seconds);
            }
            return;
        }
        self.flush_note();
        if playing {
            if let Some(seconds) = at {
                self.player.seek_to(seconds);
            }
        } else {
            self.start_playback_at(card, at);
        }
        self.navigate(Route::Watch(card.id.clone()));
    }

    /// The Notes page, with `video_id`'s notes open when it has any.
    fn show_all_notes(&mut self, video_id: Option<&str>) {
        self.flush_note();
        self.notes_page.selected = video_id.map(str::to_string);
        self.notes_page.delete_armed = false;
        if self.route == Route::Notes {
            self.reload_notes_page();
        } else {
            self.navigate(Route::Notes);
        }
    }

    /// The watch page's note: a "Write a note" button while the video has no
    /// note, and the editor once it has one or the button was pressed, with
    /// the video's moment notes under it.
    fn watch_note_panel(&mut self, ui: &mut Ui, card: &VideoCard, playing_this: bool) {
        self.open_note_for_card(card);
        let Some(mut note) = self.note.take() else {
            return;
        };
        note.shown = true;
        let moments = if self.notes_for == card.id {
            self.notes.ready().map(Vec::as_slice).unwrap_or_default()
        } else {
            &[]
        };
        let mut all_notes = false;
        let mut link = None;
        let mut seek = None;
        let mut delete = None;
        if !note.open && note.is_empty() && !note.dirty {
            ui.horizontal(|ui| {
                let write = t::quiet_button(ui, "Write a note")
                    .hint("A Markdown note for this video, kept on this machine");
                if write.clicked() {
                    note.open = true;
                    note.view = NoteView::Edit;
                    note.focus = true;
                }
                if ui.link(RichText::new("All notes").size(13.0).color(ui.visuals().hyperlink_color)).clicked() {
                    all_notes = true;
                }
            });
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Notes").font(t::semibold(17.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.link(RichText::new("All notes").size(13.0).color(ui.visuals().hyperlink_color)).clicked() {
                        all_notes = true;
                    }
                });
            });
            ui.add_space(6.0);
            t::panel_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                link = draw_note(ui, &mut note);
                if !moments.is_empty() {
                    ui.add_space(14.0);
                    (seek, delete) = moment_rows(ui, moments);
                }
            });
        }
        self.note = Some(note);
        if let Some(id) = delete {
            let _ = self.with_db(|conn| db::delete_note(conn, &id));
            self.load_notes(&card.id);
        }
        if let Some(seconds) = seek {
            if playing_this {
                self.player.seek_to(seconds);
            } else {
                self.start_playback_at(card, Some(seconds));
            }
        }
        if let Some(url) = link {
            self.follow_note_link(&url);
        } else if all_notes {
            self.show_all_notes(Some(&card.id));
        }
    }

    /// Reads the Notes page's list again, keeping the search, the tag filters
    /// and the open note.
    fn reload_notes_page(&mut self) {
        let read = self.with_db(db::list_noted_videos);
        let editing = self.note.as_ref().map(|note| note.video.video_id.as_str());
        let page = &mut self.notes_page;
        match read {
            Some(Ok(list)) => page.set_rows(list),
            Some(Err(err)) => page.rows = Load::Failed(format!("Couldn’t read your notes: {err}")),
            None => page.rows = Load::Failed("Couldn’t open the notes database".to_string()),
        }
        let found = page
            .selected
            .as_deref()
            .and_then(|id| page.row(id))
            .map(|row| row.item.video.clone());
        match found {
            Some(video) => page.selected_video = Some(video),
            // A note emptied while it is open drops out of the list; it stays
            // open so the next words have somewhere to go.
            None if page.selected_video.is_some() && page.selected.as_deref() == editing => {}
            None => {
                page.selected = None;
                page.selected_video = None;
            }
        }
        self.load_note_moments();
    }

    fn load_note_moments(&mut self) {
        let moments = match self.notes_page.selected.as_deref() {
            Some(id) => self.with_db(|conn| db::list_notes(conn, id)).unwrap_or_default(),
            None => Vec::new(),
        };
        self.notes_page.moments = moments;
    }

    fn select_note(&mut self, video_id: Option<&str>) {
        if self.notes_page.selected.as_deref() == video_id {
            return;
        }
        self.flush_note();
        let page = &mut self.notes_page;
        page.delete_armed = false;
        page.selected = video_id.map(str::to_string);
        page.selected_video = video_id.and_then(|id| page.row(id)).map(|row| row.item.video.clone());
        self.load_note_moments();
    }

    fn view_notes(&mut self, ui: &mut Ui) {
        t::h1(ui, "Notes");
        t::sub(ui, "Markdown notes and moments for any video · kept on this machine");
        ui.add_space(14.0);
        match &self.notes_page.rows {
            Load::Idle | Load::Loading => {
                t::spinner(ui);
                return;
            }
            Load::Failed(err) => {
                ui.label(RichText::new(err).size(13.0).color(t::danger()));
                return;
            }
            Load::Ready(rows) if rows.is_empty() && self.notes_page.selected_video.is_none() => {
                self.empty_block(
                    ui,
                    "No notes yet",
                    "Open a video and press “Write a note” under it for a Markdown note, or use its Notes \
                     button to pin a line to a moment. Every video you write about gathers here.",
                );
                return;
            }
            Load::Ready(_) => {}
        }

        let width = ui.available_width();
        let wide = width >= NOTES_TWO_PANE_WIDTH;
        // Taken out for the frame and put back, so the open video is not
        // cloned on every frame.
        let selected = self.notes_page.selected_video.take();
        let action = match (&selected, wide) {
            (Some(video), false) => {
                let mut back = false;
                if ui.link(RichText::new("← All notes").size(13.0).color(ui.visuals().hyperlink_color)).clicked() {
                    back = true;
                }
                ui.add_space(10.0);
                let action = self.note_detail(ui, video);
                if back { Some(NoteDetailAction::Back) } else { action }
            }
            (_, false) => {
                self.notes_list(ui);
                None
            }
            (selected, true) => {
                let list_width = (width * 0.42).clamp(340.0, 440.0);
                let mut action = None;
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(Vec2::new(list_width, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(list_width);
                        self.notes_list(ui);
                    });
                    ui.add_space(20.0);
                    let rest = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(rest, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(rest);
                        match selected {
                            Some(video) => action = self.note_detail(ui, video),
                            None => {
                                t::panel_frame().show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(RichText::new("Pick a video").font(t::semibold(15.0)));
                                    ui.label(
                                        RichText::new("Its Markdown note, tags and moments open here.")
                                            .size(12.0)
                                            .color(t::dim_2()),
                                    );
                                });
                            }
                        }
                    });
                });
                action
            }
        };
        // Selecting a row this frame chose another video; that one stays.
        if self.notes_page.selected_video.is_none()
            && self.notes_page.selected.as_deref() == selected.as_ref().map(|video| video.video_id.as_str())
        {
            self.notes_page.selected_video = selected;
        }
        if let Some(action) = action {
            self.note_detail_action(action);
        }
    }

    /// The search field, the tag filters and the rows.
    fn notes_list(&mut self, ui: &mut Ui) {
        let page = &mut self.notes_page;
        let search = ui.add(
            egui::TextEdit::singleline(&mut page.query)
                .id_salt("notes-search")
                .hint_text("Search notes, titles, channels and tags")
                .desired_width(f32::INFINITY)
                .margin(t::FIELD_MARGIN),
        );
        if search.changed() {
            page.refilter();
        }
        if !page.all_tags.is_empty() {
            ui.add_space(8.0);
            let mut toggle = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for tag in &page.all_tags {
                    let on = page.tags_on.iter().any(|wanted| wanted.eq_ignore_ascii_case(tag));
                    if t::choice_chip(ui, on, tag).clicked() {
                        toggle = Some(tag.clone());
                    }
                }
            });
            if let Some(tag) = toggle {
                page.toggle_tag(tag);
            }
        }
        ui.add_space(10.0);

        let Load::Ready(rows) = &self.notes_page.rows else {
            return;
        };
        let shown_empty = self.notes_page.shown.is_empty();
        if shown_empty {
            let filtered = !self.notes_page.query.is_empty() || !self.notes_page.tags_on.is_empty();
            if filtered {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("No notes match.").size(13.0).color(t::dim()));
                    if t::quiet_button(ui, "Clear search and filters").clicked() {
                        self.notes_page.query.clear();
                        self.notes_page.tags_on.clear();
                        self.notes_page.refilter();
                    }
                });
            } else {
                ui.label(RichText::new("No notes match.").size(13.0).color(t::dim()));
            }
            return;
        }
        let shown = &self.notes_page.shown;
        ui.label(
            RichText::new(if shown.len() == 1 { "1 video".to_string() } else { format!("{} videos", shown.len()) })
                .size(12.0)
                .color(t::dim_2()),
        );
        ui.add_space(4.0);
        let selected = self.notes_page.selected.as_deref();
        let mut clicked = None;
        for &index in shown {
            let Some(row) = rows.get(index) else {
                continue;
            };
            let is_selected = selected == Some(row.item.video.video_id.as_str());
            if self.note_row(ui, row, is_selected).clicked() {
                clicked = Some(index);
            }
        }
        if let Some(index) = clicked {
            let id = self.notes_page.row_at(index).map(|row| row.item.video.video_id.clone());
            self.select_note(id.as_deref());
        }
    }

    /// One video on the Notes page: thumbnail, title, channel, how many moment
    /// notes and when last edited, the note's first line and its tags.
    fn note_row(&self, ui: &mut Ui, row: &NotesRow, selected: bool) -> egui::Response {
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, NOTE_ROW_HEIGHT), Sense::click());
        if selected || response.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(t::RADIUS),
                if selected { t::panel_3() } else { t::panel_2() },
            );
        }
        let thumb = Rect::from_min_size(
            egui::pos2(rect.left() + 8.0, rect.center().y - 33.0),
            Vec2::new(118.0, 66.0),
        );
        self.paint_thumb(ui, thumb, &row.item.video.video_id, "mq");
        // The lines are centred on the thumbnail, so a row with only a title
        // and a meta line does not hang from the top. Heights are the line
        // heights of the sizes below, with their spacing.
        let mut lines = 17.0 + 3.0 + 15.0;
        if !row.excerpt.is_empty() {
            lines += 3.0 + 16.0;
        }
        if !row.item.tags.is_empty() {
            lines += 3.0 + 20.0;
        }
        let top = (rect.center().y - lines / 2.0).max(rect.top() + 4.0);
        let text = Rect::from_min_max(
            egui::pos2(thumb.right() + 12.0, top),
            egui::pos2(rect.right() - 10.0, rect.bottom() - 4.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(text).layout(Layout::top_down(Align::Min)));
        child.spacing_mut().item_spacing.y = 3.0;
        let title = if row.item.video.title.is_empty() { &row.item.video.video_id } else { &row.item.video.title };
        let fixed = |label: egui::Label| label.selectable(false);
        t::cut_label_with(&mut child, RichText::new(title).size(14.0).color(t::text()), fixed);
        t::cut_label_with(&mut child, RichText::new(&row.meta).size(11.3).color(t::dim_2()), fixed);
        if !row.excerpt.is_empty() {
            t::cut_label_with(&mut child, RichText::new(&row.excerpt).size(12.0).color(t::dim()), fixed);
        }
        if !row.item.tags.is_empty() {
            child.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for tag in &row.item.tags {
                    tag_label(ui, tag);
                }
            });
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// The open video's notes: its title, Open video and Delete notes, the
    /// Markdown note with its tags, and the moment notes.
    fn note_detail(&mut self, ui: &mut Ui, video: &db::NoteVideo) -> Option<NoteDetailAction> {
        if self.note.as_ref().map(|note| note.video.video_id.as_str()) != Some(video.video_id.as_str()) {
            self.open_note(video.clone());
        }
        let Some(mut note) = self.note.take() else {
            return None;
        };
        note.shown = true;
        // Every page's text fields sit on a panel here, so they take the
        // darker fill, as on the Settings page.
        let mut action = None;
        let armed = self.notes_page.delete_armed;
        let moments = &self.notes_page.moments;
        t::panel_frame().inner_margin(Margin::same(18)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = if video.title.is_empty() { video.video_id.as_str() } else { video.title.as_str() };
            ui.add(egui::Label::new(RichText::new(title).font(t::semibold(18.0))).wrap());
            if !video.channel_name.is_empty() {
                ui.label(RichText::new(&video.channel_name).size(13.0).color(t::dim()));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if t::accent_button(ui, "Open video").clicked() {
                    action = Some(NoteDetailAction::Open(None));
                }
                if armed {
                    if t::danger_button(ui, "Delete all notes for this video").clicked() {
                        action = Some(NoteDetailAction::DeleteAll);
                    }
                    if t::quiet_button(ui, "Cancel").clicked() {
                        action = Some(NoteDetailAction::Disarm);
                    }
                } else if t::danger_button(ui, "Delete notes").clicked() {
                    action = Some(NoteDetailAction::Arm);
                }
            });
            ui.add_space(16.0);
            if let Some(url) = draw_note(ui, &mut note) {
                action = Some(NoteDetailAction::Link(url));
            }
            ui.add_space(18.0);
            if moments.is_empty() {
                ui.label(RichText::new("Moments").font(t::semibold(14.0)));
                ui.label(
                    RichText::new("None yet. On the video's page, the Notes button pins a line to the current moment.")
                        .size(12.0)
                        .color(t::dim_2()),
                );
            } else {
                let (seek, delete) = moment_rows(ui, moments);
                if let Some(seconds) = seek {
                    action = Some(NoteDetailAction::Open(Some(seconds)));
                }
                if let Some(id) = delete {
                    action = Some(NoteDetailAction::DeleteMoment(id));
                }
            }
        });
        self.note = Some(note);
        action
    }

    fn note_detail_action(&mut self, action: NoteDetailAction) {
        let Some(video) = self.notes_page.selected_video.clone() else {
            return;
        };
        match action {
            NoteDetailAction::Back => self.select_note(None),
            NoteDetailAction::Arm => self.notes_page.delete_armed = true,
            NoteDetailAction::Disarm => self.notes_page.delete_armed = false,
            NoteDetailAction::Link(url) => self.follow_note_link(&url),
            NoteDetailAction::Open(at) => {
                let card = self.find_card(&video.video_id).unwrap_or_else(|| {
                    Self::stored_card(&video.video_id, &video.title, &video.channel_id, &video.channel_name, 0)
                });
                self.open_video_at(&card, at);
            }
            NoteDetailAction::DeleteMoment(id) => {
                if let Some(Err(err)) = self.with_db(|conn| db::delete_note(conn, &id)) {
                    eprintln!("[notes] could not delete a moment note: {err}");
                    self.toast("Couldn’t delete that note");
                }
                if self.notes_for == video.video_id {
                    self.notes_for.clear();
                }
                self.reload_notes_page();
            }
            NoteDetailAction::DeleteAll => {
                match self.with_db(|conn| db::delete_video_notes(conn, &video.video_id)) {
                    Some(Ok(())) => {
                        // Dropped without writing: what it holds was just deleted.
                        if self.note.as_ref().is_some_and(|note| note.video.video_id == video.video_id) {
                            self.note = None;
                        }
                        if self.notes_for == video.video_id {
                            self.notes_for.clear();
                        }
                        self.notes_page.selected = None;
                        self.notes_page.selected_video = None;
                        self.notes_page.delete_armed = false;
                        self.reload_notes_page();
                        self.toast("Notes deleted");
                    }
                    Some(Err(err)) => {
                        eprintln!("[notes] could not delete a video's notes: {err}");
                        self.toast("Couldn’t delete these notes");
                    }
                    None => self.toast("Couldn’t open the notes database"),
                }
            }
        }
    }

    fn watch_chapters(&mut self, ui: &mut Ui, card: &VideoCard) {
        let chapters = self.chapters.clone();
        t::section(ui, "Chapters");
        let mut seek: Option<i64> = None;
        t::panel_frame()
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                tall_list(ui, 0.4).show(ui, |ui| {
                    for chapter in &chapters {
                        ui.horizontal(|ui| {
                            // One column for the times, so the titles share
                            // a left edge however long the video.
                            let time = ui.allocate_ui_with_layout(
                                Vec2::new(CHAPTER_TIME_WIDTH, 18.0),
                                Layout::left_to_right(Align::Center),
                                |ui| ui.link(t::format_clock(chapter.seconds as f64)).clicked(),
                            );
                            if time.inner {
                                seek = Some(chapter.seconds);
                            }
                            t::cut_label(ui, RichText::new(&chapter.title).size(12.0));
                        });
                    }
                });
            });
        if let Some(seconds) = seek {
            let playing = self
                .player
                .now()
                .map(|now| now.video_id == card.id)
                .unwrap_or(false);
            if playing {
                self.player.seek_to(seconds as f64);
            } else {
                self.start_playback_at(card, Some(seconds as f64));
                self.navigate(Route::Watch(card.id.clone()));
            }
        }
    }

    fn watch_summary(&mut self, ui: &mut Ui, card: &VideoCard) {
        let current = self.summary_for == card.id;
        let ready = if current {
            self.summary.ready().cloned()
        } else {
            None
        };
        let loading = current && matches!(self.summary, Load::Loading);
        let failed = if current {
            match &self.summary {
                Load::Failed(err) => Some(err.clone()),
                _ => None,
            }
        } else {
            None
        };

        ui.horizontal_wrapped(|ui| {
            let label = if ready.is_some() {
                "Regenerate summary"
            } else {
                "Summarize with AI"
            };
            if t::quiet_button(ui, label).clicked() {
                // A cached summary from an earlier session should open without
                // spending the user's credits again.
                self.open_summary(card, ready.is_some());
            }
            if loading {
                t::spinner(ui);
                ui.label(
                    RichText::new("Reading the captions…")
                        .size(11.0)
                        .color(t::dim_2()),
                );
            }
            if let Some(text) = &ready {
                if t::quiet_button(ui, "Copy").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                if t::quiet_button(ui, if self.summary_open { "Hide" } else { "Show" }).clicked()
                {
                    self.summary_open = !self.summary_open;
                }
            }
            if !self.settings.ai_enabled {
                ui.label(
                    RichText::new("Off · enable in Settings → AI summaries")
                        .size(11.0)
                        .color(t::dim_2()),
                );
            }
        });


        if let Some(err) = failed {
            ui.add_space(6.0);
            ui.label(RichText::new(err).size(12.0).color(t::danger()));
            if t::quiet_button(ui, "Open AI settings").clicked() {
                self.open_settings(SettingsLink::AiSummaries);
            }
        }

        if self.summary_open && current {
            if let Some(text) = ready
                .or_else(|| self.with_db(|conn| db::load_summary(conn, &card.id)).flatten())
            {
                ui.add_space(6.0);
                t::panel_frame()
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        tall_list(ui, 0.6).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(text).size(12.3)).wrap(),
                            );
                        });
                    });
            }
        }

    }

    /// The conversation about this video: every turn so far, kept on this
    /// device, and a field for the next one. The model gets the whole
    /// conversation with the transcript each time.
    fn watch_chat(&mut self, ui: &mut Ui, card: Option<&VideoCard>, project: Option<&str>) {
        let scope = project.or_else(|| card.map(|card| card.id.as_str())).expect("chat scope");
        let thread = self.chat_thread_picker(ui, scope);
        if self.chat_for != thread {
            let previous = std::mem::replace(&mut self.chat_for, thread.clone());
            self.chat_drafts.insert(previous, std::mem::take(&mut self.ai_prompt));
            self.ai_prompt = self.chat_drafts.remove(&thread).unwrap_or_default();
            self.chat = self.with_db(|conn| db::chat_messages(conn, &thread)).unwrap_or_default();
            self.chat_error = self.chat_failed.get(&thread).cloned();
        }
        ui.label(self.effective_ai_model());
        ui.add_space(10.0);
        let mut jump = None;
        let mut saved_draft = false;
        {
            t::panel_frame().inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let height = (ui.available_height() - 185.0).clamp(80.0, if project.is_some() && card.is_none() { 420.0 } else { f32::MAX });
                egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false])
                    .id_salt(("video-chat", &thread)).stick_to_bottom(true).show(ui, |ui| {
                    if self.chat.is_empty() {
                        ui.label(if project.is_some() { "Ask about videos in this project." } else { "Ask about this video." });
                    }
                    for turn in &self.chat {
                        let you = turn.role == "user";
                        ui.label(
                            RichText::new(if you { "You" } else if turn.role == "stopped" { "AI · stopped" } else { "AI" })
                                .font(t::semibold(11.5))
                                .color(if you { t::dim() } else { t::accent_soft() }),
                        );
                        ui.add(egui::Label::new(RichText::new(&turn.content).size(12.3)).wrap().selectable(true));
                        if !you {
                            ui.horizontal(|ui| {
                                if ui.link("Copy reply").clicked() {
                                    ui.ctx().copy_text(turn.content.clone());
                                }
                                if let Some(project) = project {
                                    if ui.link("Save draft").clicked() {
                                        saved_draft |= matches!(self.with_db(|conn| conn.execute(
                                            "INSERT INTO watch_project_drafts(project, body) VALUES (?1, ?2)",
                                            rusqlite::params![project, turn.content],
                                        )), Some(Ok(_)));
                                    }
                                }
                            });
                            if turn.role == "assistant" {
                                if let Some(target) = self.chat_source_links(ui, &turn.content, card, project) {
                                    jump = Some(target);
                                }
                            }
                        }
                        ui.add_space(8.0);
                    }
                    if let Some(partial) = self.chat_partial.get(&thread) {
                        ui.add(egui::Label::new(partial).wrap().selectable(true));
                    }
                });
            });
            ui.add_space(6.0);
        }
        if saved_draft {
            self.projects.invalidate_details();
            ui.ctx().request_repaint();
        }
        if let Some((source, seconds)) = jump {
            let source_card = self.find_card(&source)
                .or_else(|| project.and_then(|project| self.project_card(project, &source)))
                .unwrap_or_else(|| Self::stored_card(&source, "", "", "", 0));
            self.open_video_at(&source_card, Some(seconds as f64));
        }
        // Only while a chat has turns does the notice need its destination.
        if !self.chat.is_empty() {
            let current = crate::summary::chat_owner(self.settings.ai_provider, &self.settings.ai_endpoint);
            if self.chat.iter().any(|turn| turn.provider != current) {
                ui.label(
                    RichText::new("Turns asked of another provider or address stay here and are not sent to this one.")
                        .size(11.0)
                        .color(t::dim_2()),
                );
                ui.add_space(4.0);
            }
        }
        if !self.settings.ai_enabled || !(self.settings.has_ai_key || !self.settings.ai_key.trim().is_empty()
            || self.using_chatgpt()
            || (self.settings.ai_provider == crate::summary::Provider::OpenRouter && self.openrouter_session_key.is_some()))
        {
            if ui.link("Open AI settings").clicked() {
                self.open_settings(SettingsLink::AiSummaries);
            }
            return;
        }
        let mut send = false;
        ui.vertical(|ui| {
            let field = egui::ScrollArea::vertical()
                .id_salt(("chat-composer-scroll", &thread))
                .max_height(78.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.ai_prompt)
                            .id_salt(("chat-draft", &thread))
                            .margin(t::FIELD_MARGIN)
                            .desired_rows(3)
                            .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
                            .hint_text(if self.chat.is_empty() {
                                if project.is_some() { "Ask about this project" } else { "Ask about this video" }
                            } else {
                                "Ask a follow-up"
                            })
                            .desired_width(ui.available_width()),
                    )
                }).inner;
            let enter = field.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter) && !input.modifiers.shift);
            let waiting = self.chat_waiting.contains_key(&thread);
            if (t::quiet_button(ui, "Send").clicked() || enter) && !waiting {
                send = true;
            }
            if !self.chat.is_empty() && t::quiet_button(ui, "Clear").clicked() {
                match self.with_db(|conn| db::clear_chat(conn, &thread)) {
                    Some(Ok(())) => {
                        self.chat.clear();
                        self.chat_error = None;
                        self.stop_chat(&thread);
                        self.chat_failed.remove(&thread);
                        self.chat_partial.remove(&thread);
                    }
                    _ => self.chat_error = Some("Couldn’t clear this chat; it is still saved.".into()),
                }
            }
        });
        if self.chat_waiting.contains_key(&thread) {
            ui.horizontal(|ui| {
                t::spinner(ui);
                ui.label(RichText::new("Thinking…").size(11.0).color(t::dim_2()));
                if ui.button("Stop").clicked() {
                    self.stop_chat(&thread);
                    if let Some(content) = self.chat_partial.remove(&thread) {
                        let provider = self.chat.last().map(|turn| turn.provider.clone()).unwrap_or_default();
                        let turn = db::ChatMessage { provider, role: "stopped".into(), content };
                        if matches!(self.with_db(|conn| db::add_chat_message(conn, &thread, &turn)), Some(Ok(()))) {
                            self.chat.push(turn);
                        }
                    }
                    self.chat_failed.insert(thread.clone(), "Stopped".into());
                    self.chat_error = Some("Stopped".into());
                }
            });
        }
        if let Some(err) = &self.chat_error {
            ui.label(RichText::new(err).size(12.0).color(t::danger()));
        }
        let retry = (self.chat_failed.contains_key(&thread) || self.chat_error.as_deref() == Some("Stopped"))
            && !self.chat_waiting.contains_key(&thread)
            && ui.button("Retry last message").clicked();
        if send || retry {
            self.send_chat(card, project, &thread, retry);
        }
    }

    /// The comments under the video, from the moment its watch page has said
    /// whether there are any to load.
    fn watch_comments(&mut self, ui: &mut Ui, id: &str) {
        if self.comments_for != id {
            return;
        }
        t::section(ui, "Comments");
        let Some(comments) = &self.comments else {
            let note = if self.comments_changed { unlistd_youtube::parse::CHANGED } else { "Comments are turned off" };
            ui.label(RichText::new(note).size(13.0).color(t::dim()));
            return;
        };
        if comments.items.is_empty() && comments.next.is_none() {
            ui.label(RichText::new("No comments yet").size(13.0).color(t::dim()));
        }
        // What the user asked for in this frame: the replies of a comment,
        // and the list that should load its next page.
        let mut opened = None;
        let mut more = None;
        for comment in &comments.items {
            comment_row(ui, comment);
            let replies = self.replies.get(&comment.id);
            if replies.is_some() || comment.replies.is_some() {
                ui.indent(("replies", &comment.id), |ui| match (replies, &comment.replies) {
                    (Some(replies), _) => {
                        for reply in &replies.items {
                            comment_row(ui, reply);
                        }
                        if comments_footer(ui, replies, "Loading replies…", "Show more replies") {
                            more = Some(Some(comment.id.clone()));
                        }
                    }
                    (None, Some(token)) => {
                        let label = if comment.reply_count.is_empty() {
                            "Show replies".to_string()
                        } else {
                            format!("Show replies ({})", comment.reply_count)
                        };
                        if ui.link(RichText::new(label).size(12.0)).clicked() {
                            opened = Some((comment.id.clone(), token.clone()));
                        }
                    }
                    (None, None) => {}
                });
            }
            ui.add_space(8.0);
        }
        if comments_footer(ui, comments, "Loading comments…", "Load more") {
            more = Some(None);
        }
        if let Some((comment, token)) = opened {
            self.replies.insert(comment.clone(), CommentList::starting(token));
            more = Some(Some(comment));
        }
        if let Some(parent) = more {
            self.load_comments(parent);
        }
    }

    fn open_summary(&mut self, card: &VideoCard, force: bool) {
        if !self.settings.ai_enabled {
            self.toast("AI summaries are off. Turn them on in Settings.");
            self.open_settings(SettingsLink::AiSummaries);
            return;
        }
        let Some(config) = self.ai_config() else {
            self.toast("Add an API key in Settings → AI summaries.");
            self.open_settings(SettingsLink::AiSummaries);
            return;
        };
        if !force {
            if let Some(cached) = self
                .with_db(|conn| db::load_summary(conn, &card.id))
                .flatten()
            {
                self.summary_for = card.id.clone();
                self.summary = Load::Ready(cached);
                self.summary_open = true;
                return;
            }
        }
        self.summary_for = card.id.clone();
        self.summary = Load::Loading;
        self.summary_open = true;
        let youtube = self.youtube.clone();
        let db_handle = self.db.clone();
        let id = card.id.clone();
        let title = card.title.clone();
        let channel = card.channel_name.clone();
        self.spawn(async move {
            let result = crate::summary::summarize(&youtube, &config, &id, &title, &channel).await;
            if let Ok(text) = &result {
                if let Ok(conn) = db_handle.lock() {
                    let _ = db::save_summary(&conn, &id, text, &config.model);
                }
            }
            Msg::Summary(id, result)
        });
    }

    /// Adds what the user typed to the video's chat, stores it, and asks the
    /// provider with the whole conversation. The answer is stored too.
    fn stop_chat(&mut self, thread: &str) {
        if let Some(task) = self.chat_tasks.remove(thread) {
            task.abort();
        }
        self.chat_waiting.remove(thread);
        *self.chat_conversation.entry(thread.to_owned()).or_default() += 1;
    }

    fn send_chat(&mut self, card: Option<&VideoCard>, project: Option<&str>, thread: &str, retry: bool) {
        let Some(config) = self.ai_config() else {
            self.open_settings(SettingsLink::AiSummaries);
            return;
        };
        let owner = crate::summary::chat_owner(config.provider, &config.endpoint);
        let mut history: Vec<_> = self.chat.iter().filter(|turn| turn.provider == owner && turn.role != "stopped").cloned().collect();
        let request = if retry {
            let Some(turn) = history.pop().filter(|turn| turn.role == "user") else { return };
            turn.content
        } else {
            self.ai_prompt.trim().to_owned()
        };
        if request.is_empty() {
            return;
        }
        if !retry {
            let turn = db::ChatMessage { provider: owner.clone(), role: "user".into(), content: request.clone() };
            if !matches!(self.with_db(|conn| db::add_chat_message(conn, thread, &turn)), Some(Ok(()))) {
                self.chat_error = Some("Couldn’t save your message, so it was not sent.".into());
                return;
            }
            self.chat.push(turn);
            self.ai_prompt.clear();
        }
        let conversation = self.chat_conversation.get(thread).copied().unwrap_or_default();
        self.chat_waiting.insert(thread.to_owned(), conversation);
        self.chat_failed.remove(thread);
        self.chat_partial.remove(thread);
        self.chat_error = None;
        let youtube = self.youtube.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let db_path = self.db_path.clone();
        let id = thread.to_owned();
        let cached = card.and_then(|card| self.transcripts.get(&card.id).and_then(Load::ready))
            .map(|transcript| (transcript.label.clone(), transcript.stamped.clone()));
        let card = card.cloned();
        let project = project.map(str::to_owned);
        let task = self.rt.spawn(async move {
            let mut buffered = String::new();
            let mut last = Instant::now();
            let mut progress = |delta: &str| {
                buffered.push_str(delta);
                if last.elapsed() >= Duration::from_millis(45) {
                    let _ = tx.send(Msg::ChatDelta(id.clone(), conversation, std::mem::take(&mut buffered)));
                    ctx.request_repaint();
                    last = Instant::now();
                }
            };
            let result = if let Some(project) = project {
                projects::answer(db_path, &config, project, &history, &request, &mut progress).await
            } else if let Some(card) = card {
                let was_cached = cached.is_some();
                let transcript = match cached {
                    Some(text) => Ok(text),
                    None => youtube.transcript_with_track(&card.id).await,
                };
                match transcript {
                    Ok((label, text)) => {
                        if !was_cached {
                            let _ = tx.send(Msg::Transcript(card.id.clone(), Ok((label, text.clone()))));
                            ctx.request_repaint();
                        }
                        match projects::video_context(card.id, text, &request).await {
                            Ok(context) => crate::summary::watch_chat(
                                &config, &card.title, &card.channel_name, &context, &history, &request, &mut progress,
                            ).await,
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                }
            } else {
                Err("Choose a video or project.".into())
            };
            let _ = tx.send(Msg::ChatReply(id, conversation, owner, result));
            ctx.request_repaint();
        });
        self.chat_tasks.insert(thread.to_owned(), task.abort_handle());
    }

    fn watch_tool_panel(&mut self, ui: &mut Ui, id: &str, panel: WatchPanel) {
        ui.horizontal(|ui| {
            for (label, tab) in [("Transcript", WatchPanel::Transcript), ("Chat", WatchPanel::Chat)] {
                if ui.selectable_label(panel == tab, label).clicked() {
                    self.watch_panel = Some(tab);
                }
            }
            if ui.button("Close").clicked() {
                self.watch_panel = None;
                if let Some(trigger) = self.watch_panel_trigger {
                    ui.memory_mut(|memory| memory.request_focus(trigger));
                }
            }
        });
        ui.separator();
        if panel == WatchPanel::Chat {
            if let Some(card) = self.detail.ready().filter(|detail| detail.card.id == id)
                .map(|detail| detail.card.clone()).or_else(|| self.find_card(id))
            {
                self.request_transcript(id, false);
                let project = self.watch_chat_project(ui, id);
                self.watch_chat(ui, Some(&card), project.as_deref());
            }
            return;
        }
        let mut retry = false;
        let mut quote = None;
        let mut seek = None;
        match self.transcripts.get(id) {
            Some(Load::Ready(transcript)) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(&transcript.label);
                    if ui.button("Copy transcript").clicked() {
                        ui.ctx().copy_text(transcript.stamped.clone());
                    }
                });
                let mut selected = None;
                egui::ScrollArea::vertical()
                    .id_salt(("transcript-scroll", id))
                    .max_height((ui.available_height() - 34.0).max(40.0))
                    .show(ui, |ui| {
                        let left = ui.cursor().min.x;
                        let gutter = 56.0;
                        ui.horizontal_top(|ui| {
                            ui.add_space(gutter);
                            let mut read_only = transcript.plain.as_str();
                            let output = egui::TextEdit::multiline(&mut read_only)
                                .id_salt(("transcript-text", id))
                                .desired_width(ui.available_width())
                                .show(ui);
                            // Stored selection survives focus moving to the button.
                            selected = output.state.cursor.char_range()
                                .map(|range| range.as_sorted_char_range())
                                .filter(|range| !range.is_empty());
                            let low = output.galley.cursor_from_pos(Vec2::new(0.0, ui.clip_rect().min.y - output.galley_pos.y)).index;
                            let high = output.galley.cursor_from_pos(Vec2::new(f32::MAX, ui.clip_rect().max.y - output.galley_pos.y)).index;
                            let first = transcript.cues.partition_point(|cue| cue.offset < low).saturating_sub(1);
                            for cue in transcript.cues[first..].iter().take_while(|cue| cue.offset <= high) {
                                let bounds = output.galley.pos_from_cursor(egui::text::CCursor::new(cue.offset));
                                let pos = egui::pos2(left, output.galley_pos.y + bounds.min.y);
                                let rect = Rect::from_min_size(pos, Vec2::new(gutter, bounds.height()));
                                if ui.is_rect_visible(rect) && ui.put(rect, egui::Link::new(&cue.label)).clicked() {
                                    seek = Some(cue.seconds);
                                }
                            }
                        });
                    });
                if let Some(range) = selected {
                    if ui.button("Ask about selection").clicked() {
                        quote = Some(transcript.plain.chars().skip(range.start).take(range.len()).collect::<String>());
                    }
                }
            }
            Some(Load::Loading) => { t::spinner(ui); }
            Some(Load::Failed(error)) => {
                ui.label(error);
                retry = ui.button("Retry").clicked();
            }
            _ => { retry = true; }
        }
        if retry {
            self.request_transcript(id, matches!(self.transcripts.get(id), Some(Load::Failed(_))));
        }
        if let Some(seconds) = seek {
            if self.player.now().is_some_and(|now| now.video_id == id) {
                self.player.seek_to(seconds as f64);
            } else if let Some(card) = self.find_card(id) {
                self.start_playback_at(&card, Some(seconds as f64));
            }
        }
        if let Some(quote) = quote {
            let scope = self.watch_chat_scope(id);
            let thread = self.projects.selected_thread(&scope).to_owned();
            let draft = if self.chat_for == thread {
                &mut self.ai_prompt
            } else {
                self.chat_drafts.entry(thread).or_default()
            };
            if !draft.is_empty() {
                draft.push_str("\n\n");
            }
            draft.push_str(&quote);
            draft.push_str("\n\n");
            self.watch_panel = Some(WatchPanel::Chat);
        }
    }

    fn watch_description(&mut self, ui: &mut Ui, id: &str, meta: &str) {
        let mut retry = false;
        t::panel_frame().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !meta.is_empty() {
                ui.label(RichText::new(meta).font(t::medium(12.0)).color(t::dim()));
            }
            match &self.description {
                Load::Ready(text) if !text.is_empty() => {
                    let expand = ui.id().with(("description-expanded", id));
                    // `UNLISTD_SHOT_MENU=description` shows it open, for a capture.
                    let expanded = ui.data(|data| data.get_temp::<bool>(expand)).unwrap_or(false)
                        || self.shot_menu("description");
                    let mut job = egui::text::LayoutJob::simple(
                        text.clone(), t::regular(13.0), t::text(), ui.available_width(),
                    );
                    job.wrap.max_rows = if expanded { usize::MAX } else { 2 };
                    let galley = ui.fonts(|fonts| fonts.layout_job(job));
                    let can_expand = galley.elided || expanded;
                    ui.add(egui::Label::new(galley));
                    if can_expand && ui.link(if expanded { "Show less" } else { "Show more" }).clicked() {
                        ui.data_mut(|data| data.insert_temp(expand, !expanded));
                    }
                }
                Load::Ready(_) => { ui.label(RichText::new("No description.").color(t::dim())); }
                Load::Failed(_) => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Couldn’t load the description.").color(t::dim()));
                        retry = ui.link("Retry").clicked();
                    });
                }
                _ => { ui.label(RichText::new("Loading description…").color(t::dim())); }
            }
        });
        if retry {
            self.request_detail(id);
        }
    }

    fn view_watch(&mut self, ui: &mut Ui, id: String) {
        let detail = self.detail.ready().filter(|d| d.card.id == id).cloned();
        let card = detail
            .as_ref()
            .map(|d| d.card.clone())
            .or_else(|| self.find_card(&id));

        let Some(mut card) = card else {
            // No poster on screen yet, so there is no rect for an expand (or a
            // return) to start from.
            self.last_poster = None;
            let failure = match &self.detail {
                Load::Failed(err) => Some(err.clone()),
                _ => None,
            };
            if let Some(err) = failure {
                self.error_block(ui, &err, Which::Detail);
            } else {
                t::spinner(ui);
            }
            return;
        };

        let playing_this = self
            .player
            .now()
            .map(|now| now.video_id == id)
            .unwrap_or(false);
        let snapshot = self.player.snapshot();
        // Once it is playing, what was resolved says whether it is live; the
        // card may be older than that, or come from the library.
        if playing_this {
            card.live = self.is_live(&id);
        }
        let upcoming = self.detail_upcoming && self.detail_id == id;
        // A video opened without a card has no length until the player finds it.
        if playing_this && !card.live {
            card.duration = watched_duration(card.duration, snapshot.duration);
        }

        if card.live {
            // A live stream has no SponsorBlock segments and no chapters,
            // whatever timestamps its description lists.
            self.chapters.clear();
            self.chapters_for.clear();
        } else {
            self.load_sponsor(&id);
        }
        if !card.live && self.chapters_for != id {
            self.chapters.clear();
            if detail.is_some() && !self.detail_chapters.is_empty() {
                self.chapters = self.detail_chapters.clone();
                self.chapters_for = id.clone();
            } else if let Some(text) = self.description.ready() {
                // No chapter list from YouTube: read the timestamps people
                // write in descriptions.
                self.chapters = unlistd_youtube::text::parse_chapters(text);
                self.chapters_for = id.clone();
            }
        }
        let next_episode = detail.as_ref().and_then(|detail| {
            unlistd_youtube::text::next_episode(
                &detail.card.title,
                &detail.related,
                &detail.card.channel_id,
            )
        });

        let show_up_next = self.views.shows(ViewSwitch::UpNext);
        let show_description = self.views.shows(ViewSwitch::Description);
        let show_comments = self.views.shows(ViewSwitch::Comments);
        // Comments turned on while this video is open load now.
        if self.comments_for == id && first_comments_due(show_comments, self.comments.as_ref()) {
            self.load_comments(None);
        }

        let available = ui.available_width();
        let wide = self.wide_player && !self.player.is_external();
        // Without Up next there is no rail, so the player takes the width the
        // wide layout gives it. The related list is still fetched with the
        // page: the Next button reads it.
        let rail = !wide && show_up_next;
        // Keep the related rail usable without ever producing clamp(min > max).
        let left_width = player_width(available, !rail);

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    let width = ui.available_width();
                    let height = width * 0.5625;
                    let (poster, response) = ui.allocate_exact_size(
                        Vec2::new(width, height),
                        Sense::click(),
                    );
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    // Back uses this rect to shrink the player into its card.
                    self.last_poster = Some(poster);
                    // Once mpv has produced a frame, the video surface replaces
                    // the poster; the paint callback composites it in this rect.
                    let external = self.player.is_external();
                    // While casting the player is the device's remote, in
                    // either playback mode.
                    let casting = self.player.is_casting();
                    let popped = !external
                        && !casting
                        && playing_this
                        && self.away.detached == crate::pip::Detached::PopOut;
                    let video_ready = !external && !popped && playing_this && snapshot.started;
                    if casting && playing_this {
                        self.casting_poster(ui, poster, &id);
                    } else if external {
                        self.paint_poster(ui, poster, &id);
                        if playing_this {
                            ui.painter().rect_filled(
                                poster,
                                CornerRadius::same(t::RADIUS_CARD),
                                t::scrim(155),
                            );
                            let center = poster.center();
                            ui.painter().text(
                                center,
                                Align2::CENTER_CENTER,
                                "Playing in MPV",
                                t::semibold(16.0),
                                t::ON_MEDIA,
                            );
                            ui.painter().text(
                                egui::pos2(center.x, center.y + 24.0),
                                Align2::CENTER_CENTER,
                                "Use the mpv window for playback controls",
                                t::regular(12.0),
                                t::ON_MEDIA.gamma_multiply(0.75),
                            );
                        } else {
                            ui.painter().rect_filled(
                                poster,
                                CornerRadius::same(t::RADIUS_CARD),
                                t::scrim(70),
                            );
                            let center = poster.center();
                            ui.painter().circle_filled(
                                center,
                                30.0,
                                t::scrim(190),
                            );
                            t::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(center, Vec2::splat(34.0)),
                                &t::Icon::Play,
                                t::ON_MEDIA,
                            );
                            ui.painter().text(
                                egui::pos2(center.x, center.y + 46.0),
                                Align2::CENTER_CENTER,
                                "Play in MPV",
                                t::semibold(12.0),
                                t::ON_MEDIA,
                            );
                        }
                    } else if popped {
                        self.popped_out_poster(ui, poster, &id);
                    } else if video_ready {
                        // Underlay the video with the still: if the GL callback
                        // is skipped for a frame (or WGL delays it), the poster
                        // shows instead of a black flash.
                        self.paint_poster(ui, poster, &id);
                        self.player.paint(ui, poster);
                        // A play affordance appears only while paused, so
                        // hovering a playing video never changes its picture.
                        if snapshot.paused {
                            let center = poster.center();
                            ui.painter().circle_filled(
                                center,
                                26.0,
                                t::scrim(170),
                            );
                            t::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(center, Vec2::splat(28.0)),
                                &t::Icon::Play,
                                t::ON_MEDIA,
                            );
                        }
                    } else if playing_this {
                        // The stream is resolving. Keep the poster and say so
                        // instead of showing transport controls for a picture
                        // that has not arrived yet.
                        self.paint_poster(ui, poster, &id);
                        // Paint the player surface even before a frame exists:
                        // its callback creates mpv's render context on this
                        // thread, which the parked load then needs. Without
                        // this the load would wait for a paint that never
                        // comes ("Video: no video").
                        self.player.paint(ui, poster);
                        ui.painter().rect_filled(
                            poster,
                            CornerRadius::same(t::RADIUS_CARD),
                            t::scrim(96),
                        );
                        let center = poster.center();
                        let pill = Rect::from_center_size(center, Vec2::new(104.0, 30.0));
                        ui.painter().rect_filled(
                            pill,
                            CornerRadius::same(15),
                            t::scrim(190),
                        );
                        ui.painter().text(
                            center,
                            Align2::CENTER_CENTER,
                            "Starting…",
                            t::medium(12.0),
                            t::ON_MEDIA,
                        );
                    } else if upcoming {
                        // Nothing to play yet and nothing wrong: say so, and
                        // when it starts, as the watch page words it
                        // ("Scheduled for Nov 30, 2026").
                        self.paint_poster(ui, poster, &id);
                        ui.painter().rect_filled(
                            poster,
                            CornerRadius::same(t::RADIUS_CARD),
                            t::scrim(155),
                        );
                        let center = poster.center();
                        ui.painter().text(
                            center,
                            Align2::CENTER_CENTER,
                            "This has not started yet",
                            t::semibold(16.0),
                            t::ON_MEDIA,
                        );
                        ui.painter().text(
                            egui::pos2(center.x, center.y + 24.0),
                            Align2::CENTER_CENTER,
                            &card.published,
                            t::regular(12.0),
                            t::ON_MEDIA.gamma_multiply(0.75),
                        );
                    } else {
                        self.paint_poster(ui, poster, &id);
                        let center = poster.center();
                        ui.painter()
                            .circle_filled(center, 30.0, t::scrim(190));
                        t::paint_icon(
                            ui.painter(),
                            Rect::from_center_size(center, Vec2::splat(34.0)),
                            &t::Icon::Play,
                            t::ON_MEDIA,
                        );
                    }

                    let remote = playing_this && (casting || (!external && !popped));
                    let hud_rect = if remote {
                        self.video_hud(ui, &card, poster, snapshot)
                    } else {
                        self.scrubbing = false;
                        None
                    };
                    let over_hud = hud_rect.is_some_and(|rect| {
                        ui.ctx()
                            .pointer_hover_pos()
                            .is_some_and(|pos| rect.contains(pos))
                    });
                    if response.clicked() && !over_hud && !popped {
                        if !playing_this {
                            self.start_playback(&card);
                        } else if !external || casting {
                            if video_ready {
                                self.player.toggle_pause();
                            } else {
                                // Still on "Starting…": a pause toggle would
                                // do nothing, so hand the start a stream or a
                                // fresh lookup instead.
                                self.rekick_start(&card);
                            }
                        }
                    }

                    ui.add_space(14.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&card.title).font(t::semibold(20.0)));
                        if let Some(next) = &next_episode {
                            let short: String = next.title.chars().take(42).collect();
                            let label = if next.title.chars().count() > 42 {
                                format!("Next: {short}…")
                            } else {
                                format!("Next: {short}")
                            };
                            let button = t::quiet_button(ui, &label).hint(&next.title);
                            if button.hovered() {
                                self.prefetch_hover(&next.id, next.live);
                            }
                            if button.clicked() {
                                // Started before the page is left, as in
                                // open_without_motion.
                                if self.attempted.as_deref() != Some(next.id.as_str()) {
                                    self.start_playback(next);
                                }
                                self.navigate(Route::Watch(next.id.clone()));
                            }
                        }
                    });
                    ui.add_space(8.0);

                    let bookmark_in_player = remote && snapshot.started && Self::has_player_hud(poster);
                    ui.horizontal_wrapped(|ui| {
                        self.paint_avatar(ui, &card.channel_name, &card.channel_avatar, 34.0);
                        let name = RichText::new(&card.channel_name).font(t::semibold(14.0));
                        if !card.channel_id.is_empty() {
                            if ui.link(name).hint("Open channel").clicked() {
                                self.navigate(Route::Channel(card.channel_id.clone()));
                            }
                            let subscribed = self.subs.iter().any(|sub| sub.channel_id == card.channel_id);
                            let follow = if subscribed {
                                t::quiet_button(ui, "Subscribed")
                            } else {
                                t::accent_button(ui, "Subscribe")
                            };
                            if follow.clicked() {
                                self.toggle_subscription(&card.channel_id, &card.channel_name, &card.channel_avatar);
                            }
                        } else if !card.channel_name.is_empty() {
                            ui.label(name);
                        }
                        if !bookmark_in_player {
                            self.watch_bookmark(ui, &card, None);
                        }
                        self.watch_notes(ui, &card, playing_this);
                        self.watch_queue(ui);
                        // The controls over the picture have their own.
                        if !bookmark_in_player {
                            self.cast_page_button(ui);
                        }
                        if external && !casting && playing_this && t::quiet_button(ui, "Stop MPV").clicked() {
                            self.flush_watch();
                            self.player.stop();
                            self.attempted = None;
                        }
                    });

                    ui.add_space(12.0);
                    let mut meta = Vec::new();
                    if card.views > 0 {
                        meta.push(format!("{} views", t::format_compact(card.views)));
                    }
                    if let Some(detail) = &detail {
                        if detail.likes > 0 {
                            meta.push(format!("{} likes", t::format_compact(detail.likes)));
                        }
                    }
                    if !card.published.is_empty() {
                        meta.push(card.published.clone());
                    }
                    let meta = meta.join(" · ");
                    if show_description {
                        self.watch_description(ui, &id, &meta);
                        ui.add_space(10.0);
                    } else if !meta.is_empty() {
                        // The views, likes and date lived in the description
                        // box; they stay as a line of their own.
                        ui.label(RichText::new(meta).font(t::medium(12.0)).color(t::dim()));
                        ui.add_space(10.0);
                    }
                    if !self.chapters.is_empty() {
                        self.watch_chapters(ui, &card);
                        ui.add_space(10.0);
                    }
                    self.watch_note_panel(ui, &card, playing_this);
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        for (label, panel) in [("Transcript", WatchPanel::Transcript), ("Chat", WatchPanel::Chat)] {
                            let tab = ui.selectable_label(self.watch_panel == Some(panel), label);
                            if tab.clicked() {
                                self.watch_panel_trigger = Some(tab.id);
                                self.watch_panel = if self.watch_panel == Some(panel) { None } else { Some(panel) };
                                ui.ctx().request_repaint();
                            }
                        }
                    });
                    self.add_video_to_project(ui, &card);
                    self.watch_summary(ui, &card);
                    if show_comments {
                        ui.add_space(10.0);
                        self.watch_comments(ui, &id);
                    }

                },
            );

            if rail {
                ui.add_space(18.0);
                ui.vertical(|ui| {
                    t::section(ui, "Up next");
                    let related = detail.as_ref().map_or(&[][..], |d| d.related.as_slice());
                    if related.is_empty() {
                        ui.label(
                            RichText::new("Nothing to recommend.")
                                .size(12.0)
                                .color(t::dim_2()),
                        );
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("related")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for video in related.iter().take(20) {
                                if let Some(thumb) = self.related_row(ui, video) {
                                    self.begin_open(video.clone(), thumb);
                                }
                            }
                        });
                });
            }
        });
    }

    fn related_row(&mut self, ui: &mut Ui, video: &VideoCard) -> Option<Rect> {
        let width = ui.available_width();
        let mut open_title = false;
        // The title takes clicks of its own, so the row under it is not hovered.
        let mut title_hovered = false;
        let mut thumb_hovered = false;
        let mut thumb_rect = Rect::NOTHING;
        let response = ui
            .allocate_ui_with_layout(
                Vec2::new(width, 74.0),
                Layout::left_to_right(Align::Min),
                |ui| {
                    let (thumb, thumb_response) =
                        ui.allocate_exact_size(Vec2::new(128.0, 72.0), Sense::hover());
                    thumb_rect = thumb;
                    self.paint_thumb(ui, thumb, &video.id, "mq");
                    thumb_hovered = thumb_response.hovered();
                    if self.preview_id.as_deref() == Some(video.id.as_str()) {
                        // Painting is what lets mpv deliver a frame; the badge
                        // waits until one has actually arrived.
                        self.preview.paint(ui, thumb);
                        if self.preview_showing(&video.id) {
                            self.preview_badge(ui, thumb);
                        }
                    }
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.set_width((width - 142.0).max(80.0));
                        let title = t::cut_label_with(ui, RichText::new(&video.title).size(13.0), |label| {
                            label.sense(Sense::click())
                        })
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                        open_title |= title.clicked();
                        title_hovered = title.hovered();
                        ui.label(
                            RichText::new(&video.channel_name).size(11.0).color(t::dim_2()),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                t::format_compact(video.views),
                                video.published
                            ))
                            .size(11.0)
                            .color(t::dim_2()),
                        );
                    });
                },
            )
            .response;
        if response.hovered() || title_hovered {
            self.prefetch_hover(&video.id, video.live);
        }
        let save_rect = save_corner(thumb_rect, 24.0);
        let copy_rect = copy_corner(thumb_rect, 24.0);
        let over_save = ui.rect_contains_pointer(save_rect) || ui.rect_contains_pointer(copy_rect);
        if thumb_hovered && !over_save {
            self.hover_now = Some((
                video.id.clone(),
                video.live,
                Some(Self::preview_start(video.duration)),
            ));
        }
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let row_clicked = response.interact(Sense::click()).clicked();
        // After the row's own click, so the button is on top of it.
        self.card_save_button(ui, save_rect, &video.id, response.contains_pointer(), || video.clone());
        self.card_copy_button(ui, copy_rect, &video.id, response.contains_pointer());
        if (row_clicked && !over_save) || open_title {
            Some(thumb_rect)
        } else {
            None
        }
    }

    fn view_history(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                t::h1(ui, "History");
                t::sub(ui, "Newest first · resume points sync across devices");
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.history.ready().map(|h| !h.is_empty()).unwrap_or(false) {
                    let label = if self.clear_armed {
                        "Click again to confirm"
                    } else {
                        "Clear history"
                    };
                    if t::danger_button(ui, label).clicked() {
                        if self.clear_armed {
                            let _ = self.with_db(|conn| db::clear_history(conn));
                            self.clear_armed = false;
                            self.history = Load::Idle;
                            self.continue_watching = Load::Idle;
                            self.ensure_loaded();
                        } else {
                            self.clear_armed = true;
                        }
                    }
                }
            });
        });
        ui.add_space(14.0);

        match &self.history {
            Load::Loading | Load::Idle => {
                t::spinner(ui);
            }
            Load::Failed(err) => {
                let message = err.clone();
                self.error_block(ui, &message, Which::History);
            }
            Load::Ready(items) => {
                let items = items.clone();
                if items.is_empty() {
                    self.empty_block(
                        ui,
                        "Nothing watched yet",
                        "Videos you open show up here with resume points.",
                    );
                    return;
                }
                let mut remove: Option<String> = None;
                for item in &items {
                    let mut open_title = false;
                    let mut title_hovered = false;
                    let mut thumb_hovered = false;
                    let mut thumb_rect = Rect::NOTHING;
                    let width = ui.available_width();
                    let response = ui
                        .allocate_ui_with_layout(
                            Vec2::new(width, 78.0),
                            Layout::left_to_right(Align::Min),
                            |ui| {
                                let (thumb, thumb_response) =
                                    ui.allocate_exact_size(Vec2::new(132.0, 74.0), Sense::hover());
                                thumb_rect = thumb;
                                self.paint_thumb(ui, thumb, &item.video_id, "mq");
                                thumb_hovered = thumb_response.hovered();
                                if self.preview_id.as_deref() == Some(item.video_id.as_str()) {
                                    self.preview.paint(ui, thumb);
                                    if self.preview_showing(&item.video_id) {
                                        self.preview_badge(ui, thumb);
                                    }
                                }
                                if item.duration > 0 && item.position > 0 {
                                    let fraction =
                                        (item.position as f32 / item.duration as f32).clamp(0.0, 1.0);
                                    let bar = Rect::from_min_size(
                                        egui::pos2(thumb.left(), thumb.bottom() - 3.0),
                                        Vec2::new(thumb.width() * fraction, 3.0),
                                    );
                                    ui.painter()
                                        .rect_filled(bar, CornerRadius::same(t::RADIUS), t::accent());
                                }
                                ui.add_space(10.0);
                                ui.vertical(|ui| {
                                    ui.set_width((width - 210.0).max(120.0));
                                    let title = if item.title.is_empty() { "Untitled" } else { &item.title };
                                    let title = t::cut_label_with(ui, RichText::new(title).size(14.0), |label| {
                                        label.sense(Sense::click())
                                    })
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    open_title |= title.clicked();
                                    title_hovered = title.hovered();
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · watched {}",
                                            item.channel_name,
                                            t::format_relative(item.watched_at)
                                        ))
                                        .size(12.0)
                                        .color(t::dim_2()),
                                    );
                                    if item.position > 30 {
                                        ui.label(
                                            RichText::new(format!(
                                                "Resume at {}",
                                                t::format_clock(item.position as f64)
                                            ))
                                            .size(11.0)
                                            .color(t::accent_soft()),
                                        );
                                    }
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if t::quiet_button(ui, "Remove").clicked() {
                                        remove = Some(item.video_id.clone());
                                    }
                                });
                            },
                        )
                        .response;
                    let response =
                        response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.hovered() || title_hovered {
                        // The history does not know which of its videos are live.
                        self.prefetch_hover(&item.video_id, false);
                    }
                    let save_rect = save_corner(thumb_rect, 24.0);
                    let copy_rect = copy_corner(thumb_rect, 24.0);
                    let over_save = ui.rect_contains_pointer(save_rect) || ui.rect_contains_pointer(copy_rect);
                    if thumb_hovered && !over_save {
                        self.hover_now = Some((
                            item.video_id.clone(),
                            false,
                            Some(Self::preview_start(item.duration)),
                        ));
                    }
                    let row_clicked = response.interact(Sense::click()).clicked();
                    self.card_save_button(ui, save_rect, &item.video_id, response.contains_pointer(), || {
                        Self::history_card(item)
                    });
                    self.card_copy_button(ui, copy_rect, &item.video_id, response.contains_pointer());
                    if ((row_clicked && !over_save) || open_title) && remove.is_none() {
                        self.begin_open(Self::history_card(item), thumb_rect);
                    }
                    ui.separator();
                }
                if let Some(id) = remove {
                    let _ = self.with_db(|conn| db::delete_history_item(conn, &id));
                    self.history = Load::Idle;
                    self.continue_watching = Load::Idle;
                    // The delete also took this video's watch time out of the
                    // per-device totals, so the next visit must re-read them.
                    self.stats = Load::Idle;
                    self.ensure_loaded();
                }
            }
        }
    }

    fn view_downloads(&mut self, ui: &mut Ui) {
        let ffmpeg = self.ffmpeg().is_some();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                t::h1(ui, "Downloads");
                t::sub(ui, &format!("Saved to {}", self.download_folder.display()));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let change = ui
                    .add_enabled_ui(!self.folder_picking, |ui| t::quiet_button(ui, "Change folder…"))
                    .inner;
                if change.clicked() {
                    self.pick_download_folder();
                }
            });
        });
        ui.add_space(14.0);

        ui.horizontal_wrapped(|ui| {
            ui.label("Cloud destination");
            let id = egui::Id::new("download-cloud-draft");
            let mut draft = ui.ctx().data(|data| data.get_temp::<String>(id))
                .unwrap_or_else(|| self.download_cloud.clone());
            let field = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .hint_text("remote:bucket/videos")
                    .margin(t::FIELD_MARGIN),
            );
            if field.changed() {
                ui.ctx().data_mut(|data| data.insert_temp(id, draft.clone()));
            }
            if t::quiet_button(ui, "Save destination").clicked() {
                let target = draft.trim();
                if !target.is_empty() && !downloads::valid_cloud_destination(target) {
                    self.toast("Enter an rclone remote and bucket, such as r2:videos");
                } else if self.with_db(|conn| db::set_setting(conn, "download_cloud", target).is_ok()) == Some(true) {
                    self.download_cloud = target.to_string();
                    self.toast("Download destination saved");
                } else {
                    self.toast("Could not save the download destination");
                }
            }
            if t::quiet_button(ui, "Set up rclone…").clicked() {
                self.open_rclone_setup();
            }
        });
        t::sub(ui, "New downloads also upload to this rclone destination. Clear it for local downloads only.");
        ui.add_space(14.0);

        if !ffmpeg {
            t::card_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(downloads::FFMPEG_NOTICE).size(13.0).color(t::danger()));
                    if t::quiet_button(ui, "Check again").clicked() {
                        self.ffmpeg = None;
                    }
                });
            });
            ui.add_space(14.0);
        }

        if self.downloads.is_empty() {
            self.empty_block(
                ui,
                "No downloads yet",
                "Right-click a video, or open the bookmark menu on its watch page, and choose Download.",
            );
            return;
        }

        let needs_ffmpeg = (!ffmpeg).then_some(downloads::FFMPEG_NOTICE);
        let rows = self.downloads.clone();
        for row in &rows {
            let running = self.running.get(&row.id);
            let cancelling = running.is_some_and(|running| running.cancelling);
            let progress = running.and_then(|running| running.progress.clone());
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(width, 64.0),
                Layout::left_to_right(Align::Min),
                |ui| {
                    ui.vertical(|ui| {
                        ui.set_width((width - 450.0).max(160.0));
                        let title = if row.title.is_empty() { "Untitled" } else { &row.title };
                        t::cut_label(ui, RichText::new(title).size(14.0));
                        let (status, color) = download_status(row, cancelling);
                        t::cut_label(ui, RichText::new(format!("{} · {status}", row.channel_name)).size(12.0).color(color));
                        if row.state == DownloadState::Running && !cancelling {
                            let fraction = progress
                                .as_ref()
                                .map_or(0.0, |progress| progress.percent / 100.0)
                                .clamp(0.0, 1.0);
                            ui.add_space(4.0);
                            let (bar, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width().min(320.0), 4.0),
                                Sense::hover(),
                            );
                            let radius = CornerRadius::same(2);
                            ui.painter().rect_filled(bar, radius, t::panel_3());
                            ui.painter().rect_filled(
                                Rect::from_min_size(bar.min, Vec2::new(bar.width() * fraction, bar.height())),
                                radius,
                                t::accent(),
                            );
                            ui.label(
                                RichText::new(progress_line(progress.as_ref()))
                                    .size(11.0)
                                    .color(t::dim_2()),
                            );
                        }
                    });
                    // Laid out from the right: the first button is the last one read.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| match row.state {
                        DownloadState::Queued | DownloadState::Running => {
                            if !cancelling && t::quiet_button(ui, "Cancel").clicked() {
                                self.cancel_download(row.id);
                            }
                        }
                        DownloadState::Failed | DownloadState::Interrupted | DownloadState::Cancelled => {
                            if t::quiet_button(ui, "Remove from list").clicked() {
                                self.remove_download(row.id);
                            }
                            if row.state != DownloadState::Cancelled
                                && gated_button(ui, "Retry", needs_ffmpeg)
                            {
                                self.queue_download(&row.video_id, &row.title, &row.channel_name);
                            }
                        }
                        DownloadState::Done => {
                            let file = Path::new(&row.file_path);
                            if t::quiet_button(ui, "Remove from list")
                                .hint("The file stays where it is.")
                                .clicked()
                            {
                                self.remove_download(row.id);
                            }
                            if gated_button(ui, "Download again", needs_ffmpeg) {
                                self.queue_download(&row.video_id, &row.title, &row.channel_name);
                            }
                            if t::quiet_button(ui, "Show in folder").clicked() {
                                match file.parent().filter(|folder| folder.is_dir()) {
                                    Some(folder) => downloads::open(folder),
                                    None => self.toast("That folder is no longer there"),
                                }
                            }
                            if self.openable.contains(&row.id) && t::quiet_button(ui, "Open").clicked() {
                                // Checked again: the list may be minutes old.
                                if downloads::may_open(file, &self.download_folder) {
                                    downloads::open(file);
                                } else {
                                    self.toast("That file is no longer there");
                                    self.reload_downloads();
                                }
                            }
                        }
                    });
                },
            );
            ui.separator();
        }
    }

    /// Re-read the preferences that sync across devices after a merge, so a
    /// change made on another machine takes effect without a restart.
    fn reload_synced_settings(&mut self) {
        let Some((hover, top_pinned, wide, previews, zoom, anim, visible)) = self.with_db(|conn| {
            (
                db::get_setting(conn, "sidebar_hover")
                    .map(|v| v == "1")
                    .unwrap_or(false),
                db::get_setting(conn, "top_bar_pinned")
                    .map(|v| v == "1")
                    .unwrap_or(false),
                db::get_setting(conn, "wide_player")
                    .map(|v| v == "1")
                    .unwrap_or(false),
                db::get_setting(conn, "previews")
                    .map(|v| v != "0")
                    .unwrap_or(true),
                db::get_setting(conn, "watch_zoom")
                    .map(|v| v == "1")
                    .unwrap_or(false),
                db::get_setting(conn, "anim_speed")
                    .unwrap_or_else(|| "normal".to_string()),
                db::get_setting(conn, "sidebar_visible")
                    .map(|v| v == "1")
                    .unwrap_or(true),
            )
        }) else {
            return;
        };
        if let Some(views) = self.with_db(ViewPrefs::read) {
            self.views = views;
        }
        self.sidebar_hover = hover;
        self.set_top_bar_pinned(top_pinned);
        self.wide_player = wide;
        self.preview_enabled = previews;
        self.watch_zoom = zoom;
        self.anim_speed = anim;
        if self.sidebar_visible != visible {
            self.sidebar_visible = visible;
            self.sidebar_to = if visible { 1.0 } else { 0.0 };
            self.sidebar_from = self.sidebar_reveal;
            self.sidebar_started = Instant::now();
        }
        if !self.sidebar_hover {
            self.sidebar_reveal = if self.sidebar_visible { 1.0 } else { 0.0 };
            self.sidebar_from = self.sidebar_reveal;
            self.sidebar_to = self.sidebar_reveal;
        }
    }

    /// The playlists of the bookmark's menu: each with Add or Remove for
    /// this video, and a field that makes a new one with the video in it.
    /// The list scrolls so that the field stays above `bottom`. A `compact`
    /// menu, short of room, leaves out the Playlists heading.
    fn playlist_picker_panel(&mut self, ui: &mut Ui, card: &VideoCard, bottom: f32, compact: bool) {
        // Read when the menu opens for this video and after it changes a
        // playlist, not on every frame: a list shown on the pass before is
        // still the open menu's.
        let pass = ui.ctx().cumulative_pass_nr();
        let fresh = self
            .menu_playlists
            .as_ref()
            .is_some_and(|menu| menu.video_id == card.id && menu.pass + 1 >= pass);
        if !fresh {
            let rows = self
                .with_db(|conn| {
                    db::list_playlists(conn)
                        .into_iter()
                        .map(|playlist| {
                            let inside = db::is_in_playlist(conn, &playlist.playlist_id, &card.id);
                            (playlist, inside)
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.menu_playlists = Some(MenuPlaylists { video_id: card.id.clone(), pass, rows });
        }
        let mut toggle: Option<(String, bool)> = None;
        if !compact {
            ui.label(RichText::new("Playlists").font(t::semibold(13.0)));
        }
        let rows = match self.menu_playlists.as_mut() {
            Some(menu) => {
                menu.pass = pass;
                menu.rows.as_slice()
            }
            None => &[],
        };
        if rows.is_empty() {
            ui.label(RichText::new("No playlists yet. Create one below.").size(12.0).color(t::dim_2()));
        }
        let height = playlist_list_height(bottom - ui.cursor().top() - BOOKMARK_NEW_PLAYLIST_HEIGHT);
        egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height).show(ui, |ui| {
            for (playlist, inside) in rows {
                let inside = *inside;
                ui.horizontal(|ui| {
                    // The button first, from the right, so a long name is
                    // cut short of it rather than pushing it out of the menu.
                    // One width for Add and Remove keeps them in a column.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if t::quiet_button_wide(ui, if inside { "Remove" } else { "Add" }, 84.0).clicked() {
                            toggle = Some((playlist.playlist_id.clone(), inside));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            t::cut_label(ui, RichText::new(&playlist.name).size(14.0));
                        });
                    });
                });
            }
        });
        ui.add_space(4.0);
        let mut create = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                create = t::quiet_button(ui, "Create & add").clicked();
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.new_playlist_name)
                        .hint_text(RichText::new("New playlist name").color(t::dim_2()))
                        .desired_width(f32::INFINITY)
                        .margin(t::FIELD_MARGIN),
                );
                create |= field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            });
        });

        let mut changed = false;
        if let Some((playlist_id, inside)) = toggle {
            let saved = self.with_db(|conn| {
                if inside {
                    db::remove_from_playlist(conn, &playlist_id, &card.id)
                } else {
                    add_card_to_playlist(conn, &playlist_id, card)
                }
            });
            changed = matches!(saved, Some(Ok(_)));
            if !changed {
                self.toast("Couldn’t update the playlist");
            }
        }
        let name = self.new_playlist_name.trim().to_string();
        if create && !name.is_empty() {
            let made = self.with_db(|conn| {
                let id = db::create_playlist(conn, &name)?;
                add_card_to_playlist(conn, &id, card)
            });
            if matches!(made, Some(Ok(_))) {
                self.new_playlist_name.clear();
                changed = true;
            } else {
                self.toast("Couldn’t create the playlist");
            }
        }
        if changed {
            self.playlists = Load::Idle;
            self.playlist_items = Load::Idle;
            self.menu_playlists = None;
        }
    }

    /// One compact thumbnail row shared by Saved and the playlist pages.
    /// Returns (open the video, the row's action button was pressed, rect).
    /// `live` is what the list knows of the video; a stored row says false.
    fn media_row(
        &mut self,
        ui: &mut Ui,
        video_id: &str,
        live: bool,
        title: &str,
        channel: &str,
        action_label: &str,
        save: Option<&dyn Fn() -> VideoCard>,
    ) -> (bool, bool, Rect) {
        let width = ui.available_width();
        let mut open = false;
        let mut title_hovered = false;
        let mut action = false;
        let mut thumb_rect = Rect::NOTHING;
        let response = ui
            .allocate_ui_with_layout(
                Vec2::new(width, 66.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (thumb, _) =
                        ui.allocate_exact_size(Vec2::new(118.0, 66.0), Sense::hover());
                    thumb_rect = thumb;
                    self.paint_thumb(ui, thumb, video_id, "mq");
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.set_width((width - 210.0).max(120.0));
                        let title = if title.is_empty() { "Untitled" } else { title };
                        let title = t::cut_label_with(ui, RichText::new(title).size(14.0), |label| {
                            label.sense(Sense::click())
                        })
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                        open |= title.clicked();
                        title_hovered = title.hovered();
                        ui.label(
                            RichText::new(if channel.is_empty() {
                                "Unknown channel"
                            } else {
                                channel
                            })
                            .size(12.0)
                            .color(t::dim_2()),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if t::quiet_button(ui, action_label).clicked() {
                            action = true;
                        }
                    });
                },
            )
            .response;
        if response.hovered() || title_hovered {
            self.prefetch_hover(video_id, live);
        }
        // The thumbnail and blank space open the video too; the action button
        // keeps its own click even though the row underneath is clickable.
        let row_clicked = !action && response.interact(Sense::click()).clicked();
        // After the row's own click, so the buttons are on top of it.
        let copy = self.card_copy_button(ui, copy_corner(thumb_rect, 22.0), video_id, response.contains_pointer());
        let mut over_save = ui.rect_contains_pointer(copy);
        if let Some(card) = save {
            let rect = save_corner(thumb_rect, 22.0);
            over_save |= ui.rect_contains_pointer(rect);
            self.card_save_button(ui, rect, video_id, response.contains_pointer(), card);
        }
        if row_clicked && !over_save {
            open = true;
        }
        (open, action, thumb_rect)
    }

    fn view_saved(&mut self, ui: &mut Ui) {
        t::h1(ui, "Saved");
        t::sub(ui, "Watch later · syncs across devices");
        ui.add_space(14.0);
        match &self.saved {
            Load::Idle | Load::Loading => {
                t::spinner(ui);
            }
            Load::Failed(err) => {
                ui.label(RichText::new(err).size(13.0).color(t::dim()));
            }
            Load::Ready(items) => {
                let items = items.clone();
                if items.is_empty() {
                    self.empty_block(
                        ui,
                        "Nothing saved yet",
                        "Open a video and press Save. Saved videos sync across devices.",
                    );
                    return;
                }
                let mut open: Option<(VideoCard, Rect)> = None;
                let mut remove: Option<String> = None;
                for item in &items {
                    let (clicked, action, rect) = self.media_row(
                        ui,
                        &item.video_id,
                        false,
                        &item.title,
                        &item.channel_name,
                        "Remove",
                        // Saved's own Remove is its save control.
                        None,
                    );
                    if clicked {
                        let card = Self::stored_card(
                            &item.video_id,
                            &item.title,
                            &item.channel_id,
                            &item.channel_name,
                            item.duration,
                        );
                        open = Some((card, rect));
                    }
                    if action {
                        remove = Some(item.video_id.clone());
                    }
                    ui.separator();
                }
                if let Some(id) = remove {
                    let card = Self::stored_card(&id, "", "", "", 0);
                    let mut ids = std::mem::take(&mut self.saved_ids);
                    let result = self.with_db(|conn| store_saved(conn, &mut ids, &card, false));
                    self.saved_ids = ids;
                    if let Some(Err(err)) = result {
                        eprintln!("[saved] {err}");
                        self.toast("Couldn’t update Saved");
                    }
                    self.saved = Load::Idle;
                    self.ensure_loaded();
                } else if let Some((card, rect)) = open {
                    self.begin_open(card, rect);
                }
            }
        }
    }

    fn view_playlists(&mut self, ui: &mut Ui) {
        t::h1(ui, "Playlists");
        t::sub(ui, "Line up videos to watch together · syncs across devices");
        ui.add_space(12.0);

        let mut create = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.new_playlist_name)
                    .hint_text("New playlist name")
                    .desired_width(240.0)
                    .margin(t::FIELD_MARGIN),
            );
            create |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if t::accent_button(ui, "Create playlist").clicked() {
                create = true;
            }
        });
        if create {
            let name = self.new_playlist_name.trim().to_string();
            if !name.is_empty() {
                if let Some(id) = self
                    .with_db(|conn| db::create_playlist(conn, &name).ok())
                    .flatten()
                {
                    self.new_playlist_name.clear();
                    self.playlists = Load::Idle;
                    self.navigate(Route::Playlist(id));
                    return;
                }
            }
        }

        ui.add_space(16.0);
        let playlists = match &self.playlists {
            Load::Idle | Load::Loading => {
                t::spinner(ui);
                return;
            }
            Load::Failed(err) => {
                ui.label(RichText::new(err).size(13.0).color(t::dim()));
                return;
            }
            Load::Ready(list) => list.clone(),
        };
        if playlists.is_empty() {
            self.empty_block(
                ui,
                "No playlists yet",
                "Create one above, then add videos from any watch page.",
            );
            return;
        }

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.playlist_filter)
                    .hint_text("Filter playlists")
                    .desired_width(240.0)
                    .margin(t::FIELD_MARGIN),
            );
            if !self.playlist_filter.is_empty() && t::quiet_button(ui, "Clear").clicked() {
                self.playlist_filter.clear();
            }
        });
        ui.add_space(8.0);
        let needle = self.playlist_filter.trim().to_lowercase();
        let visible: Vec<&db::Playlist> = playlists
            .iter()
            .filter(|playlist| {
                needle.is_empty() || playlist.name.to_lowercase().contains(&needle)
            })
            .collect();
        if visible.is_empty() {
            ui.label(
                RichText::new("No playlists match that filter.")
                    .size(12.0)
                    .color(t::dim_2()),
            );
            return;
        }

        let mut open: Option<String> = None;
        let mut delete: Option<String> = None;
        for playlist in visible {
            let armed =
                self.delete_playlist_armed.as_deref() == Some(playlist.playlist_id.as_str());
            let row = ui
                .horizontal(|ui| {
                    let name = t::cut_label_with(ui, RichText::new(&playlist.name).size(14.0), |label| {
                        label.sense(Sense::click())
                    })
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.label(
                        RichText::new(format!(
                            "{} video{} · {} watched",
                            playlist.item_count,
                            if playlist.item_count == 1 { "" } else { "s" },
                            playlist.watched_count
                        ))
                        .size(12.0)
                        .color(t::dim_2()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if armed { "Click again to delete" } else { "Delete" };
                        if t::danger_button(ui, label).clicked() {
                            delete = Some(playlist.playlist_id.clone());
                        }
                    });
                    name.clicked()
                })
                .inner;
            if row && delete.is_none() {
                open = Some(playlist.playlist_id.clone());
            }
            ui.separator();
        }
        if let Some(id) = delete {
            if self.delete_playlist_armed.as_deref() == Some(id.as_str()) {
                let _ = self.with_db(|conn| db::delete_playlist(conn, &id));
                self.delete_playlist_armed = None;
                self.playlists = Load::Idle;
                self.playlist_items = Load::Idle;
                self.ensure_loaded();
            } else {
                self.delete_playlist_armed = Some(id);
            }
        } else if let Some(id) = open {
            self.navigate(Route::Playlist(id));
        }
    }

    fn view_playlist(&mut self, ui: &mut Ui, id: String) {
        let name = self
            .playlists
            .ready()
            .and_then(|list| list.iter().find(|p| p.playlist_id == id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Playlist".to_string());
        ui.horizontal(|ui| {
            if t::quiet_button(ui, "Back").clicked() {
                self.back();
            }
            ui.vertical(|ui| {
                t::h1(ui, &name);
                t::sub(ui, "Videos in this playlist, oldest first");
            });
        });
        ui.add_space(14.0);

        let items = match &self.playlist_items {
            Load::Idle | Load::Loading => {
                t::spinner(ui);
                return;
            }
            Load::Failed(err) => {
                ui.label(RichText::new(err).size(13.0).color(t::dim()));
                return;
            }
            Load::Ready(items) => items.clone(),
        };
        if items.is_empty() {
            self.empty_block(
                ui,
                "Nothing here yet",
                "Open any video and use Add to playlist.",
            );
            return;
        }

        let watched = self
            .with_db(db::completed_video_ids)
            .unwrap_or_default();
        let done = items
            .iter()
            .filter(|item| watched.contains(&item.video_id))
            .count();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} of {} watched", done, items.len()))
                    .size(12.0)
                    .color(t::dim()),
            );
            let width = ui.available_width().min(280.0);
            let (bar, _) = ui.allocate_exact_size(Vec2::new(width, 6.0), Sense::hover());
            ui.painter()
                .rect_filled(bar, CornerRadius::same(3), t::panel_3());
            let fraction = done as f32 / items.len() as f32;
            ui.painter().rect_filled(
                Rect::from_min_size(
                    bar.min,
                    Vec2::new(bar.width() * fraction, bar.height()),
                ),
                CornerRadius::same(3),
                t::accent(),
            );
        });
        ui.add_space(10.0);

        let mut open: Option<(VideoCard, Rect)> = None;
        let mut remove: Option<String> = None;
        for item in &items {
            let card = || {
                Self::stored_card(
                    &item.video_id,
                    &item.title,
                    &item.channel_id,
                    &item.channel_name,
                    item.duration,
                )
            };
            let (clicked, action, rect) = self.media_row(
                ui,
                &item.video_id,
                false,
                &item.title,
                &item.channel_name,
                "Remove",
                Some(&card),
            );
            if clicked {
                let card = Self::stored_card(
                    &item.video_id,
                    &item.title,
                    &item.channel_id,
                    &item.channel_name,
                    item.duration,
                );
                open = Some((card, rect));
            }
            if action {
                remove = Some(item.video_id.clone());
            }
            ui.separator();
        }
        if let Some(video_id) = remove {
            let _ = self.with_db(|conn| db::remove_from_playlist(conn, &id, &video_id));
            self.playlist_items = Load::Idle;
            self.playlists = Load::Idle;
            self.ensure_loaded();
        } else if let Some((card, rect)) = open {
            self.begin_open(card, rect);
        }
    }

    fn view_remote_playlist(&mut self, ui: &mut Ui, _id: String) {
        let loaded_playlist = self.remote_playlist.ready().cloned();
        let watched = self
            .with_db(db::completed_video_ids)
            .unwrap_or_default();
        let watched_count = loaded_playlist
            .as_ref()
            .map(|playlist| {
                playlist
                    .videos
                    .iter()
                    .filter(|video| watched.contains(&video.id))
                    .count()
            })
            .unwrap_or(0);
        // A podcast is this page with its own heading: the cover, the
        // channel, the description and Follow.
        let podcast_route = matches!(self.route, Route::Podcast(_));
        if let Some(playlist) = loaded_playlist.as_ref().filter(|playlist| playlist.podcast.is_some()) {
            self.podcast_header(ui, playlist, watched_count);
        } else {
            ui.horizontal(|ui| {
                if t::quiet_button(ui, "Back").clicked() {
                    self.back();
                }
                ui.vertical(|ui| {
                    t::h1(
                        ui,
                        &loaded_playlist
                            .as_ref()
                            .map(|playlist| playlist.title.clone())
                            .unwrap_or_else(|| if podcast_route { "Podcast" } else { "Playlist" }.to_string()),
                    );
                    if let Some(playlist) = &loaded_playlist {
                        t::sub(
                            ui,
                            &format!(
                                "{} · {} videos · {} watched · from YouTube",
                                playlist.channel_name,
                                playlist.videos.len(),
                                watched_count
                            ),
                        );
                    } else {
                        t::sub(ui, if podcast_route { "Loading podcast…" } else { "Loading playlist…" });
                    }
                });
            });
        }
        ui.add_space(12.0);

        let playlist = match &self.remote_playlist {
            Load::Idle | Load::Loading => {
                t::spinner(ui);
                return;
            }
            Load::Failed(err) => {
                let message = err.clone();
                ui.label(RichText::new(message).size(13.0).color(t::dim()));
                if t::quiet_button(ui, "Try again").clicked() {
                    self.remote_playlist = Load::Idle;
                    self.ensure_loaded();
                }
                return;
            }
            // The copy made at the top of the page, rather than a second one.
            Load::Ready(_) => match loaded_playlist {
                Some(playlist) => playlist,
                None => return,
            },
        };
        let podcast = playlist.podcast.is_some();

        if playlist.videos.is_empty() {
            if podcast {
                self.empty_block(ui, "This podcast has no episodes yet", "YouTube lists none for it.");
            } else {
                self.empty_block(
                    ui,
                    "This playlist is empty",
                    "YouTube lists no videos for it.",
                );
            }
            return;
        }

        let mut play_all = false;
        let mut queue_all = false;
        // Both act on the whole list, so they wait for the pages after the
        // first to arrive.
        let rest_loading = self.remote_playlist_rest;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!rest_loading, |ui| {
                if t::accent_button(ui, "Play all").clicked() {
                    play_all = true;
                }
                if t::quiet_button(ui, "Queue all").clicked() {
                    queue_all = true;
                }
            });
            ui.label(
                RichText::new(if rest_loading {
                    "Loading the rest of the playlist…"
                } else {
                    "Autoplays in order when queue autoplay is enabled."
                })
                .size(11.0)
                .color(t::dim_2()),
            );
        });
        ui.add_space(10.0);

        if play_all && !self.away_refuses(&playlist.videos[0].id) {
            self.queue = playlist.videos.iter().skip(1).cloned().collect();
            self.persist_queue();
            let first = playlist.videos[0].clone();
            self.start_playback(&first);
            self.navigate(Route::Watch(first.id.clone()));
            return;
        }
        if queue_all {
            self.queue = playlist.videos.clone();
            self.persist_queue();
            self.toast(format!("Queued {} videos", self.queue.len()));
            return;
        }

        let mut open: Option<(VideoCard, Rect)> = None;
        let mut queued: Option<VideoCard> = None;
        for video in &playlist.videos {
            let (clicked, action, rect) = self.media_row(
                ui,
                &video.id,
                video.live,
                &video.title,
                &video.channel_name,
                "Queue",
                Some(&|| video.clone()),
            );
            if clicked {
                open = Some((video.clone(), rect));
            }
            if action {
                queued = Some(video.clone());
            }
            ui.separator();
        }
        // A podcast's further episodes, a page at a time.
        if podcast && self.remote_playlist_next.is_some() {
            ui.add_space(10.0);
            if self.remote_playlist_more_loading {
                ui.horizontal(|ui| {
                    t::spinner(ui);
                    ui.label(RichText::new("Loading more episodes…").size(12.0).color(t::dim_2()));
                });
            } else if t::quiet_button(ui, "Load more episodes").clicked() {
                self.more_podcast_episodes();
            }
        }
        if let Some(video) = queued {
            self.queue.push(video);
            self.persist_queue();
            self.toast("Added to queue");
        } else if let Some((card, rect)) = open {
            self.begin_open(card, rect);
        }
    }

    fn view_stats(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                t::h1(ui, "Statistics");
                t::sub(ui, "Watch time is counted only while mpv reports playback");
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if self.stats_reset_armed {
                    "Click again to confirm"
                } else {
                    "Reset statistics"
                };
                if t::danger_button(ui, label).clicked() {
                    if self.stats_reset_armed {
                        let _ = self.with_db(|conn| db::reset_watch_stats(conn));
                        self.stats_reset_armed = false;
                        self.watch_acc = 0.0;
                        self.last_flush = Instant::now();
                        self.stats = Load::Idle;
                        self.ensure_loaded();
                    } else {
                        self.stats_reset_armed = true;
                    }
                }
            });
        });
        ui.add_space(14.0);

        let stats = match &self.stats {
            Load::Ready(stats) => stats.clone(),
            Load::Failed(err) => {
                let message = err.clone();
                self.error_block(ui, &message, Which::Stats);
                return;
            }
            _ => {
                t::spinner(ui);
                return;
            }
        };

        let cards = [
            ("Total watch time", t::format_long(stats.total_seconds), if stats.devices > 1 { format!("Across {} devices", stats.devices) } else { "On this device".to_string() }),
            ("This week", t::format_long(stats.week_seconds), format!("Today: {}", t::format_long(stats.today_seconds))),
            ("Videos opened", stats.total_videos.to_string(), format!("Last 30 days: {}", stats.daily.iter().map(|d| d.videos).sum::<i64>())),
            ("Day streak", stats.streak_days.to_string(), if stats.streak_days > 0 { "Keep it going".to_string() } else { "Watch something today".to_string() }),
        ];

        ui.horizontal_top(|ui| {
            let gap = t::SPACE_3;
            let width = (ui.available_width() - gap * 3.0) / 4.0;
            // The horizontal layout adds its own item spacing as well; use the
            // explicit gap so four cards fit without the last one clipping.
            ui.spacing_mut().item_spacing.x = 0.0;
            let card_count = cards.len();
            for (index, (label, value, hint)) in cards.into_iter().enumerate() {
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 92.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        t::card_frame().show(ui, |ui| {
                            // The margin is 16 a side and the hairline 1.
                            ui.set_width(width - 34.0);
                            t::caption(ui, label);
                            ui.label(RichText::new(value).font(t::semibold(24.0)).extra_letter_spacing(-0.3));
                            ui.label(RichText::new(hint).size(11.0).color(t::dim_2()));
                        });
                    },
                );
                if index + 1 < card_count {
                    ui.add_space(gap);
                }
            }
        });

        ui.add_space(18.0);
        t::section(ui, "Last 30 days");
        t::panel_frame().show(ui, |ui| {
            let height = 160.0;
            // Leave room for the floating page scrollbar and the right-hand
            // date label instead of painting them into the window edge.
            let width = (ui.available_width() - 16.0).max(40.0);
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
            let painter = ui.painter();
            let count = stats.daily.len().max(1);
            let step = rect.width() / count as f32;
            let max = stats
                .daily
                .iter()
                .map(|day| day.seconds)
                .max()
                .unwrap_or(0)
                .max(1) as f32;

            for (index, day) in stats.daily.iter().enumerate() {
                let bar_height = (day.seconds as f32 / max) * (height - 22.0);
                let bar = Rect::from_min_size(
                    egui::pos2(
                        rect.left() + index as f32 * step + 2.0,
                        rect.bottom() - 16.0 - bar_height.max(3.0),
                    ),
                    Vec2::new((step - 4.0).max(2.0), bar_height.max(3.0)),
                );
                let color = if day.seconds > 0 { t::dim() } else { t::panel_3() };
                painter.rect_filled(bar, CornerRadius::same(t::RADIUS_SMALL), color);
            }
            painter.text(
                egui::pos2(rect.left(), rect.bottom()),
                Align2::LEFT_BOTTOM,
                stats.daily.first().map(|d| d.day.clone()).unwrap_or_default(),
                t::regular(11.0),
                t::dim_2(),
            );
            painter.text(
                egui::pos2(rect.right(), rect.bottom()),
                Align2::RIGHT_BOTTOM,
                stats.daily.last().map(|d| d.day.clone()).unwrap_or_default(),
                t::regular(11.0),
                t::dim_2(),
            );

            if let Some(pos) = response.hover_pos() {
                let index = (((pos.x - rect.left()) / step) as usize).min(count - 1);
                if let Some(day) = stats.daily.get(index) {
                    // Under the hovered day's bar, not the middle of the chart.
                    let column = Rect::from_min_size(
                        egui::pos2(rect.left() + index as f32 * step, rect.top()),
                        Vec2::new(step, rect.height()),
                    );
                    response.hint_at(column, format!("{} · {}", day.day, t::format_long(day.seconds)));
                }
            }
        });

        ui.add_space(18.0);
        t::section(ui, "Most watched channels");
        t::panel_frame().show(ui, |ui| {
            if stats.top_channels.is_empty() {
                ui.label(RichText::new("No channel data yet.").size(12.0).color(t::dim_2()));
                return;
            }
            let top = stats.top_channels[0].seconds.max(1);
            for channel in &stats.top_channels {
                ui.horizontal(|ui| {
                    let gap = 8.0;
                    let value_width = 64.0;
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(Vec2::new(170.0, 16.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(170.0);
                        let name = if channel.channel_name.is_empty() { &channel.channel_id } else { &channel.channel_name };
                        t::cut_label(ui, RichText::new(name).size(13.0));
                    });
                    ui.add_space(gap);
                    let width = (ui.available_width() - value_width - gap * 2.0)
                        .max(40.0);
                    let (bar, _) = ui.allocate_exact_size(Vec2::new(width, 8.0), Sense::hover());
                    ui.painter().rect_filled(bar, CornerRadius::same(t::RADIUS_SMALL), t::panel_3());
                    let fill = Rect::from_min_size(
                        bar.min,
                        Vec2::new(
                            bar.width() * (channel.seconds as f32 / top as f32).clamp(0.0, 1.0),
                            8.0,
                        ),
                    );
                    ui.painter().rect_filled(fill, CornerRadius::same(t::RADIUS_SMALL), t::dim());
                    ui.add_space(gap);
                    ui.allocate_ui_with_layout(
                        Vec2::new(value_width, 16.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new(t::format_long(channel.seconds))
                                    .size(12.0)
                                    .color(t::dim()),
                            );
                        },
                    );
                });
            }
        });
    }

    fn view_settings(&mut self, ui: &mut Ui) {
        t::h1(ui, "Settings");
        t::sub(ui, "Playback, watch history, AI summaries, cloud sync and local data");
        ui.add_space(14.0);

        let width = ui.available_width().min(SETTINGS_WIDTH);
        ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            // Checkbox boxes, combo boxes, the slider's rail and text fields
            // rest in the card's own colour, so on a card they vanished. On
            // this page only, they take the line colour and fields the
            // darker panel.
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.bg_fill = t::line();
            visuals.widgets.inactive.weak_bg_fill = t::line();
            visuals.extreme_bg_color = t::panel();
            self.settings_tab_row(ui);
            ui.add_space(16.0);
            match self.settings_tab {
                SettingsTab::Playback => {
                    self.playback_card(ui);
                    ui.add_space(SETTINGS_GAP);
                    self.sponsorblock_card(ui);
                }
                SettingsTab::Interface => self.interface_card(ui),
                SettingsTab::Views => self.views_cards(ui),
                // Like the Library card it acts at once, outside "Save
                // settings", and nothing of it is a setting.
                SettingsTab::Account => settings_card(ui, |ui| self.account_card(ui)),
                SettingsTab::Library => {
                    self.watch_history_card(ui);
                    ui.add_space(SETTINGS_GAP);
                    self.library_card(ui);
                    ui.add_space(SETTINGS_GAP);
                    self.sync_card(ui);
                    ui.add_space(SETTINGS_GAP);
                    self.local_data_card(ui);
                }
                SettingsTab::Ai => self.ai_card(ui),
            }
        });
    }

    /// The Views tab: a card per page, a switch per part of it. They act at
    /// once, like the top-bar pin, and sync with the other preferences.
    fn views_cards(&mut self, ui: &mut Ui) {
        for (index, card) in VIEW_CARDS.iter().enumerate() {
            if index > 0 {
                ui.add_space(SETTINGS_GAP);
            }
            settings_card(ui, |ui| {
                ui.label(RichText::new(card.title).font(t::semibold(15.0)));
                ui.label(RichText::new(card.help).size(12.0).color(t::dim_2()));
                ui.add_space(10.0);
                for &switch in card.switches {
                    let mut on = self.views.shows(switch);
                    if t::checkbox(ui, &mut on, switch.label()).changed() {
                        self.set_view(switch, on);
                    }
                }
            });
        }
    }

    fn set_view(&mut self, switch: ViewSwitch, on: bool) {
        self.views.set(switch, on);
        let stored = self.with_db(|conn| db::set_setting(conn, switch.key(), if on { "1" } else { "0" }));
        if let Some(Err(err)) = stored {
            eprintln!("[views] could not store {}: {err}", switch.key());
            self.toast("Couldn’t save that change");
        }
    }

    /// The tabs, and on a tab with settings that wait for it, the Save action
    /// and the line saying so, at the right end. When the row is too narrow
    /// for that line it goes under the row, still at the right.
    fn settings_tab_row(&mut self, ui: &mut Ui) {
        const NOTE: &str = "Changes apply when you save settings.";
        let note = || RichText::new(NOTE).size(11.0).color(t::dim_2());
        let note_width =
            ui.fonts(|fonts| fonts.layout_no_wrap(NOTE.to_string(), t::regular(11.0), t::dim_2()).size().x);
        let mut note_below = false;
        let mut save_below = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for tab in SettingsTab::ALL {
                let chip = settings_tab_chip(ui, self.settings_tab == tab, tab.label());
                if tab == SettingsTab::Interface && focus_aid("settings-tab") {
                    chip.request_focus();
                }
                if chip.clicked() {
                    self.settings_tab = tab;
                }
            }
            // In a narrow window the tabs leave no room for Save at the
            // row's end; it moves under the row, still at the right.
            if self.settings_tab.shows_save() && ui.available_width() >= SAVE_BUTTON_ROOM {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = t::SPACE_3;
                    if t::accent_button(ui, "Save settings").clicked() {
                        self.save_settings();
                    }
                    if ui.available_width() >= note_width + t::SPACE_3 {
                        ui.label(note());
                    } else {
                        note_below = true;
                    }
                });
            } else if self.settings_tab.shows_save() {
                save_below = true;
            }
        });
        if save_below {
            ui.add_space(t::SPACE_1);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), t::CONTROL_HEIGHT),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = t::SPACE_3;
                    if t::accent_button(ui, "Save settings").clicked() {
                        self.save_settings();
                    }
                    ui.label(note());
                },
            );
        } else if note_below {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| ui.label(note()));
        }
    }

    /// The Playback card.
    fn playback_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("Playback").font(t::semibold(15.0)));
            ui.label(
                RichText::new(
                    "Choose whether video is drawn inside UnlistD or opened in a separate mpv window.",
                )
                .size(12.0)
                .color(t::dim_2()),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = t::SPACE_1;
                for (value, label) in [("embedded", "Inside UnlistD"), ("mpv", "Separate MPV window")] {
                    if settings_tab_chip(ui, self.settings.playback == value, label).clicked() {
                        self.settings.playback = value.to_string();
                    }
                }
            });
            if self.settings.playback == "embedded" {
                ui.add_space(8.0);
                t::checkbox(ui, 
                    &mut self.settings.wide_player,
                    "Full-width player (hide Up next)",
                );
                ui.label(
                    RichText::new(
                        "Stretch the built-in player across the page and hide the Up next rail.",
                    )
                    .size(11.0)
                    .color(t::dim_2()),
                );
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Default playback speed").size(12.0).color(t::dim()));
            let mut speed = self.settings.playback_speed;
            // The rail rests in the line colour (see view_settings); the part
            // up to the handle is filled with the accent.
            let changed = ui
                .scope(|ui| {
                    t::slider_style(ui);
                    ui.spacing_mut().slider_width = 260.0;
                    ui.add(
                        egui::Slider::new(&mut speed, 0.25..=4.0)
                            .suffix("×")
                            .fixed_decimals(2)
                            .trailing_fill(true),
                    )
                    .changed()
                })
                .inner;
            if changed {
                self.settings.playback_speed = speed;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Default quality").size(12.0).color(t::dim()),
                );
                let mut quality =
                    Quality::from_setting(&self.settings.quality);
                egui::ComboBox::from_id_salt("settings-quality")
                    .selected_text(quality.label())
                    .width(130.0)
                    .show_ui(ui, |ui| {
                        t::neutral_choices(ui);
                        for option in Quality::ALL {
                            ui.selectable_value(
                                &mut quality,
                                option,
                                option.label(),
                            );
                        }
                    });
                self.settings.quality = quality.setting().to_string();
            });
            ui.add_space(8.0);
            t::checkbox(ui, 
                &mut self.settings.previews,
                "Enable thumbnail previews",
            );
            ui.label(
                RichText::new(
                    "Hover a thumbnail to play a short muted preview after a moment.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            ui.add_space(8.0);
            self.streamlink_setting(ui);
            ui.add_space(8.0);
            self.hardware_decoding_setting(ui);
            ui.add_space(8.0);
            self.away_picture_setting(ui);
            if self.settings.playback == "mpv" {
                ui.add_space(8.0);
                ui.label(RichText::new("mpv executable").size(12.0).color(t::dim()));
                let width = ui.available_width();
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.mpv_path).margin(t::FIELD_MARGIN)
                        .hint_text("Automatic (recommended)")
                        .desired_width(width),
                );
                ui.label(
                    RichText::new(
                        "Requires mpv. Leave blank to use a bundled mpv, a Homebrew install, or mpv on PATH. History and resume time still update while MPV plays.",
                    )
                    .size(11.0)
                    .color(t::dim_2()),
                );
            }
        });
    }

    /// The Interface card.
    fn interface_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("Interface").font(t::semibold(15.0)));
            ui.label(
                RichText::new("Small behaviours that change how the app feels.")
                    .size(12.0)
                    .color(t::dim_2()),
            );
            ui.add_space(10.0);
            t::checkbox(ui, 
                &mut self.settings.gamepad_enabled,
                "Enable gamepad controls",
            );
            ui.label(
                RichText::new(
                    "A, B, X and the D-pad drive playback while a video is open. Applied when you save.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            ui.add_space(12.0);
            ui.label(RichText::new("Color theme").size(12.0).color(t::dim()));
            let mut appearance = self.settings.appearance;
            // Debug aid for captures: `UNLISTD_SHOT_MENU=appearance` shows
            // the list open, with its chosen entry.
            if self.shot_menu("appearance") {
                // The id egui gives the box's list: its salt is an `Id`.
                let combo = ui.make_persistent_id(egui::Id::new("appearance"));
                egui::Popup::open_id(ui.ctx(), combo.with("popup"));
            }
            egui::ComboBox::from_id_salt("appearance").selected_text(appearance.label()).show_ui(ui, |ui| {
                t::neutral_choices(ui);
                for choice in t::Appearance::ALL {
                    ui.selectable_value(&mut appearance, choice, choice.label());
                }
            });
            if appearance != self.settings.appearance {
                if self.with_db(|conn| db::set_setting(conn, "appearance", appearance.key()).is_ok()) == Some(true) {
                    self.settings.appearance = appearance;
                    appearance.apply(ui.ctx());
                } else {
                    self.toast("Could not save the color theme");
                }
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Icon skin").size(12.0).color(t::dim()));
            let current_skin = if self.settings.icon_skin.is_empty() {
                "UnlistD (built-in)".to_string()
            } else if self.settings.icon_skin == t::SF_SYMBOLS_ID {
                t::SF_SYMBOLS_NAME.to_string()
            } else {
                self.skins
                    .iter()
                    .find(|skin| skin.id == self.settings.icon_skin)
                    .map(|skin| skin.name.clone())
                    .unwrap_or_else(|| {
                        format!("{} (missing)", self.settings.icon_skin)
                    })
            };
            let mut chosen = self.settings.icon_skin.clone();
            egui::ComboBox::from_id_salt("icon_skin")
                .width(190.0)
                .selected_text(current_skin)
                .show_ui(ui, |ui| {
                    t::neutral_choices(ui);
                    ui.selectable_value(
                        &mut chosen,
                        String::new(),
                        "UnlistD (built-in)",
                    );
                    #[cfg(target_os = "macos")]
                    ui.selectable_value(
                        &mut chosen,
                        t::SF_SYMBOLS_ID.to_string(),
                        t::SF_SYMBOLS_NAME,
                    );
                    for skin in &self.skins {
                        ui.selectable_value(
                            &mut chosen,
                            skin.id.clone(),
                            skin.name.as_str(),
                        );
                    }
                });
            if chosen != self.settings.icon_skin {
                self.settings.icon_skin = chosen;
                let skin_id = self.settings.icon_skin.clone();
                let _ = self.with_db(|conn| {
                    db::set_setting(conn, "icon_skin", &skin_id)
                });
                self.apply_icon_skin(ui.ctx(), true);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if t::quiet_button(ui, "Rescan skins").clicked() {
                    self.skins = t::scan_skins(&skins_dir());
                    self.apply_icon_skin(ui.ctx(), true);
                }
                let path = skins_dir().display().to_string();
                t::cut_label(ui, RichText::new(format!("Folder: {path}")).size(11.0).color(t::dim_2()));
            });
            ui.label(
                RichText::new(
                    "Optional. A folder skin, or the system SF Symbols on macOS; nothing leaves this machine.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            ui.add_space(12.0);
            let mut hover = self.settings.sidebar_hover;
            if t::checkbox(ui, &mut hover, "Reveal the sidebar on hover").changed() {
                self.settings.sidebar_hover = hover;
                self.sidebar_hover = hover;
                if !hover {
                    self.sidebar_reveal = if self.sidebar_visible { 1.0 } else { 0.0 };
                }
                let _ = self.with_db(|conn| {
                    db::set_setting(conn, "sidebar_hover", if hover { "1" } else { "0" })
                });
            }
            ui.label(
                RichText::new(
                    "Slides in when the pointer touches the left edge. The top-bar button then pins it open.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            ui.add_space(8.0);
            let mut pinned = self.settings.top_bar_pinned;
            if t::checkbox(ui, &mut pinned, "Keep the top bar and window buttons pinned")
                .changed()
            {
                self.settings.top_bar_pinned = pinned;
                self.set_top_bar_pinned(pinned);
                let _ = self.with_db(|conn| {
                    db::set_setting(conn, "top_bar_pinned", if pinned { "1" } else { "0" })
                });
            }
            ui.label(
                RichText::new(
                    "Off, they hide until the pointer touches the top edge of the window.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            ui.add_space(8.0);
            let mut zoom = self.settings.watch_zoom;
            if t::checkbox(ui, &mut zoom, "Expand the thumbnail into the player")
                .changed()
            {
                self.settings.watch_zoom = zoom;
                self.watch_zoom = zoom;
                if !zoom {
                    self.opening = None;
                    self.closing = None;
                }
                let _ = self.with_db(|conn| {
                    db::set_setting(conn, "watch_zoom", if zoom { "1" } else { "0" })
                });
            }
            ui.label(
                RichText::new(
                    "Opening a video grows the thumbnail you clicked into the player instead of cutting.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
            ui.add_space(12.0);
            ui.label(RichText::new("Animation speed").size(12.0).color(t::dim()));
            ui.horizontal(|ui| {
                for (preset, label) in
                    [("slow", "Slow"), ("normal", "Normal"), ("fast", "Fast"), ("off", "Off")]
                {
                    let selected = self.settings.anim_speed == preset;
                    if settings_tab_chip(ui, selected, label).clicked() && !selected {
                        self.set_anim_speed(preset);
                    }
                }
                if self.settings.anim_speed != "normal"
                    && t::quiet_button(ui, "Reset").clicked()
                {
                    self.set_anim_speed("normal");
                }
            });
            ui.label(
                RichText::new(
                    "Controls the sidebar slide, the video open/close transitions and the mini player. Off moves everything at once. Normal is the default.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
        });
    }

    /// The Watch history card.
    fn watch_history_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("Watch history").font(t::semibold(15.0)));
            ui.add_space(10.0);
            t::checkbox(ui, 
                &mut self.settings.history_enabled,
                "Record history and watch time",
            );
        });
    }

    /// The SponsorBlock card.
    fn sponsorblock_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("SponsorBlock").font(t::semibold(15.0)));
            ui.label(
                RichText::new(
                    "On unless you turn it off. UnlistD asks SponsorBlock (sponsor.ajay.app) which parts of the current video are sponsor segments and jumps over them. The request carries the chosen categories and four characters of a hash of the video ID, not the ID itself — no account, history or watch position.",
                )
                .size(12.0)
                .color(t::dim_2()),
            );
            ui.add_space(10.0);
            t::checkbox(ui, 
                &mut self.settings.sponsor_enabled,
                "Skip sponsor segments automatically",
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new("Categories to skip")
                    .size(12.0)
                    .color(t::dim()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.sponsor_categories).margin(t::FIELD_MARGIN)
                    .hint_text("sponsor,selfpromo,intro,outro")
                    .desired_width(ui.available_width()),
            );
            ui.label(
                RichText::new(
                    "Comma separated. Common values: sponsor, selfpromo, intro, outro, interaction, filler. Only “skip” segments are used; mute and highlight segments are left alone.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
        });
    }

    /// The AI summaries card.
    fn ai_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("AI summaries").font(t::semibold(15.0)));
            ui.label(
                RichText::new(
                    "Off by default. When you press Summarize or ask something about a video, UnlistD sends the video's caption text, title and channel name, with your request, to the provider below. Nothing is sent automatically, and summaries are cached locally.",
                )
                .size(12.0)
                .color(t::dim_2()),
            );
            ui.add_space(10.0);
            t::checkbox(ui, &mut self.settings.ai_enabled, "Enable AI summaries");
            // Every browser sign-in active now, whichever provider is shown:
            // they last until the app closes and are never stored.
            let signed_in: Vec<String> = crate::summary::Provider::ALL
                .into_iter()
                .filter_map(|option| self.ai_sign_in(option))
                .collect();
            if !signed_in.is_empty() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("Signed in: {}", signed_in.join(", ")))
                        .size(12.0)
                        .color(t::accent_soft()),
                );
            }
            ui.add_space(8.0);
            let provider = self.settings.ai_provider;
            ui.label(RichText::new("Provider").size(12.0).color(t::dim()));
            let mut chosen = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for option in crate::summary::Provider::ALL {
                    let label = if self.ai_sign_in(option).is_some() {
                        format!("{} · Signed in", option.label())
                    } else {
                        option.label().to_string()
                    };
                    if t::choice_chip(ui, option == provider, &label).clicked() && option != provider {
                        chosen = Some(option);
                    }
                }
            });
            if let Some(option) = chosen {
                self.select_ai_provider(option);
            }
            let provider = self.settings.ai_provider;
            ui.add_space(8.0);
            ui.label(RichText::new("Endpoint").size(12.0).color(t::dim()));
            match provider.endpoint() {
                // A named provider's address is fixed, so it is shown, not typed.
                Some(endpoint) => {
                    ui.label(RichText::new(endpoint).size(13.0).color(t::dim_2()));
                }
                None => {
                    let width = ui.available_width();
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.ai_endpoint).margin(t::FIELD_MARGIN)
                            .hint_text("http://localhost:11434/v1")
                            .desired_width(width),
                    );
                }
            }
            ui.add_space(8.0);
            let signed_in_use = self.ai_signed_in_use();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Model").size(12.0).color(t::dim()));
                    let (model, default) = if self.using_chatgpt() {
                        (&mut self.chatgpt_model, "gpt-6.2-sol")
                    } else {
                        (&mut self.settings.ai_model, provider.default_model())
                    };
                    ui.add(egui::TextEdit::singleline(model).margin(t::FIELD_MARGIN)
                        .hint_text(default).desired_width(220.0));
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("API key").size(12.0).color(t::dim()));
                    let hint = if signed_in_use {
                        "Not needed: signed in"
                    } else if self.settings.has_ai_key {
                        "Stored — leave blank to keep"
                    } else {
                        provider.key_hint()
                    };
                    let key = ui.add(
                        egui::TextEdit::singleline(&mut self.settings.ai_key).margin(t::FIELD_MARGIN)
                            .password(true)
                            .hint_text(hint)
                            .desired_width(280.0),
                    );
                    if key.changed() {
                        self.ai_models = None;
                    }
                });
            });
            ui.add_space(2.0);
            ui.label(RichText::new(provider.key_note()).size(11.0).color(t::dim_2()));
            ui.add_space(8.0);
            self.ai_model_picker(ui, provider);
            use crate::summary::Provider;
            let model = self.effective_ai_model();
            let efforts: Vec<&str> = if provider == Provider::OpenRouter {
                self.router_model_efforts.get(&crate::summary::router_catalog_id(model)).into_iter().flatten().map(String::as_str).collect()
            } else {
                provider.efforts(model).to_vec()
            };
            if !efforts.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Reasoning effort");
                    let selected = self.settings.ai_effort.as_str();
                    let label = if efforts.contains(&selected) { selected } else { "Provider default" };
                    egui::ComboBox::from_id_salt("ai-effort")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.settings.ai_effort, String::new(), "Provider default");
                            for value in efforts {
                                ui.selectable_value(&mut self.settings.ai_effort, value.to_string(), value);
                            }
                        });
                });
            }
            if provider == Provider::OpenAi {
                // The choice between the sign-in and the saved key, made
                // while the sign-in is drawn and kept once it is.
                let mut prefer = None;
                ui.horizontal_wrapped(|ui| {
                    if let Some(session) = &self.chatgpt_session {
                        let shown = if self.using_chatgpt() { "in use" } else { "not in use" };
                        ui.label(
                            RichText::new(format!("ChatGPT signed in as {} · {shown}", session.email))
                                .color(t::accent_soft()),
                        );
                        if self.using_chatgpt() {
                            if self.settings.has_ai_key && t::quiet_button(ui, "Use saved API key").clicked() {
                                prefer = Some(false);
                                self.ai_models = None;
                            }
                        } else if t::quiet_button(ui, "Use ChatGPT").clicked() {
                            prefer = Some(true);
                            self.settings.ai_key.clear();
                            self.ai_models = None;
                        }
                        if t::quiet_button(ui, "Disconnect").clicked() {
                            let session = Arc::clone(session);
                            self.chatgpt_session = None;
                            let _ = self.with_db(|conn| crate::summary_auth::save_chatgpt(conn, None));
                            self.ai_models = None;
                            self.spawn(async move { Msg::ChatGptRevoked(session.revoke().await) });
                        }
                    } else if ui.add_enabled_ui(!self.ai_auth_busy, |ui| t::quiet_button(ui, "Continue with ChatGPT")).inner.clicked() {
                        self.ai_auth_busy = true;
                        let tx = self.tx.clone();
                        let ctx = self.ctx.clone();
                        let host = format!("urn:uuid:{}", self.device);
                        self.spawn(async move {
                            let result = crate::summary_auth::chatgpt_sign_in(&host, move |url| {
                                let _ = tx.send(Msg::AiAuthOpen(url));
                                ctx.request_repaint();
                            }).await;
                            Msg::ChatGptAuthFinished(result)
                        });
                    } else if self.ai_auth_busy {
                        ui.label("Waiting for browser authorization…");
                    }
                });
                if let Some(prefer) = prefer {
                    self.set_prefer_chatgpt(prefer);
                }
            }
            if provider == Provider::OpenRouter {
                ui.horizontal_wrapped(|ui| {
                    if self.openrouter_session_key.is_some() {
                        let shown = if self.settings.ai_key.trim().is_empty() {
                            "in use"
                        } else {
                            "not in use while a key is typed"
                        };
                        ui.label(
                            RichText::new(format!("OpenRouter signed in · {shown}"))
                                .color(t::accent_soft()),
                        );
                        if t::quiet_button(ui, "Disconnect").clicked() {
                            self.openrouter_session_key = None;
                            let _ = self.with_db(|conn| crate::summary_auth::save_openrouter_key(conn, None));
                        }
                    } else if ui.add_enabled_ui(!self.ai_auth_busy, |ui| t::quiet_button(ui, "Connect OpenRouter")).inner.clicked() {
                        self.ai_auth_busy = true;
                        let tx = self.tx.clone();
                        let ctx = self.ctx.clone();
                        self.spawn(async move {
                            let result = crate::summary_auth::openrouter_sign_in(move |url| {
                                let _ = tx.send(Msg::AiAuthOpen(url));
                                ctx.request_repaint();
                            }).await;
                            Msg::AiAuthFinished(result)
                        });
                    } else if self.ai_auth_busy {
                        ui.label("Waiting for browser authorization…");
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if t::quiet_button(ui, "Test connection").clicked() {
                    self.test_ai_connection();
                }
                match &self.ai_test {
                    Load::Idle => {
                        let note = if signed_in_use {
                            "Sends one short prompt through your sign-in."
                        } else {
                            "Sends one short prompt using the key you entered or saved."
                        };
                        ui.label(RichText::new(note).size(11.0).color(t::dim_2()));
                    }
                    Load::Loading => {
                        t::spinner(ui);
                        ui.label(
                            RichText::new("Contacting the endpoint…")
                                .size(11.0)
                                .color(t::dim_2()),
                        );
                    }
                    Load::Ready(reply) => {
                        ui.label(
                            RichText::new(format!("Connected — replied “{reply}”"))
                                .size(11.0)
                                .color(t::dim()),
                        );
                    }
                    Load::Failed(err) => {
                        ui.label(
                            RichText::new(err).size(11.0).color(t::danger()),
                        );
                    }
                }
            });
        });
    }

    /// "Browse models": the provider's own list, searchable, and a click puts
    /// the model in the Model field.
    fn ai_model_picker(&mut self, ui: &mut Ui, provider: crate::summary::Provider) {
        let chatgpt = self.using_chatgpt();
        let shown = self.ai_models.as_ref().is_some_and(|catalog| {
            catalog.provider == provider
                && catalog.chatgpt == chatgpt
                && (provider.endpoint().is_some() || catalog.endpoint == self.settings.ai_endpoint.trim())
        });
        ui.horizontal(|ui| {
            let label = if shown { "Refresh models" } else { "Browse models" };
            if t::quiet_button(ui, label).clicked() {
                self.browse_ai_models();
            }
            if shown && t::quiet_button(ui, "Close").clicked() {
                self.ai_models = None;
            }
        });
        let Some(catalog) = self.ai_models.as_ref().filter(|_| shown) else { return };
        let mut picked = None;
        match &catalog.models {
            Load::Idle => {}
            Load::Loading => {
                ui.horizontal(|ui| {
                    t::spinner(ui);
                    ui.label(RichText::new("Asking for the list of models…").size(11.0).color(t::dim_2()));
                });
            }
            Load::Failed(err) => {
                ui.label(RichText::new(err).size(11.0).color(t::danger()));
            }
            Load::Ready(models) => {
                ui.add_space(6.0);
                let width = ui.available_width();
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_model_search)
                        .margin(t::FIELD_MARGIN)
                        .hint_text(format!("Search {} models", models.len()))
                        .desired_width(width),
                );
                let search = self.ai_model_search.trim().to_ascii_lowercase();
                ui.add_space(4.0);
                tall_list(ui, 0.65).id_salt("ai-models").show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let matching = models.iter().filter(|model| {
                        search.is_empty()
                            || model.id.to_ascii_lowercase().contains(&search)
                            || model.name.to_ascii_lowercase().contains(&search)
                    });
                    for model in matching {
                        let chosen = self.effective_ai_model() == model.id;
                        let title = if model.name.is_empty() { model.id.clone() } else { format!("{}  ·  {}", model.name, model.id) };
                        let mut facts = Vec::new();
                        if let Some(context) = model.context {
                            facts.push(format!("{} tokens of context", t::format_compact(context)));
                        }
                        if let Some((input, output)) = model.price {
                            facts.push(format!("${input:.2} in, ${output:.2} out per million tokens"));
                        }
                        let response = t::menu_item(ui, &title);
                        if !facts.is_empty() {
                            ui.label(RichText::new(facts.join("  ·  ")).size(11.0).color(t::dim_2()));
                        }
                        if chosen {
                            ui.label(RichText::new("In use").size(11.0).color(t::accent_soft()));
                        }
                        if response.clicked() {
                            picked = Some(model.id.clone());
                        }
                        ui.add_space(4.0);
                    }
                });
            }
        }
        if let Some(id) = picked {
            if self.using_chatgpt() {
                self.chatgpt_model = id;
            } else {
                self.settings.ai_model = id;
            }
        }
    }

    /// The Cross-device sync card.
    fn sync_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("Cross-device sync").font(t::semibold(15.0)));
            ui.label(
                RichText::new(
                    "Subscriptions, history, watch time, saved videos, playlists and settings are written as one JSON snapshot into storage you control. No account, no server in the middle.",
                )
                .size(12.0)
                .color(t::dim_2()),
            );
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = t::SPACE_1;
                for (value, label) in [
                    ("off", "Off"),
                    ("cloud", "Cloud account"),
                    ("folder", "Folder"),
                    ("rclone", "rclone"),
                    ("webdav", "WebDAV"),
                ] {
                    if settings_tab_chip(ui, self.settings.sync_mode == value, label).clicked() {
                        self.settings.sync_mode = value.to_string();
                    }
                }
            });
            ui.add_space(10.0);

            if self.settings.sync_mode == "cloud" {
                // List every client UnlistD knows. The ones whose
                // desktop app is not signed in on this machine stay
                // visibly disabled, so they read as "not installed"
                // rather than as a build that lacks them.
                let clouds = &self.sync_clouds;
                ui.label(
                    RichText::new(
                        "UnlistD writes into the folder a signed-in desktop client already syncs, so only installed clients can be picked here. Folder and WebDAV below work with anything else.",
                    )
                    .size(12.0)
                    .color(t::dim_2()),
                );
                ui.add_space(8.0);
                let mut chosen: Option<String> = None;
                ui.horizontal_wrapped(|ui| {
                    for (key, label) in sync::supported_clouds() {
                        let mount = clouds.iter().find(|cloud| cloud.key == key);
                        let active = self.settings.sync_cloud == key;
                        let button = ui
                            .add_enabled_ui(mount.is_some(), |ui| t::chip(ui, active, label, 12.0, 28.0))
                            .inner;
                        let hint = match mount {
                            Some(cloud) => cloud.path.display().to_string(),
                            None => format!(
                                "Install {label} and sign in to its desktop app, then reopen this page."
                            ),
                        };
                        if button
                            .hint(hint)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            chosen = Some(key.to_string());
                        }
                    }
                });
                if let Some(key) = chosen {
                    self.settings.sync_cloud = key;
                    self.settings.sync_auto = true;
                    self.save_settings();
                    self.sync_now();
                }
                if let Some(mount) = self.sync_clouds.iter().find(|mount| mount.key == self.settings.sync_cloud) {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(mount.path.display().to_string())
                            .size(11.0)
                            .color(t::dim_2()),
                    );
                }
            }

            if self.settings.sync_mode == "folder" {
                ui.label(
                    RichText::new("Folder kept in sync by iCloud Drive, OneDrive, Dropbox…")
                        .size(12.0)
                        .color(t::dim()),
                );
                let width = ui.available_width();
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.sync_folder).margin(t::FIELD_MARGIN)
                        .hint_text("~/Library/Mobile Documents/com~apple~CloudDocs/UnlistD")
                        .desired_width(width),
                );
                if !self.sync_clouds.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for mount in &self.sync_clouds {
                            if t::button(ui, t::Kind::Quiet, mount.label, 12.0, Vec2::new(0.0, 28.0)).clicked() {
                                self.settings.sync_folder = mount.path.display().to_string();
                            }
                        }
                    });
                }
            }

            if self.settings.sync_mode == "webdav" {
                ui.label(RichText::new("WebDAV address").size(12.0).color(t::dim()));
                let width = ui.available_width();
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.webdav_url).margin(t::FIELD_MARGIN)
                        .hint_text("https://cloud.example.com/remote.php/dav/files/you/UnlistD")
                        .desired_width(width),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Username").size(12.0).color(t::dim()));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.webdav_user).margin(t::FIELD_MARGIN)
                                .desired_width(240.0),
                        );
                    });
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Password").size(12.0).color(t::dim()));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.webdav_pass).margin(t::FIELD_MARGIN)
                                .password(true)
                                .hint_text(if self.settings.has_password {
                                    "Stored — leave blank to keep"
                                } else {
                                    "App password"
                                })
                                .desired_width(240.0),
                        );
                    });
                });
                ui.label(
                    RichText::new("Stored locally in UnlistD's database, never in the synced file.")
                        .size(11.0)
                        .color(t::dim_2()),
                );
            }

            if self.settings.sync_mode == "rclone" {
                ui.label(RichText::new("rclone remote").size(12.0).color(t::dim()));
                if !self.settings.rclone_remotes.is_empty() {
                    let remotes = self.settings.rclone_remotes.clone();
                    let current = self.settings.sync_rclone.clone();
                    let mut chosen: Option<String> = None;
                    ui.horizontal_wrapped(|ui| {
                        for name in remotes {
                            let path = format!("{name}:UnlistD");
                            let active = current == path;
                            let button = t::chip(ui, active, &name, 12.0, 28.0);
                            if button
                                .hint(format!("Keep the snapshot in {path}"))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                chosen = Some(path);
                            }
                        }
                    });
                    if let Some(path) = chosen {
                        self.settings.sync_rclone = path;
                        self.save_settings();
                        self.sync_now();
                    }
                }
                let width = ui.available_width();
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.sync_rclone).margin(t::FIELD_MARGIN)
                        .hint_text("mega:UnlistD")
                        .desired_width(width),
                );
                ui.label(
                    RichText::new(
                        "One-time setup per machine: run the wizard, choose a new remote, name it mega, pick MEGA, then enter your email, password and 2FA code. UnlistD writes unlistd-sync.json into that remote.",
                    )
                    .size(11.0)
                    .color(t::dim_2()),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if t::quiet_button(ui, "Set up in Terminal").clicked() {
                        self.open_rclone_setup();
                    }
                    if t::quiet_button(ui, "Refresh").clicked() {
                        self.probe_sync_options();
                    }
                    if self.sync_options_loading {
                        t::sub(ui, "Checking sync tools…");
                    } else if let Some(path) = &self.sync_rclone_binary {
                        let label = if self.settings.rclone_ok { "rclone found" } else { "rclone unavailable" };
                        t::sub(ui, &format!("{label} at {}", path.display()));
                    }
                });
            }

            ui.add_space(8.0);
            t::checkbox(ui, &mut self.settings.sync_auto, "Sync automatically");

            ui.add_space(6.0);
            let (state, color, tick) = self.sync_state();
            let detail = if !self.sync_status.last_error.is_empty() {
                self.sync_status.last_error.clone()
            } else if self.sync_status.last_at > 0 {
                format!(
                    "Last synced {} · {}",
                    t::format_relative(self.sync_status.last_at),
                    self.sync_status.target
                )
            } else if self.sync_status.enabled {
                format!("Through {}", self.sync_status.target)
            } else if self.sync_status.mode.is_empty() || self.sync_status.mode == "off" {
                "Everything stays on this device.".to_string()
            } else {
                self.sync_status.target.clone()
            };
            ui.horizontal_wrapped(|ui| {
                Self::sync_state_icon(ui, tick, color);
                ui.label(RichText::new(state).font(t::semibold(12.0)).color(color));
                ui.label(RichText::new(detail).size(12.0).color(t::dim_2()));
            });

            ui.add_space(10.0);
            // "Save settings" for the choices above is in the tab row.
            ui.horizontal(|ui| {
                if t::quiet_button(ui, if self.sync_busy { "Syncing…" } else { "Sync now" })
                    .clicked()
                    && !self.sync_busy
                {
                    self.sync_now();
                }
            });
        });
    }

    /// The Library card. Its buttons act at once: nothing here waits for
    /// "Save settings".
    fn library_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("Library").font(t::semibold(15.0)));
            ui.label(
                RichText::new(
                    "Bring your subscriptions over from YouTube: export “YouTube and YouTube Music” at takeout.google.com, then choose the zip or its subscriptions.csv. A library file holds your subscriptions, history, saved videos and playlists, to keep as a backup or move to another install.",
                )
                .size(12.0)
                .color(t::dim_2()),
            );
            ui.add_space(10.0);
            ui.add_enabled_ui(!self.library_busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (label, job) in [
                        ("Import from Google Takeout…", LibraryJob::Takeout),
                        ("Export library…", LibraryJob::Export),
                        ("Import library…", LibraryJob::Import),
                    ] {
                        if t::quiet_button(ui, label).clicked() {
                            self.start_library_job(job);
                        }
                    }
                });
            });
            if let Some(note) = &self.library_note {
                let (line, color) = match note {
                    Ok(line) => (line, t::text()),
                    Err(line) => (line, t::danger()),
                };
                ui.add_space(6.0);
                ui.label(RichText::new(line).size(12.0).color(color));
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Importing a library merges it with what is already here, and cannot bring back something deleted after the backup was made.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
        });
    }

    /// The Local data card.
    fn local_data_card(&mut self, ui: &mut Ui) {
        settings_card(ui, |ui| {
            ui.label(RichText::new("Local data").font(t::semibold(15.0)));
            ui.add_space(6.0);
            for (label, value) in [
                ("Database", self.db_path.display().to_string()),
                ("Device ID", self.device.clone()),
                ("App version", update::current_version()),
            ] {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [110.0, 16.0],
                        egui::Label::new(RichText::new(label).size(12.0).color(t::dim_2())),
                    );
                    t::cut_label(ui, RichText::new(value).size(12.0).color(t::dim()));
                });
            }
            ui.add_space(10.0);
            let (status, color) = match &self.update {
                UpdateState::Idle => ("Updates are checked once a day.".to_string(), t::dim_2()),
                UpdateState::Checking => ("Checking for updates…".to_string(), t::dim()),
                UpdateState::Current => (
                    format!("UnlistD {} is the latest version.", update::current_version()),
                    t::dim(),
                ),
                UpdateState::Unpublished => (
                    "GitHub shows no published release of UnlistD, so this copy cannot tell whether it is the latest."
                        .to_string(),
                    t::dim(),
                ),
                UpdateState::Available(release) => (
                    format!("UnlistD {} is available.", release.version),
                    t::text(),
                ),
                UpdateState::Installing => ("Installing the update…".to_string(), t::dim()),
                UpdateState::Downloading => ("Downloading the update…".to_string(), t::dim()),
                UpdateState::Ready => ("Installed. Restarting…".to_string(), t::dim()),
                UpdateState::Downloaded(path) => (
                    format!("Saved to {}", path.display()),
                    t::dim(),
                ),
                UpdateState::Failed { err, .. } => (err.clone(), t::danger()),
            };
            ui.label(RichText::new(status).size(12.0).color(color));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let busy = matches!(
                    self.update,
                    UpdateState::Checking | UpdateState::Installing | UpdateState::Downloading
                );
                let check = t::quiet_button(
                    ui,
                    if matches!(self.update, UpdateState::Checking) {
                        "Checking…"
                    } else {
                        "Check for updates"
                    },
                );
                if check.clicked() && !busy {
                    self.check_updates();
                }
                if self.update.installable().is_some() {
                    let label = if update::can_self_install() {
                        "Update & restart"
                    } else {
                        "Download update"
                    };
                    if t::accent_button(ui, label).clicked() {
                        self.install_update();
                    }
                }
            });
            ui.add_space(6.0);
            t::checkbox(ui, 
                &mut self.settings.auto_update,
                "Check for updates automatically",
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Sync copies subscriptions, history, watch time, saved videos, playlists and UI/playback settings. Credentials and device-only state such as volume stay here.",
                )
                .size(11.0)
                .color(t::dim_2()),
            );
        });
    }

    // ------------------------------------------------------------------ shared

    fn video_grid(&mut self, ui: &mut Ui, cards: &[VideoCard], grid: Grid) {
        use egui::emath::GuiRounding;

        if cards.is_empty() {
            return;
        }
        let titled = self.views.grid_titles(grid);
        // Extraction takes 2.5-3s, which no hover can hide, so warm the first
        // tile as soon as its grid appears: it is the most likely click, and
        // resolving more than one at a time would just contend for CPU and
        // make that first tile slower.
        // A live card is skipped, as it is on hover.
        if let Some(first) = cards.first().filter(|first| !first.live) {
            let height = self.player.quality.height();
            let key = format!("{}:{height}", first.id);
            if self.prefetch_top.as_deref() != Some(key.as_str()) {
                self.prefetch_top = Some(key);
                self.resolve(&first.id, height, stream::Intent::Prefetch);
            }
        }
        let available = ui.available_width();
        let gap = 18.0;
        let min_width = 232.0;
        let columns = (((available + gap) / (min_width + gap)).floor() as usize).max(1);
        let card_width = (available - gap * (columns.saturating_sub(1)) as f32) / columns as f32;
        // Match the thumbnail, gap, and single-line labels laid out by card().
        let spacing = ui.spacing().item_spacing.y;
        let pixels_per_point = ui.pixels_per_point();
        let line_height = |font| {
            ui.fonts(|fonts| fonts.row_height(&font)).round_to_pixels(pixels_per_point)
        };
        // The channel's line and the views and date line.
        let mut text_height = line_height(t::regular(13.0)) * 2.0 + spacing;
        if titled {
            text_height += spacing + line_height(t::medium(14.0));
        }
        let row_height = (card_width * 0.5625).round() + 8.0 + spacing + text_height;

        if self.card_download_menu.as_ref().is_some_and(|(_, popup)| {
            !egui::Popup::is_id_open(ui.ctx(), *popup)
        }) {
            self.card_download_menu = None;
        }
        for row in cards.chunks(columns) {
            let row_width = card_width * row.len() as f32 + gap * (row.len() - 1) as f32;
            let row_rect = Rect::from_min_size(
                ui.next_widget_position(),
                Vec2::new(row_width, row_height),
            );
            if !ui.is_rect_visible(row_rect)
                && !row.iter().any(|card| {
                    self.card_picker.as_ref() == Some(&card.id)
                        || self.card_download_menu.as_ref().is_some_and(|(id, _)| id == &card.id)
                })
            {
                // Keep the scroll extent and subsequent widget IDs stable
                // without laying out or fetching images for offscreen cards.
                ui.advance_cursor_after_rect(row_rect);
                ui.add_space(14.0);
                continue;
            }
            ui.horizontal_top(|ui| {
                ui.set_min_height(row_height);
                ui.spacing_mut().item_spacing.x = gap;
                for card in row {
                    ui.allocate_ui_with_layout(
                        Vec2::new(card_width, row_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            if let Some(thumb) = self.card(ui, card, card_width, titled) {
                                self.begin_open(card.clone(), thumb);
                            }
                        },
                    );
                }
            });
            ui.add_space(14.0);
        }
    }

    fn player_shortcuts(&mut self, ctx: &egui::Context) {
        if !matches!(self.route, Route::Watch(_))
            || !self.player.is_active()
            || ctx.wants_keyboard_input()
        {
            return;
        }
        self.transport_keys(ctx);
        let (o, p, f, chapter, sleep) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::O),
                input.key_pressed(egui::Key::P),
                input.key_pressed(egui::Key::F),
                input.key_pressed(egui::Key::N),
                input.key_pressed(egui::Key::T),
            )
        });
        if o {
            self.set_speed(self.player.speed - 0.25);
        }
        if p {
            self.set_speed(self.player.speed + 0.25);
        }
        // Fullscreen is the big player's; a popped-out picture has its own,
        // and a cast device's picture is on the device.
        if f && self.away.detached != crate::pip::Detached::PopOut && !self.player.is_casting() {
            self.toggle_fullscreen(ctx);
        }
        if chapter {
            self.jump_next_chapter();
        }
        if sleep {
            self.cycle_sleep_timer();
        }
    }

    fn preview_badge(&self, ui: &Ui, thumb: Rect) {
        let galley = ui.painter().layout(
            "Preview".to_string(),
            t::semibold(11.0),
            t::ON_MEDIA,
            120.0,
        );
        let padding = Vec2::new(5.0, 2.0);
        let size = galley.size() + padding * 2.0;
        let rect = Rect::from_min_size(
            egui::pos2(thumb.left() + 7.0, thumb.top() + 7.0),
            size,
        );
        ui.painter().rect_filled(rect, CornerRadius::same(t::RADIUS_SMALL), t::scrim(210));
        ui.painter()
            .galley(rect.min + padding, galley, t::ON_MEDIA);
    }

    /// A wide thumbnail for the Continue watching shelf, with the resume point
    /// drawn directly on the still.
    fn continue_card(&mut self, ui: &mut Ui, entry: &HistoryEntry, width: f32) -> Option<Rect> {
        let mut clicked = false;
        let mut thumb_rect = Rect::NOTHING;
        ui.allocate_ui_with_layout(
            Vec2::new(width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(width);
                let (thumb, response) = ui.allocate_exact_size(
                    Vec2::new(width, width * 0.5625),
                    Sense::click(),
                );
                thumb_rect = thumb;
                self.paint_thumb(ui, thumb, &entry.video_id, "mq");
                let save = self.card_save_button(
                    ui,
                    save_corner(thumb, 26.0),
                    &entry.video_id,
                    response.contains_pointer(),
                    || Self::history_card(entry),
                );
                let copy = self.card_copy_button(
                    ui,
                    copy_corner(thumb, 26.0),
                    &entry.video_id,
                    response.contains_pointer(),
                );
                let over_save = ui.rect_contains_pointer(save) || ui.rect_contains_pointer(copy);
                if entry.duration > 0 && entry.position > 0 {
                    let fraction =
                        (entry.position as f32 / entry.duration as f32).clamp(0.0, 1.0);
                    let track = Rect::from_min_size(
                        egui::pos2(thumb.left(), thumb.bottom() - 4.0),
                        Vec2::new(thumb.width(), 3.0),
                    );
                    ui.painter().rect_filled(track, CornerRadius::same(1), t::scrim(150));
                    ui.painter().rect_filled(
                        Rect::from_min_size(
                            track.min,
                            Vec2::new(track.width() * fraction, track.height()),
                        ),
                        CornerRadius::same(1),
                        t::accent(),
                    );
                }
                let title =
                    t::cut_label_with(ui, RichText::new(&entry.title).size(13.0), |label| label.sense(Sense::click()));
                clicked |= title.clicked() || (response.clicked() && !over_save);
                // The history does not know which of its videos are live.
                if response.hovered() || title.hovered() {
                    self.prefetch_hover(&entry.video_id, false);
                }
                let trailing = if entry.duration > 0 {
                    format!(
                        "{} left",
                        t::format_clock((entry.duration - entry.position).max(0) as f64)
                    )
                } else {
                    "Resume".to_string()
                };
                ui.label(
                    RichText::new(format!("{} · {}", entry.channel_name, trailing))
                        .size(11.0)
                        .color(t::dim_2()),
                );
            },
        );
        if clicked {
            Some(thumb_rect)
        } else {
            None
        }
    }

    fn card(&mut self, ui: &mut Ui, card: &VideoCard, width: f32, titled: bool) -> Option<Rect> {
        let height = (width * 0.5625).round();
        let (thumb, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
        let mut response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if !titled {
            // The title is not under the picture, so the picture names it.
            response = response.hint(&card.title);
        }
        // The card being opened has already lifted off the page; leave an empty
        // cell so only the travelling image is visible.
        let lifted = self
            .opening
            .as_ref()
            .is_some_and(|open| open.card.id == card.id);
        if lifted {
            ui.painter()
                .rect_filled(thumb, CornerRadius::same(t::RADIUS_CARD), t::panel_2());
        } else {
            self.paint_thumb(ui, thumb, &card.id, "mq");
        }
        let previewing = !lifted && self.preview_id.as_deref() == Some(card.id.as_str());
        if previewing {
            self.preview.paint(ui, thumb);
        }
        // Registered after the picture, so it sits on top and takes its own
        // clicks; over it the card neither previews nor opens.
        let over_save = if lifted {
            false
        } else {
            let save = self.card_save_button(
                ui,
                save_corner(thumb, 28.0),
                &card.id,
                response.contains_pointer(),
                || card.clone(),
            );
            let copy = self.card_copy_button(ui, copy_corner(thumb, 28.0), &card.id, response.contains_pointer());
            ui.rect_contains_pointer(save) || ui.rect_contains_pointer(copy)
        };
        if response.hovered() && !lifted && !over_save {
            self.prefetch_hover(&card.id, card.live);
            self.hover_now = Some((
                card.id.clone(),
                card.live,
                Some(Self::preview_start(card.duration)),
            ));
        }
        if self.preview_showing(&card.id) {
            self.preview_badge(ui, thumb);
        }

        let badge = if card.live {
            "LIVE".to_string()
        } else if card.duration > 0 {
            t::format_clock(card.duration as f64)
        } else {
            String::new()
        };
        if !badge.is_empty() {
            let galley =
                ui.painter()
                    .layout(badge, t::semibold(11.0), t::ON_MEDIA, 120.0);
            let padding = Vec2::new(6.0, 2.0);
            let size = galley.size() + padding * 2.0;
            let rect = Rect::from_min_size(
                egui::pos2(thumb.right() - size.x - 7.0, thumb.bottom() - size.y - 7.0),
                size,
            );
            ui.painter().rect_filled(rect, CornerRadius::same(t::RADIUS_SMALL), t::scrim(215));
            ui.painter().galley(rect.min + padding, galley, t::ON_MEDIA);
        }
        ui.add_space(8.0);
        ui.set_max_width(width);
        let title = titled.then(|| {
            t::cut_label_with(ui, RichText::new(&card.title).font(t::medium(14.0)), |label| label.sense(Sense::click()))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
        });
        // The card's menu: a right-click on the picture or the title.
        for owner in std::iter::once(&response).chain(title.iter()) {
            if owner.context_menu(|ui| self.download_entry(ui, card, false)).is_some() {
                self.card_download_menu =
                    Some((card.id.clone(), egui::Popup::default_response_id(owner)));
            }
        }
        let channel = if card.channel_name.is_empty() { "Unknown" } else { &card.channel_name };
        t::cut_label(ui, RichText::new(channel).font(t::regular(13.0)).color(t::dim()));
        // On a line of its own, so a long channel name never cuts off when
        // the video was uploaded.
        t::cut_label(ui, RichText::new(card_meta(card)).font(t::regular(13.0)).color(t::dim()));

        let title_clicked = title.is_some_and(|title| title.clicked());
        if (response.clicked() && !over_save) || title_clicked {
            Some(thumb)
        } else {
            None
        }
    }

    /// Debounced channel lookup for the quick-select dropdown.
    fn tick_suggestions(&mut self) {
        let query = self.search_input.trim().to_string();
        if query.chars().count() < 2 {
            self.suggestions.clear();
            self.suggest_terms.clear();
            self.suggest_for.clear();
            self.suggest_pending = None;
            self.load_recommendations();
            // An empty field shows recent searches and suggestions instead of
            // live matches.
            self.suggest_visible = self.search_focused
                && (!self.recent.is_empty() || !self.recommended.is_empty());
            return;
        }
        if query == self.suggest_for {
            return;
        }

        let now = Instant::now();
        let due = match &self.suggest_pending {
            Some((pending, at)) if pending == &query => *at,
            _ => {
                let at = now + Duration::from_millis(220);
                self.suggest_pending = Some((query.clone(), at));
                at
            }
        };
        if now < due {
            self.ctx.request_repaint_after(due - now);
            return;
        }
        self.suggest_pending = None;
        self.suggest_for = query.clone();
        let youtube = self.youtube.clone();
        self.spawn(async move { Msg::Suggestions(query.clone(), youtube.suggest(&query).await) });
    }

    fn suggestions_layer(&mut self, ctx: &egui::Context) {
        if !self.suggest_visible {
            return;
        }
        let Some(anchor) = self.search_rect else {
            return;
        };
        let query = self.search_input.trim().to_string();
        let showing_recent = query.chars().count() < 2;
        if showing_recent && self.recent.is_empty() && self.recommended.is_empty() {
            return;
        }
        if !showing_recent && self.suggest_terms.is_empty() && self.suggestions.is_empty() {
            return;
        }

        let recents = if showing_recent {
            self.recent.clone()
        } else {
            Vec::new()
        };
        let recommended = if showing_recent {
            self.recommended.clone()
        } else {
            Vec::new()
        };
        let terms = if showing_recent {
            Vec::new()
        } else {
            self.suggest_terms.clone()
        };
        let channels = self.suggestions.clone();
        let width = anchor.width().max(380.0);
        let row_width = width - 12.0;
        let mut chosen: Option<String> = None;
        let mut chosen_query: Option<String> = None;
        let mut remove_recent: Option<String> = None;
        let mut clear_recent = false;

        let area = egui::Area::new(egui::Id::new("search-suggestions"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(anchor.left(), anchor.bottom() + 6.0))
            .show(ctx, |ui| {
                t::float_frame(t::RADIUS_CARD)
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(row_width);
                        if showing_recent && !recommended.is_empty() {
                            t::caption(ui, "Recommended for you");
                            for term in &recommended {
                                let response = t::menu_item(ui, term);
                                if response.clicked() {
                                    chosen_query = Some(term.clone());
                                }
                            }
                            if !recents.is_empty() {
                                ui.add_space(4.0);
                            }
                        }
                        if showing_recent && !recents.is_empty() {
                            ui.horizontal(|ui| {
                                t::caption(ui, "Recent searches");
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if t::button(ui, t::Kind::Quiet, "Clear", 12.0, Vec2::new(0.0, 24.0)).clicked() {
                                        clear_recent = true;
                                    }
                                });
                            });
                            for entry in &recents {
                                let (row, response) = ui
                                    .allocate_exact_size(Vec2::new(row_width, 34.0), Sense::click());
                                let response =
                                    response.on_hover_cursor(egui::CursorIcon::PointingHand);
                                t::paint_row_fill(ui.painter(), row, &response, false);
                                // A tiny clock: there is no icon slot for it and
                                // it keeps recent rows distinct from results.
                                let center = egui::pos2(row.left() + 17.0, row.center().y);
                                ui.painter().circle_stroke(
                                    center,
                                    5.5,
                                    Stroke::new(1.2_f32, t::dim_2()),
                                );
                                ui.painter().line_segment(
                                    [center, center + Vec2::new(0.0, -3.5)],
                                    Stroke::new(1.2_f32, t::dim_2()),
                                );
                                ui.painter().text(
                                    egui::pos2(row.left() + 34.0, row.center().y),
                                    Align2::LEFT_CENTER,
                                    &entry.query,
                                    t::regular(13.0),
                                    t::text(),
                                );
                                let close_rect = Rect::from_center_size(
                                    egui::pos2(row.right() - 18.0, row.center().y),
                                    Vec2::splat(22.0),
                                );
                                let close = ui.interact(
                                    close_rect,
                                    ui.id().with(("recent-remove", &entry.query)),
                                    Sense::click(),
                                );
                                ui.painter().text(
                                    close_rect.center(),
                                    Align2::CENTER_CENTER,
                                    "×",
                                    t::regular(14.0),
                                    if close.hovered() { t::text() } else { t::dim_2() },
                                );
                                if close.clicked() {
                                    remove_recent = Some(entry.query.clone());
                                } else if response.clicked() {
                                    chosen_query = Some(entry.query.clone());
                                }
                            }
                        }
                        for term in &terms {
                            let (row, response) = ui
                                .allocate_exact_size(Vec2::new(row_width, 34.0), Sense::click());
                            let response =
                                response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            t::paint_row_fill(ui.painter(), row, &response, false);
                            let center = egui::pos2(row.left() + 17.0, row.center().y);
                            ui.painter().circle_stroke(
                                center,
                                5.0,
                                Stroke::new(1.2_f32, t::dim_2()),
                            );
                            ui.painter().line_segment(
                                [
                                    center + Vec2::new(3.5, 3.5),
                                    center + Vec2::new(7.5, 7.5),
                                ],
                                Stroke::new(1.2_f32, t::dim_2()),
                            );
                            ui.painter().text(
                                egui::pos2(row.left() + 34.0, row.center().y),
                                Align2::LEFT_CENTER,
                                term,
                                t::regular(13.0),
                                t::text(),
                            );
                            if response.clicked() {
                                chosen_query = Some(term.clone());
                            }
                        }
                        for channel in &channels {
                            let (row, response) = ui.allocate_exact_size(
                                Vec2::new(row_width, 46.0),
                                Sense::click(),
                            );
                            let response =
                                response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            t::paint_row_fill(ui.painter(), row, &response, false);
                            let icon = Rect::from_min_size(
                                egui::pos2(row.left() + 8.0, row.center().y - 16.0),
                                Vec2::splat(32.0),
                            );
                            Self::paint_channel_icon(&self.thumbs, &self.ctx, ui, icon, channel);
                            ui.painter().text(
                                egui::pos2(icon.right() + 10.0, row.center().y - 7.0),
                                Align2::LEFT_CENTER,
                                &channel.name,
                                t::regular(13.0),
                                t::text(),
                            );
                            if channel.subscribers > 0 {
                                ui.painter().text(
                                    egui::pos2(icon.right() + 10.0, row.center().y + 9.0),
                                    Align2::LEFT_CENTER,
                                    format!(
                                        "{} subscribers",
                                        t::format_compact(channel.subscribers)
                                    ),
                                    t::regular(11.0),
                                    t::dim_2(),
                                );
                            }
                            if response.clicked() {
                                chosen = Some(channel.id.clone());
                            }
                        }
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.suggest_visible = false;
        }
        if ctx.input(|i| i.pointer.any_click()) && !area.response.hovered() {
            self.suggest_visible = false;
        }
        if let Some(query) = remove_recent {
            let _ = self.with_db(|conn| db::delete_search(conn, &query));
            self.recent = self
                .with_db(|conn| db::list_searches(conn, 8))
                .unwrap_or_default();
            if self.recent.is_empty() && showing_recent {
                self.suggest_visible = false;
            }
        }
        if clear_recent {
            let _ = self.with_db(|conn| db::clear_searches(conn));
            self.recent.clear();
            self.suggest_visible = false;
        }
        if let Some(term) = chosen_query {
            self.suggest_visible = false;
            self.suggest_terms.clear();
            self.search_input = term.clone();
            self.record_search(&term);
            self.suggest_dismissed = Some(term.clone());
            self.navigate(Route::Search(term));
        } else if let Some(id) = chosen {
            self.suggest_visible = false;
            self.suggest_dismissed = Some(self.search_input.trim().to_string());
            self.navigate(Route::Channel(id));
        }
    }

    fn paint_channel_icon(
        thumbs: &Thumbs,
        ctx: &egui::Context,
        ui: &mut Ui,
        rect: Rect,
        channel: &ChannelCard,
    ) {
        let texture = if channel.avatar.is_empty() {
            None
        } else {
            thumbs.get(ctx, &format!("channel-{}", channel.id), channel.avatar.clone())
        };
        match texture {
            Some(texture) => {
                // `paint_at` draws without touching the layout; `ui.put` here
                // used to allocate space mid-row and shift everything.
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                    .corner_radius(CornerRadius::same((rect.width() * 0.5) as u8))
                    .paint_at(ui, rect);
            }
            None => {
                ui.painter()
                    .circle_filled(rect.center(), rect.width() * 0.5, t::panel_3());
                let initials = t::initials(&channel.name);
                if initials.is_empty() {
                    // A nameless result still needs a visible mark, not a
                    // blank grey dot.
                    t::paint_icon(ui.painter(), rect, &t::Icon::Play, t::dim_2());
                } else {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        initials,
                        t::semibold(rect.width() * 0.36),
                        t::accent_soft(),
                    );
                }
            }
        }
    }

    fn empty_block(&mut self, ui: &mut Ui, title: &str, body: &str) {
        ui.add_space(40.0);
        ui.label(RichText::new(title).font(t::semibold(15.0)));
        ui.add_space(t::SPACE_1);
        ui.label(RichText::new(body).size(13.0).color(t::dim()));
    }

    fn error_block(&mut self, ui: &mut Ui, message: &str, which: Which) {
        ui.add_space(40.0);
        ui.label(RichText::new("Something went wrong").font(t::semibold(15.0)));
        ui.add_space(t::SPACE_1);
        ui.label(RichText::new(message).size(13.0).color(t::danger()));
        ui.add_space(t::SPACE_3);
        if t::quiet_button(ui, "Try again").clicked() {
            match which {
                Which::Search => {
                    self.search = Load::Idle;
                    self.load_search(self.search_query.clone());
                }
                Which::Channel => {
                    self.channel = Load::Idle;
                    self.ensure_loaded();
                }
                Which::Detail => {
                    self.detail = Load::Idle;
                    self.ensure_loaded();
                }
                Which::History => self.history = Load::Idle,
                Which::Stats => self.stats = Load::Idle,
            }
            self.ensure_loaded();
        }
    }

    fn toast_layer(&mut self, ctx: &egui::Context) {
        let Some((message, at)) = self.toast.clone() else {
            return;
        };
        if at.elapsed().as_secs_f32() > TOAST_SECONDS {
            self.toast = None;
            return;
        }
        let (shown, next) = toast_motion(at.elapsed().as_secs_f32(), t::PANEL_SECONDS * self.anim_scale());
        // Above the mini player, which goes back on top of the other
        // foreground layers every frame.
        egui::Area::new(egui::Id::new("toast"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -110.0 + 16.0 * (1.0 - shown)))
            .show(ctx, |ui| {
                ui.set_opacity(shown);
                t::float_frame(t::RADIUS_CARD).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
                    ui.label(RichText::new(message).font(t::medium(13.0)));
                });
            });
        // Every frame while it moves; asleep while it rests.
        ctx.request_repaint_after(next);
    }
}

enum Which {
    Search,
    Channel,
    Detail,
    History,
    Stats,
}

/// Signing in, from the Account card to the sign-in page and back.
impl App {
    /// At launch: the session an earlier launch stored, read without asking
    /// YouTube anything, and a view profile a crash left behind removed.
    fn load_session(&mut self) {
        self.session_folder = if cfg!(windows) {
            signin::session_folder(std::env::var_os("LOCALAPPDATA").as_deref())
        } else {
            Err("Signing in to YouTube is not available on this platform yet.".to_string())
        };
        let Ok(folder) = &self.session_folder else { return };
        if let Err(why) = signin::remove_view_profile(folder, &signin::view_profile(folder)) {
            self.account_note = Some(Err(why));
        }
        stream::forget_session_copies(folder);
        self.account = self.youtube.load_session(folder);
        self.account_import_last = self
            .with_db(|conn| db::get_setting(conn, account_import::LAST_RESULT_KEY))
            .flatten()
            .and_then(|stored| {
                let (at, line) = stored.split_once('\t')?;
                Some((at.parse().ok()?, line.to_string()))
            });
    }

    /// Reads the YouTube account into the library in the background, unless
    /// an import runs already or nobody is signed in.
    fn start_account_import(&mut self) {
        if self.account_import.is_some() || self.youtube.session_state() != SessionState::SignedIn {
            return;
        }
        self.account_import = Some(account_import::Step::Subscriptions);
        let youtube = self.youtube.clone();
        let conn = Arc::clone(&self.db);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.spawn(async move {
            let on_step = |step| {
                let _ = tx.send(Msg::AccountImportStep(step));
                ctx.request_repaint();
            };
            Msg::AccountImported(account_import::run(youtube, &conn, on_step).await)
        });
    }

    /// Once the first frame is drawn: imports when signed in and the last
    /// import that finished was twelve hours ago or more.
    /// `UNLISTD_ACCOUNT_IMPORT` imports at every launch, for testing.
    fn import_on_launch(&mut self) {
        let last = self
            .with_db(|conn| db::get_setting(conn, account_import::LAST_SUCCESS_KEY))
            .flatten()
            .and_then(|at| at.parse().ok());
        let signed_in = self.youtube.session_state() == SessionState::SignedIn;
        let forced = signed_in && std::env::var_os("UNLISTD_ACCOUNT_IMPORT").is_some();
        if forced || account_import::due(signed_in, last, db::now_ms()) {
            self.start_account_import();
        }
    }

    fn account_card(&mut self, ui: &mut Ui) {
        let card = signin::account_card(self.account, cfg!(windows));
        ui.label(RichText::new("Account").font(t::semibold(15.0)));
        ui.label(RichText::new(card.mode).size(13.0).color(t::text()));
        ui.add_space(6.0);
        for line in &card.lines {
            ui.label(RichText::new(*line).size(12.0).color(t::dim_2()));
            ui.add_space(2.0);
        }
        if self.account == SessionState::SignedIn || self.account_import_last.is_some() {
            let status = match (self.account_import, &self.account_import_last) {
                (Some(step), _) => Some(format!("Importing from YouTube: {}…", step.label())),
                (None, Some((at, line))) => Some(format!("Last import {}: {line}", t::format_relative(*at))),
                (None, None) => None,
            };
            if let Some(status) = status {
                ui.add_space(4.0);
                ui.label(RichText::new(status).size(12.0).color(t::text()));
            }
        }
        ui.add_space(8.0);
        let (mut open, mut sign_out, mut import) = (false, false, false);
        ui.horizontal_wrapped(|ui| {
            if let Some(label) = card.sign_in {
                ui.add_enabled_ui(!self.sign_in_profile_removing, |ui| open = t::accent_button(ui, label).clicked());
            }
            if self.account == SessionState::SignedIn {
                ui.add_enabled_ui(self.account_import.is_none(), |ui| {
                    import = t::accent_button(ui, "Import from YouTube now").clicked();
                });
            }
            if card.sign_out {
                sign_out = t::quiet_button(ui, "Sign out").clicked();
            }
        });
        if self.account == SessionState::SignedIn {
            ui.add_space(8.0);
            self.account_playback_setting(ui);
        }
        if import {
            self.start_account_import();
        }
        if let Some(note) = &self.account_note {
            let (line, color) = match note {
                Ok(line) => (line, t::text()),
                Err(line) => (line, t::danger()),
            };
            ui.add_space(6.0);
            ui.label(RichText::new(line).size(12.0).color(color));
        }
        if open {
            match &self.session_folder {
                Ok(_) => {
                    self.account_note = None;
                    self.navigate(Route::SignIn);
                }
                Err(why) => self.account_note = Some(Err(why.clone())),
            }
        }
        if sign_out {
            self.account_note = Some(
                self.youtube.sign_out().map(|()| "Signed out. The session was deleted from this computer.".to_string()),
            );
            self.account = self.youtube.session_state();
        }
    }

    /// The sign-in page: a thin bar, and below it the place of the view.
    fn view_sign_in(&mut self, ui: &mut Ui) {
        let finishing = self.sign_in.as_ref().is_some_and(|flow| flow.finishing.is_some());
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Sign in to YouTube").font(t::semibold(15.0)));
                let line = if finishing {
                    "Finishing sign-in…"
                } else {
                    "UnlistD reads the YouTube cookies from this view once you are signed in."
                };
                ui.label(RichText::new(line).size(12.0).color(t::dim_2()));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(20.0);
                cancel = t::quiet_button(ui, "Cancel").clicked();
            });
        });
        ui.add_space(10.0);
        let mut area = ui.available_rect_before_wrap();
        area.max.x -= 20.0;
        ui.painter().rect_filled(area, 0.0, t::bg());
        ui.painter().text(
            area.center(),
            Align2::CENTER_CENTER,
            "Opening Google's sign-in page…",
            t::regular(13.0),
            t::dim_2(),
        );
        self.sign_in_rect = Some(area);
        if cancel {
            self.close_sign_in("cancelled");
            self.leave_sign_in_page();
        }
    }

    /// Every frame: opens the view when the sign-in page shows, keeps it over
    /// its place, reads its cookies, and closes it when the page is left.
    fn drive_sign_in(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.route != Route::SignIn {
            if self.sign_in.is_some() {
                self.close_sign_in("left the sign-in page");
            }
            return;
        }
        let folder = match &self.session_folder {
            Ok(folder) => folder.clone(),
            Err(why) => {
                self.account_note = Some(Err(why.clone()));
                self.leave_sign_in_page();
                return;
            }
        };
        // Repaint now and then, so the cookies are read without input.
        ctx.request_repaint_after(Duration::from_millis(250));
        let Some(area) = self.sign_in_rect else { return };
        if self.sign_in_profile_removing {
            return;
        }
        let scale = ctx.pixels_per_point();
        let bounds = [
            (area.left() * scale).round() as i32,
            (area.top() * scale).round() as i32,
            (area.width() * scale).round() as i32,
            (area.height() * scale).round() as i32,
        ];
        let flow = self.sign_in.get_or_insert_with(|| SignInFlow {
            view: None,
            opened: Instant::now(),
            last_read: Instant::now(),
            found: None,
            finishing: None,
            first_page_logged: false,
            bounds,
        });
        let Some(view) = &flow.view else {
            match signin::View::open(frame, bounds, &signin::view_profile(&folder)) {
                Ok(view) => {
                    sign_in_timing("opened");
                    flow.view = Some(view);
                    flow.opened = Instant::now();
                    flow.last_read = Instant::now();
                    flow.bounds = bounds;
                }
                Err(why) => {
                    self.account_note = Some(Err(format!(
                        "The sign-in page could not open: {why}. It needs the Microsoft Edge WebView2 Runtime, \
                         which comes with Windows 10 and 11 and with Edge."
                    )));
                    self.close_sign_in("the view did not start");
                    self.leave_sign_in_page();
                }
            }
            return;
        };
        if flow.bounds != bounds {
            view.set_bounds(bounds);
            flow.bounds = bounds;
        }
        if let Some(page) = view.take_loaded() {
            if !flow.first_page_logged {
                flow.first_page_logged = true;
                sign_in_timing(&format!(
                    "first page loaded after {:.2}s: {}",
                    flow.opened.elapsed().as_secs_f64(),
                    signin::page_label(&page)
                ));
            }
        }
        if flow.finishing.is_some() {
            return;
        }
        if flow.found.is_none() && flow.opened.elapsed() >= signin::LIMIT {
            let waited = flow.opened.elapsed().as_secs();
            self.account_note =
                Some(Err("No sign-in arrived within 10 minutes, so the sign-in page was closed.".to_string()));
            self.close_sign_in(&format!("no login after {waited} s"));
            self.leave_sign_in_page();
            return;
        }
        // The cookies of a sign-in, once they have had time to settle.
        let mut ready = None;
        match &flow.found {
            Some((seen, first)) if seen.elapsed() >= signin::SETTLE => {
                let again = view.cookies().map(|cookies| signin::cookies_txt(&cookies));
                ready = Some(match again {
                    Ok(again) if unlistd_youtube::browser_sign_in::is_sign_in(&again) => again,
                    _ => first.clone(),
                });
            }
            Some(_) => {}
            None if flow.last_read.elapsed() >= signin::POLL => {
                flow.last_read = Instant::now();
                if let Ok(cookies) = view.cookies() {
                    let text = signin::cookies_txt(&cookies);
                    if unlistd_youtube::browser_sign_in::is_sign_in(&text) {
                        sign_in_timing("a sign-in is in the view; reading the cookies again in 3 s");
                        flow.found = Some((Instant::now(), text));
                    }
                }
            }
            None => {}
        }
        if let Some(cookies) = ready {
            flow.found = None;
            self.sign_in_attempts += 1;
            let attempt = self.sign_in_attempts;
            flow.finishing = Some(attempt);
            let youtube = self.youtube.clone();
            self.spawn(async move { Msg::SignedIn(attempt, youtube.verify_sign_in(&cookies).await) });
        }
    }

    /// Closes the view and deletes its profile folder off the UI thread.
    fn close_sign_in(&mut self, stop: &str) {
        let Some(flow) = self.sign_in.take() else { return };
        sign_in_timing(stop);
        if let Some(view) = flow.view {
            view.release_focus();
            drop(view);
        }
        self.sign_in_rect = None;
        self.ctx.request_repaint();
        let Ok(folder) = self.session_folder.clone() else { return };
        self.sign_in_profile_removing = true;
        self.spawn(async move {
            let profile = signin::view_profile(&folder);
            let removed =
                tokio::task::spawn_blocking(move || signin::remove_view_profile_patiently(&folder, &profile)).await;
            Msg::SignInProfileRemoved(
                removed.unwrap_or_else(|_| Err("Could not delete the sign-in view's profile folder.".to_string())),
            )
        });
    }

    /// At exit there is no next frame to hear back from a task, so the
    /// profile folder is deleted here, waiting for WebView2 to let go of it.
    fn close_sign_in_now(&mut self) {
        let Some(flow) = self.sign_in.take() else { return };
        sign_in_timing("closed with the app");
        drop(flow.view);
        if let Ok(folder) = &self.session_folder {
            match signin::remove_view_profile_patiently(folder, &signin::view_profile(folder)) {
                Ok(()) => sign_in_timing("closed, profile removed"),
                Err(_) => sign_in_timing("closed, profile NOT removed"),
            }
        }
    }

    /// Back to Settings without the sign-in page in the history.
    fn leave_sign_in_page(&mut self) {
        if self.route == Route::SignIn {
            self.route = Route::Settings;
            self.settings_tab = SettingsLink::Account.tab();
            self.ensure_loaded();
        }
    }
}

/// A `UNLISTD_TIMING` line about the sign-in view. It never names a cookie,
/// and a page only by host and path.
fn sign_in_timing(line: &str) {
    if stream::timing_enabled() {
        eprintln!("[unlistd timing] sign-in view: {line}");
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, window: &mut eframe::Frame) {
        let frame_started = Instant::now();
        // mpv init runs on background threads; collect the results here so
        // every method below sees the finished instances.
        self.player.poll();
        self.preview.poll();
        while let Ok(message) = self.rx.try_recv() {
            self.handle(message);
        }
        if self.capture_if_requested(ctx) {
            return;
        }
        self.window_size.track(ctx, self.fullscreen);
        if self.frames_drawn == 1 {
            self.frames_drawn = 2;
            self.import_on_launch();
        }
        self.poll_cast();
        self.account_watch();
        self.log_first_frame();
        self.auto_sync_tick();
        t::update_scrollbars(ctx);
        if let Some(err) = self.player.take_error() {
            self.toast(err);
        }
        self.tick_suggestions();
        self.player_shortcuts(ctx);
        self.poll_gamepad(ctx);
        if ctx.input(|input| input.pointer.delta() != Vec2::ZERO) {
            self.last_pointer_move = Instant::now();
        }

        self.sync_fullscreen(ctx);
        self.advance_opening();
        self.advance_closing();
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if self.opening.is_some() {
                self.cancel_opening();
            } else if self.fullscreen {
                // Fullscreen must always be escapable, even if playback stopped
                // and the player-only shortcut path is no longer active.
                self.toggle_fullscreen(ctx);
            }
        }
        self.hover_now = None;
        self.animate_sidebar(ctx);
        self.animate_top_bar(ctx);
        let immersive = self.fullscreen && self.can_go_fullscreen();
        if !immersive {
            if self.sidebar_hover && !self.sidebar_visible {
                // The drawer floats over everything, including the top bar.
                self.top_bar(ctx);
                self.hover_drawer(ctx);
            } else {
                if self.sidebar_visible || (!self.sidebar_hover && self.sidebar_reveal > 0.001)
                {
                    // Added before the top bar so the panel spans the whole
                    // window height and the bar fills the width beside it.
                    self.side_bar(ctx);
                }
                self.top_bar(ctx);
            }
            self.sidebar_grip(ctx);
            Self::resize_edges(ctx);
        }
        #[cfg(target_os = "macos")]
        self.sync_traffic_lights(ctx, immersive);

        // Immersive mode owns the whole window: no inner margin, no page
        // background, just black so the video can go edge to edge.
        let frame = if immersive {
            egui::Frame::NONE.fill(t::scrim(255))
        } else {
            egui::Frame::NONE.fill(t::bg()).inner_margin(Margin {
                left: 24,
                right: 0,
                top: 20,
                bottom: 20,
            })
        };
        let watch_overlay = if let (false, Route::Watch(id), Some(panel)) = (immersive, self.route.clone(), self.watch_panel) {
            let rect = ctx.available_rect();
            if rect.width() < 680.0 {
                Some((rect, id, panel))
            } else {
                let max_width = (rect.width() * 0.55).min(560.0);
                egui::SidePanel::right("watch-tools")
                    .default_width(360.0_f32.min(max_width))
                    .width_range(240.0..=max_width)
                    .resizable(true)
                    .show(ctx, |ui| self.watch_tool_panel(ui, &id, panel));
                None
            }
        } else {
            None
        };
        let watch_picture_before = self.picture() == crate::pip::Picture::WatchPage;
        egui::CentralPanel::default()
            .frame(frame)
            .show(ctx, |ui| {
                self.page_rect = Some(ui.max_rect());
                if immersive {
                    self.fullscreen_view(ui);
                    return;
                }
                // The web view is a window of its own over this area, so the
                // page does not scroll.
                if self.route == Route::SignIn {
                    self.view_sign_in(ui);
                    return;
                }
                let default_scroll = ui.style().spacing.scroll;
                // Put only the page scrollbar on the window edge. The inner
                // margin keeps the page clear of it; nested scroll areas get
                // the app's normal scrollbar style back inside the content.
                let scroll = &mut ui.style_mut().spacing.scroll;
                scroll.bar_outer_margin = 0.0;
                scroll.bar_inner_margin = 16.0;
                let mut content = egui::ScrollArea::vertical()
                    .id_salt(("content", self.route.scroll_key()))
                    .auto_shrink([false, false]);
                // A screenshot is one frame, so it can ask for the part of the
                // page that many points down: UNLISTD_SHOT_SCROLL=600.
                if self.shot_path.is_some() {
                    let asked = std::env::var("UNLISTD_SHOT_SCROLL").ok();
                    if let Some(offset) = asked.and_then(|value| value.trim().parse::<f32>().ok()) {
                        content = content.vertical_scroll_offset(offset.max(0.0));
                    }
                }
                // Debug aid: UNLISTD_UI_STRESS=1 keeps scrolling the page so
                // frame times of a moving list can be measured (see below).
                static UI_STRESS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                if *UI_STRESS.get_or_init(|| std::env::var("UNLISTD_UI_STRESS").is_ok_and(|value| value.trim() == "1")) {
                    let seconds = ui.ctx().input(|input| input.time);
                    content = content.vertical_scroll_offset(((seconds * 480.0) as f32).rem_euclid(18_000.0));
                }
                content
                    .show(ui, |ui| {
                        ui.style_mut().spacing.scroll = default_scroll;
                        // Keep full-width cards and right-aligned controls clear
                        // of the window edge; the page scrollbar stays outside.
                        ui.set_width((ui.available_width() - 20.0).max(0.0));
                        // Opening pushes this page down and out of the way
                        // while the image travels to the player; closing is the
                        // same motion backwards, with the destination page
                        // already on screen and sliding back into place.
                        let transition = if self.opening.is_some() {
                            Some((t::ease_out_cubic(self.opening_progress()), true))
                        } else if self.closing.is_some() {
                            Some((t::smoothstep(self.closing_progress()), false))
                        } else {
                            None
                        };
                        if let Some((progress, opening)) = transition {
                            let (pushed, opacity) = page_shift(progress, opening);
                            let height = self
                                .page_rect
                                .map(|rect| rect.height())
                                .unwrap_or(600.0);
                            ui.add_space(height * 0.55 * pushed);
                            ui.set_opacity(opacity);
                        }
                        match self.route.clone() {
                            Route::Search(query) => self.view_search(ui, query),
                            Route::Subscriptions => self.view_subscriptions(ui),
                            Route::Saved => self.view_saved(ui),
                            Route::Playlists => self.view_playlists(ui),
                            Route::Playlist(id) => self.view_playlist(ui, id),
                            Route::RemotePlaylist(id) | Route::Podcast(id) => self.view_remote_playlist(ui, id),
                            Route::Podcasts => self.view_podcasts(ui),
                            Route::Channel(id) => self.view_channel(ui, id),
                            Route::Watch(id) => self.view_watch(ui, id),
                            Route::History => self.view_history(ui),
                            Route::Downloads => self.view_downloads(ui),
                            Route::Notes => self.view_notes(ui),
                            Route::Projects => self.view_projects(ui),
                            Route::Stats => self.view_stats(ui),
                            Route::Settings => self.view_settings(ui),
                            Route::SignIn => {}
                        }
                    });
                if self.closing.is_some() {
                    // Swallow clicks while the page is leaving, so a stray click
                    // cannot navigate somewhere the motion is not accounting for.
                    ui.interact(
                        ui.max_rect(),
                        egui::Id::new("closing-block"),
                        Sense::click_and_drag(),
                    );
                }
            });

        // Neither transition should trigger hover previews over content that is
        // sliding away or already covered.
        if self.opening.is_some() || self.closing.is_some() {
            self.hover_now = None;
        }
        self.draw_opening(ctx);
        self.draw_closing(ctx);
        if let Some((rect, id, panel)) = watch_overlay {
            let width = (rect.width() * 0.68).min(360.0);
            egui::Area::new(egui::Id::new("watch-tools-overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(rect.right() - width, rect.top()))
                .show(ctx, |ui| {
                    egui::Frame::NONE.fill(t::bg()).inner_margin(12).show(ui, |ui| {
                        ui.set_width((width - 24.0).max(0.0));
                        ui.set_height((rect.height() - 24.0).max(0.0));
                        self.watch_tool_panel(ui, &id, panel);
                    });
                });
        }
        self.show_away_picture(ctx, watch_picture_before);
        if self.scrubbing {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if self.fullscreen && !self.bookmark_menu_open && !self.share_menu_open && !self.playback_menu_open {
            let still = self.last_pointer_move.elapsed();
            if still > CURSOR_HIDE_AFTER {
                ctx.set_cursor_icon(egui::CursorIcon::None);
            } else {
                // Nothing else may draw the next frame of a paused picture.
                ctx.request_repaint_after(CURSOR_HIDE_AFTER - still);
            }
        }
        self.sync_hover_preview();
        self.tick_note(ctx);
        self.suggestions_layer(ctx);
        self.toast_layer(ctx);
        // Over everything else, so no layer drawn later covers it.
        t::paint_focus_ring(ctx);
        // Debug aid: UNLISTD_FRAME_LOG=1 prints every frame drawn, what asked
        // for it, and how long this frame took, to check that a still page is
        // not drawn again and to see where a slow frame goes.
        static FRAME_LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *FRAME_LOG.get_or_init(|| std::env::var("UNLISTD_FRAME_LOG").is_ok_and(|value| value.trim() == "1")) {
            eprintln!(
                "[frame] {:.3} {:?} update {:.2}ms",
                ctx.input(|input| input.time),
                ctx.repaint_causes(),
                frame_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        self.drive_sign_in(ctx, window);
        // Debug aid: UNLISTD_SIDEBAR_TOGGLE_MS=<ms> flips the sidebar once
        // that long after the first frame, so the slide's frame times can be
        // measured with UNLISTD_FRAME_LOG=1 without needing a real click.
        static SIDEBAR_TOGGLE_AT: std::sync::OnceLock<Option<std::time::Duration>> =
            std::sync::OnceLock::new();
        static TOGGLE_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        static TOGGLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let toggle_at = *SIDEBAR_TOGGLE_AT.get_or_init(|| {
            std::env::var("UNLISTD_SIDEBAR_TOGGLE_MS")
                .ok()
                .and_then(|value| value.trim().parse().ok())
                .map(std::time::Duration::from_millis)
        });
        if let (Some(at), false) = (toggle_at, TOGGLED.load(std::sync::atomic::Ordering::Relaxed)) {
            let start = TOGGLE_START.get_or_init(std::time::Instant::now);
            if start.elapsed() >= at {
                self.sidebar_visible = !self.sidebar_visible;
                // Same landing as the real button: instant, not a slide
                // (see `settle_sidebar`), so measurements follow the shipped
                // code path.
                self.settle_sidebar();
                TOGGLED.store(true, std::sync::atomic::Ordering::Relaxed);
            } else {
                ctx.request_repaint();
            }
        }
        // Debug aid: UNLISTD_UI_STRESS=1 scrolls the page every frame and
        // repaints, so frame times on a scrolling list can be measured with
        // UNLISTD_FRAME_LOG=1 (start a page with rows: UNLISTD_START=history).
        static UI_STRESS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *UI_STRESS.get_or_init(|| std::env::var("UNLISTD_UI_STRESS").is_ok_and(|value| value.trim() == "1")) {
            // The offset itself is applied on the page's ScrollArea above.
            ctx.request_repaint();
        }
        if self.frames_drawn == 0 {
            // The launch import starts at the next frame.
            self.frames_drawn = 1;
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // First, while everything else is still standing: the last words
        // typed must not wait for the autosave pause.
        self.flush_note();
        let window_size = self.window_size;
        let _ = self.with_db(|conn| window_size.store(conn));
        self.close_sign_in_now();
        self.flush_watch();
        self.stop_downloads();
        self.player.quit();
        self.preview.quit();
    }
}

/// The setting that keeps the window's size and the interface zoom on this
/// device. Never synced: another machine has another screen.
const WINDOW_SIZE_SETTING: &str = "window_size";
/// The window's size when nothing was stored, in points.
const DEFAULT_WINDOW_SIZE: [f32; 2] = [1200.0, 740.0];
/// The smallest window the app allows, in points.
pub const MIN_WINDOW_SIZE: [f32; 2] = [900.0, 560.0];

#[derive(Clone, Copy, Debug, PartialEq)]
struct UiSize {
    /// The window's inner size in the system's points, as a new window takes it.
    size: Vec2,
    zoom: f32,
}

impl UiSize {
    const DEFAULT: Self = Self { size: Vec2::new(DEFAULT_WINDOW_SIZE[0], DEFAULT_WINDOW_SIZE[1]), zoom: 1.0 };

    /// `<width>x<height>@<zoom>`, as `store` writes it. Anything else, or a
    /// size below the window's minimum or a zoom out of egui's range, is
    /// not a size to open with.
    fn parse(value: &str) -> Option<Self> {
        let (size, zoom) = value.trim().split_once('@')?;
        let (width, height) = size.split_once('x')?;
        let size = Vec2::new(width.parse().ok()?, height.parse().ok()?);
        let zoom: f32 = zoom.parse().ok()?;
        let fits = size.x.is_finite()
            && size.y.is_finite()
            && size.x >= MIN_WINDOW_SIZE[0]
            && size.y >= MIN_WINDOW_SIZE[1]
            && (0.5..=3.0).contains(&zoom);
        fits.then_some(Self { size, zoom })
    }

    fn format(self) -> String {
        format!("{}x{}@{}", self.size.x.round(), self.size.y.round(), (self.zoom * 100.0).round() / 100.0)
    }
}

/// The window's size and zoom: what was stored and what the window has now.
#[derive(Clone, Copy, Debug)]
struct WindowSize {
    saved: UiSize,
    now: UiSize,
}

impl WindowSize {
    fn read(conn: &Connection) -> Self {
        let saved = db::get_setting(conn, WINDOW_SIZE_SETTING)
            .and_then(|value| UiSize::parse(&value))
            .unwrap_or(UiSize::DEFAULT);
        Self { saved, now: saved }
    }

    /// Notes the window's size and zoom this frame. A maximized or full
    /// screen window keeps the size it had before, which is the one it
    /// returns to.
    fn track(&mut self, ctx: &egui::Context, fullscreen: bool) {
        let zoom = ctx.zoom_factor();
        let (inner, maximized, full) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.inner_rect, viewport.maximized, viewport.fullscreen)
        });
        self.now.zoom = zoom;
        if fullscreen || maximized == Some(true) || full == Some(true) {
            return;
        }
        if let Some(inner) = inner {
            // egui gives the size in its own points, which the zoom scales.
            self.now.size = inner.size() * zoom;
        }
    }

    fn store(self, conn: &Connection) -> rusqlite::Result<()> {
        // A size that would not be read back is not written.
        match UiSize::parse(&self.now.format()) {
            Some(now) if now != self.saved => db::set_setting(conn, WINDOW_SIZE_SETTING, &now.format()),
            _ => Ok(()),
        }
    }
}

/// The size the window opens at: the one it closed with on this device, or
/// the default. Read before the window is made, so it opens at that size
/// instead of growing to it.
pub fn saved_window_size() -> [f32; 2] {
    let path = data_dir().join("unlistd.db");
    let saved = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()
        .and_then(|conn| db::get_setting(&conn, WINDOW_SIZE_SETTING))
        .and_then(|value| UiSize::parse(&value));
    saved.map_or(DEFAULT_WINDOW_SIZE, |saved| [saved.size.x, saved.size.y])
}

/// The route only swaps after the motion has had its full duration.
fn transition_finished(elapsed: f32, duration: f32) -> bool {
    elapsed >= duration
}

/// Page push and dimming for a card transition. Opening pushes the source page
/// down and fades it out; closing runs the same state backwards so the
/// destination page slides back up and brightens as the poster shrinks into it.
fn page_shift(progress: f32, opening: bool) -> (f32, f32) {
    let pushed = if opening { progress } else { 1.0 - progress }.clamp(0.0, 1.0);
    (pushed, 1.0 - 0.72 * pushed)
}

/// Paint a texture with rounded corners into a specific layer. `Painter::image`
/// only draws square quads, so the shared card does this through `Image`.
fn paint_rounded_image(
    ctx: &egui::Context,
    layer: egui::LayerId,
    id: egui::Id,
    rect: Rect,
    texture: &egui::TextureHandle,
    radius: u8,
) {
    let ui = egui::Ui::new(
        ctx.clone(),
        id,
        egui::UiBuilder::new().layer_id(layer).max_rect(rect),
    );
    egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
        .corner_radius(CornerRadius::same(radius))
        .paint_at(&ui, rect);
}

/// Width of the video column inside the page. Shared by the watch layout and
/// the opening animation so the two can never disagree.
/// Where a save button sits on a thumbnail: its top-right corner, clear of
/// the length badge at the bottom right and the preview badge at top left.
fn save_corner(thumb: Rect, size: f32) -> Rect {
    let inset = (size * 0.22).round();
    Rect::from_min_size(
        egui::pos2(thumb.right() - size - inset, thumb.top() + inset),
        Vec2::splat(size),
    )
}

/// The copy button's place: beside the save button, to its left. The top-left
/// corner is the Preview badge's.
fn copy_corner(thumb: Rect, size: f32) -> Rect {
    let gap = (size * 0.18).round();
    save_corner(thumb, size).translate(Vec2::new(-(size + gap), 0.0))
}

/// A video's page on YouTube: what Share and the copy buttons hand out.
fn youtube_link(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

fn player_width(available: f32, wide: bool) -> f32 {
    if wide {
        available
    } else {
        (available * 0.64).max(320.0).min((available - 300.0).max(320.0))
    }
}

/// Cover the incoming page for a shared-element transition, so the finished
/// layout is not already visible behind the image as it travels.
/// Animation-speed presets. Unknown or missing values fall back to the
/// original timing, so an old database behaves exactly as before.
/// An animation covers distance, not time: reversing a half-open drawer has
/// half as far to go, so it must not replay the full-length slide and stall
/// for the rest of it.
fn travel_duration(base: f32, from: f32, to: f32) -> f32 {
    (base * (to - from).abs()).max(0.001)
}

/// Where a toast is, `elapsed` seconds after it was raised: how far it has
/// arrived (0 to 1) and when to draw it next. It rises on the drawer curve
/// over `travel` seconds, rests, and goes back down the way it came before
/// `TOAST_SECONDS` are up; between the two it sleeps.
fn toast_motion(elapsed: f32, travel: f32) -> (f32, Duration) {
    let travel = travel.max(0.0);
    let left = (TOAST_SECONDS - elapsed).max(0.0);
    let arriving = travel > 0.0 && elapsed < travel;
    let leaving = travel > 0.0 && left < travel;
    let shown = if arriving {
        t::ease_drawer(elapsed / travel)
    } else if leaving {
        t::ease_drawer(left / travel)
    } else {
        1.0
    };
    let next = if arriving || leaving {
        Duration::from_millis(16)
    } else {
        // Wake when it starts to leave, or when it is gone.
        Duration::from_secs_f32((left - travel).max(0.0).max(0.016))
    };
    (shown.clamp(0.0, 1.0), next)
}

/// How long a toast stays, arrival and leaving included.
const TOAST_SECONDS: f32 = 4.0;

/// Debug aid for captures, which cannot press Tab or click a field:
/// `UNLISTD_FOCUS=search` keeps the search field focused and
/// `settings-tab` the Interface tab of Settings, so the focus ring shows.
/// Read once; only a launch that saves a frame honours it.
fn focus_aid(name: &str) -> bool {
    static AID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    AID.get_or_init(|| {
        std::env::var_os("UNLISTD_SHOT")?;
        std::env::var("UNLISTD_FOCUS").ok().map(|value| value.trim().to_string())
    })
    .as_deref()
        == Some(name)
}

/// Debug aid for captures: `UNLISTD_SHOT_SELECT=<name>` focuses the field
/// of that name (`search`, `note`) and selects all of `text` in it, so a
/// capture shows how selected text is drawn.
fn select_aid(ctx: &egui::Context, field: &egui::Response, name: &str, text: &str) {
    if !select_aid_names(name) {
        return;
    }
    let Some(mut state) = egui::text_edit::TextEditState::load(ctx, field.id) else {
        return;
    };
    let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
    state.cursor.set_char_range(Some(all));
    state.store(ctx, field.id);
    field.request_focus();
}

/// Whether `UNLISTD_SHOT_SELECT` names this field, in a capture run.
fn select_aid_names(name: &str) -> bool {
    static AID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    AID.get_or_init(|| {
        std::env::var_os("UNLISTD_SHOT")?;
        std::env::var("UNLISTD_SHOT_SELECT").ok().map(|value| value.trim().to_string())
    })
    .as_deref()
        == Some(name)
}

fn anim_preset(value: &str) -> &'static str {
    match value.trim() {
        "slow" => "slow",
        "fast" => "fast",
        "off" => "off",
        _ => "normal",
    }
}

/// How long the app's motion takes against Normal. Off is zero: everything
/// that moves is where it is going on the next frame.
fn anim_scale(preset: &str) -> f32 {
    match anim_preset(preset) {
        "slow" => 1.65,
        "fast" => 0.55,
        "off" => 0.0,
        _ => 1.0,
    }
}

/// How far a motion of `duration` seconds is after `elapsed`, 0 to 1. A
/// motion of no length, as every motion is with the speed Off, is done.
fn motion_progress(elapsed: f32, duration: f32) -> f32 {
    if duration > 0.0 {
        (elapsed / duration).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// Where the sidebar reveal should settle this frame: pinned open, revealed by
/// the pointer at the left edge, or tucked away.
fn sidebar_target(
    pinned: bool,
    hover_mode: bool,
    reveal: f32,
    pointer: Option<egui::Pos2>,
    screen: Rect,
) -> f32 {
    if pinned {
        return 1.0;
    }
    if !hover_mode {
        return 0.0;
    }
    let Some(pos) = pointer else {
        return 0.0;
    };
    let hot = Rect::from_min_max(
        egui::pos2(screen.left(), screen.top()),
        egui::pos2(screen.left() + SIDEBAR_HOT_ZONE, screen.bottom()),
    );
    if hot.contains(pos) {
        return 1.0;
    }
    // Once it has started to open, the whole sidebar column keeps it open, so
    // a pointer that outruns the slide cannot make it snap shut again.
    if reveal > 0.01 && pos.x < screen.left() + t::SIDEBAR_WIDTH {
        return 1.0;
    }
    0.0
}

/// Where the top bar should be heading: 1.0 shown, 0.0 hidden. `in_use` is
/// the search field having the keyboard or its dropdown being open, which must
/// not disappear under someone using them.
fn top_bar_target(
    pinned: bool,
    reveal: f32,
    pointer: Option<egui::Pos2>,
    screen: Rect,
    in_use: bool,
) -> f32 {
    if pinned || in_use {
        return 1.0;
    }
    // Once open, the bar keeps itself open while the pointer is anywhere over
    // it; closed, only the top edge of the window reopens it.
    let band = if reveal > 0.01 {
        t::TOP_BAR_HEIGHT + CHROME_HOT_MARGIN
    } else {
        TOP_BAR_EDGE
    };
    if pointer.is_some_and(|pos| pos.y <= screen.top() + band) {
        1.0
    } else {
        0.0
    }
}

/// One comment: who wrote it, when, how many liked it, and what it says.
fn comment_row(ui: &mut Ui, comment: &Comment) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&comment.author).font(t::semibold(13.0)));
        let mut meta = Vec::new();
        if !comment.published.is_empty() {
            meta.push(comment.published.clone());
        }
        if !comment.likes.is_empty() {
            let noun = if comment.likes == "1" { "like" } else { "likes" };
            meta.push(format!("{} {noun}", comment.likes));
        }
        ui.label(RichText::new(meta.join(" · ")).size(12.0).color(t::dim_2()));
    });
    ui.add(egui::Label::new(RichText::new(&comment.text).size(13.0)).wrap());
    ui.add_space(4.0);
}

/// What ends a list of comments: a line while its next page is on its way,
/// why that page did not arrive, or the way to ask for it. True when the user
/// asked.
fn comments_footer(ui: &mut Ui, list: &CommentList, loading: &str, more: &str) -> bool {
    if list.loading {
        ui.horizontal(|ui| {
            t::spinner(ui);
            ui.label(RichText::new(loading).size(12.0).color(t::dim_2()));
        });
        return false;
    }
    if let Some(error) = &list.failed {
        return ui
            .horizontal(|ui| {
                ui.label(RichText::new(error).size(12.0).color(t::dim()));
                ui.link("Retry").clicked()
            })
            .inner;
    }
    list.next.is_some() && t::quiet_button(ui, more).clicked()
}

/// True when the next page of a channel or a search should already be on its
/// way: YouTube gave a token for one, and the end of the loaded grid is close
/// to the bottom of the viewport.
fn wants_more_page(viewport_bottom: f32, content_bottom: f32, loading: bool, has_next: bool) -> bool {
    !loading && has_next && content_bottom - viewport_bottom < CHANNEL_PREFETCH_DISTANCE
}

/// What a download's row says after the channel name, and in which color.
fn download_status(row: &db::Download, cancelling: bool) -> (String, Color32) {
    match row.state {
        DownloadState::Queued => ("Waiting".to_string(), t::dim_2()),
        DownloadState::Running if cancelling => ("Cancelling…".to_string(), t::dim_2()),
        DownloadState::Running => ("Downloading".to_string(), t::dim_2()),
        DownloadState::Done if !row.error.is_empty() => (format!("Saved locally. {}", row.error), t::danger()),
        DownloadState::Done => {
            let name = Path::new(&row.file_path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            (format!("Saved as {name}"), t::dim_2())
        }
        DownloadState::Failed => (format!("Failed: {}", row.error), t::danger()),
        DownloadState::Cancelled => ("Cancelled".to_string(), t::dim_2()),
        DownloadState::Interrupted => ("Interrupted when UnlistD closed".to_string(), t::dim_2()),
    }
}

/// Percent, speed and time left of a running download, leaving out what
/// yt-dlp does not know yet.
fn progress_line(progress: Option<&downloads::Progress>) -> String {
    let Some(progress) = progress else {
        return "Starting…".to_string();
    };
    let mut line = format!("{:.1}%", progress.percent);
    if !progress.speed.is_empty() {
        line.push_str(&format!(" · {}", progress.speed));
    }
    if !progress.eta.is_empty() {
        line.push_str(&format!(" · {} left", progress.eta));
    }
    line
}

/// An outlined button that is disabled while `reason` is set, and shows the
/// reason when pointed at. True when it was clicked.
fn gated_button(ui: &mut Ui, label: &str, reason: Option<&str>) -> bool {
    let response = ui
        .add_enabled_ui(reason.is_none(), |ui| t::quiet_button(ui, label))
        .inner;
    match reason {
        Some(reason) => {
            response.disabled_hint(reason);
            false
        }
        None => response.clicked(),
    }
}

/// The column a chapter's start time takes, wide enough for "10:00:00".
const CHAPTER_TIME_WIDTH: f32 = 56.0;
/// The room the Save settings button needs at the end of the tab row.
const SAVE_BUTTON_ROOM: f32 = 132.0;
/// The widest the Settings column grows, so its lines stay readable.
const SETTINGS_WIDTH: f32 = 820.0;
/// The space between two cards of a Settings tab.
const SETTINGS_GAP: f32 = 12.0;

/// A list that scrolls inside a page that scrolls. A share of the window's
/// height, and never less than a comfortable minimum: egui otherwise lets a
/// nested list shrink to a sliver when the page around it is long. A short
/// list still takes only the room its rows need.
fn tall_list(ui: &Ui, share: f32) -> egui::ScrollArea {
    let window = ui.ctx().screen_rect().height();
    // The floor gives way in a short window, so a list in a menu never
    // pushes the menu's own buttons off the screen.
    let height = (window * share).max(TALL_LIST_MIN.min(window * 0.5));
    egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height)
}

/// The rest of the Queue menu around its list: the title, Clear queue and
/// the autoplay switch, with their spacing.
const QUEUE_MENU_AROUND: f32 = 120.0;
/// The rest of the Notes menu above its list: the title, the help line and
/// the field with its Add button.
const NOTES_MENU_AROUND: f32 = 140.0;

/// The least a nested list is given, in points: about six rows, in a window
/// at least 600 points tall.
const TALL_LIST_MIN: f32 = 300.0;

/// A list in a menu. Its height comes from the window's alone, less
/// `around` for the rest of the menu (its title, fields and the controls
/// under the list), so the whole menu fits in the window. It does not depend
/// on where the menu opened: egui places a menu from its size, and a size
/// that followed the place would move the menu every frame.
fn menu_list(ui: &Ui, around: f32) -> egui::ScrollArea {
    let height = (ui.ctx().screen_rect().height() - around - MENU_MARGIN).min(MENU_LIST_MAX).max(MENU_LIST_MIN);
    egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height)
}

/// The menu's own frame and the gaps to the window's edges, in points.
const MENU_MARGIN: f32 = 48.0;
/// The most a menu's list is given, in points: about twelve rows.
const MENU_LIST_MAX: f32 = 480.0;
/// The least a menu's list is given, in points: about three rows.
const MENU_LIST_MIN: f32 = 96.0;

/// A Settings card. Every card fills the column, so the cards of a tab share
/// one width and their help lines wrap inside them.
fn settings_card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    t::panel_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// One tab of the Settings tab row: the playback menu's choice chip, a size
/// up to sit under a page heading. It is a button, so Tab reaches it and
/// Enter or Space picks it, like the app's other chips.
fn settings_tab_chip(ui: &mut Ui, selected: bool, label: &str) -> egui::Response {
    t::chip(ui, selected, label, 13.0, t::CONTROL_HEIGHT)
}

/// The width from which the Notes page shows its list and the open note side
/// by side; narrower, the note takes the page with a way back.
const NOTES_TWO_PANE_WIDTH: f32 = 860.0;
/// The width from which a note can show its text and rendering side by side.
const NOTE_SPLIT_MIN_WIDTH: f32 = 680.0;
const NOTE_ROW_HEIGHT: f32 = 92.0;
const NOTE_HINT: &str = "Write in Markdown: # Heading, - list, - [ ] task, **bold**, [link](https://…), > quote, ``` code";

/// Which face of a note the editor shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum NoteView {
    Edit,
    Preview,
    /// The text and its rendering next to each other, when there is room.
    Split,
}

/// Whether the note on screen has reached the database.
enum NoteSave {
    /// Just read: nothing to report.
    Idle,
    Saved,
    /// The last write failed. Holds the database's reason, never the note.
    Failed(String),
}

/// The Markdown note open on the watch page or the Notes page. There is one at
/// a time; opening another video's note writes this one first.
struct NoteEditor {
    video: db::NoteVideo,
    body: String,
    tags: Vec<String>,
    tag_draft: String,
    view: NoteView,
    /// Edits not yet written, and when the last one was made.
    dirty: bool,
    edited: Instant,
    save: NoteSave,
    /// False when the stored note could not be read: typing would then
    /// overwrite a note the user cannot see, so the editor is not offered.
    readable: bool,
    /// What the preview draws, rebuilt when the text changes rather than on
    /// every frame.
    preview: String,
    preview_stale: bool,
    markdown: egui_commonmark::CommonMarkCache,
    /// Drawn this frame. A note that was not is being left, and is written at
    /// once.
    shown: bool,
    /// The watch page folds an empty note into a "Write a note" button.
    open: bool,
    /// Put the cursor in the text on the next frame.
    focus: bool,
}

impl NoteEditor {
    fn new(video: db::NoteVideo, page: Option<db::NotePage>) -> Self {
        let (body, tags) = page.map(|page| (page.body, page.tags)).unwrap_or_default();
        let written = !body.trim().is_empty();
        Self {
            video,
            open: written || !tags.is_empty(),
            // A note with words opens to be read; an empty one to be written.
            view: if written { NoteView::Preview } else { NoteView::Edit },
            body,
            tags,
            tag_draft: String::new(),
            dirty: false,
            edited: Instant::now(),
            save: NoteSave::Idle,
            readable: true,
            preview: String::new(),
            preview_stale: true,
            markdown: egui_commonmark::CommonMarkCache::default(),
            shown: false,
            focus: false,
        }
    }

    fn unreadable(video: db::NoteVideo, reason: String) -> Self {
        let mut note = Self::new(video, None);
        note.readable = false;
        note.open = true;
        note.save = NoteSave::Failed(reason);
        note
    }

    fn changed(&mut self) {
        self.dirty = true;
        self.edited = Instant::now();
        self.preview_stale = true;
    }

    fn is_empty(&self) -> bool {
        self.body.trim().is_empty() && self.tags.is_empty()
    }
}

/// One row of the Notes page, with what it shows and searches by worked out
/// once when the list is read.
struct NotesRow {
    item: db::NotedVideo,
    search: String,
    excerpt: String,
    /// Channel, moment count and when last edited, as one line.
    meta: String,
}

/// The Notes page's own state: the rows, the search and tag filters, and the
/// video whose notes are open.
struct NotesPage {
    rows: Load<Vec<NotesRow>>,
    query: String,
    tags_on: Vec<String>,
    /// Every tag in use, for the filter chips.
    all_tags: Vec<String>,
    /// Which rows pass the filters, worked out when they change.
    shown: Vec<usize>,
    selected: Option<String>,
    selected_video: Option<db::NoteVideo>,
    moments: Vec<db::VideoNote>,
    delete_armed: bool,
}

impl Default for NotesPage {
    fn default() -> Self {
        Self {
            rows: Load::Idle,
            query: String::new(),
            tags_on: Vec::new(),
            all_tags: Vec::new(),
            shown: Vec::new(),
            selected: None,
            selected_video: None,
            moments: Vec::new(),
            delete_armed: false,
        }
    }
}

impl NotesPage {
    fn set_rows(&mut self, list: Vec<db::NotedVideo>) {
        let mut all_tags: Vec<String> = Vec::new();
        let rows: Vec<NotesRow> = list
            .into_iter()
            .map(|item| {
                for tag in &item.tags {
                    if !all_tags.iter().any(|kept| kept.eq_ignore_ascii_case(tag)) {
                        all_tags.push(tag.clone());
                    }
                }
                let search = notes::search_text(&item.video.title, &item.video.channel_name, &item.body, &item.tags);
                let excerpt = notes::excerpt(&item.body, notes::EXCERPT_CHARS);
                let meta = note_row_meta(&item);
                NotesRow { item, search, excerpt, meta }
            })
            .collect();
        all_tags.sort_by_key(|tag| tag.to_lowercase());
        // A filter on a tag no note carries any more would hide everything.
        self.tags_on.retain(|wanted| all_tags.iter().any(|tag| tag.eq_ignore_ascii_case(wanted)));
        self.all_tags = all_tags;
        self.rows = Load::Ready(rows);
        self.refilter();
    }

    fn refilter(&mut self) {
        self.shown = match &self.rows {
            Load::Ready(rows) => rows
                .iter()
                .enumerate()
                .filter(|(_, row)| notes::matches(&row.search, &row.item.tags, &self.query, &self.tags_on))
                .map(|(index, _)| index)
                .collect(),
            _ => Vec::new(),
        };
    }

    fn toggle_tag(&mut self, tag: String) {
        if let Some(at) = self.tags_on.iter().position(|wanted| wanted.eq_ignore_ascii_case(&tag)) {
            self.tags_on.remove(at);
        } else {
            self.tags_on.push(tag);
        }
        self.refilter();
    }

    fn row(&self, video_id: &str) -> Option<&NotesRow> {
        self.rows.ready()?.iter().find(|row| row.item.video.video_id == video_id)
    }

    fn row_at(&self, index: usize) -> Option<&NotesRow> {
        self.rows.ready()?.get(index)
    }
}

/// What a click in the open note on the Notes page asked for.
enum NoteDetailAction {
    Back,
    Open(Option<f64>),
    Arm,
    Disarm,
    DeleteAll,
    DeleteMoment(String),
    Link(String),
}

fn note_video(card: &VideoCard) -> db::NoteVideo {
    db::NoteVideo {
        video_id: card.id.clone(),
        title: card.title.clone(),
        channel_id: card.channel_id.clone(),
        channel_name: card.channel_name.clone(),
    }
}

fn note_row_meta(item: &db::NotedVideo) -> String {
    let mut parts = Vec::new();
    if !item.video.channel_name.is_empty() {
        parts.push(item.video.channel_name.clone());
    }
    match item.moments {
        0 => {}
        1 => parts.push("1 moment".to_string()),
        n => parts.push(format!("{n} moments")),
    }
    if item.edited_at > 0 {
        parts.push(format!("edited {}", t::format_relative(item.edited_at)));
    }
    parts.join(" · ")
}

/// A note's view switch, save state, tags, and its text or rendering. Returns
/// a link clicked in the rendering, for the app to judge; the click itself
/// opens nothing.
fn draw_note(ui: &mut Ui, note: &mut NoteEditor) -> Option<String> {
    if !note.readable {
        note_status(ui, note);
        return None;
    }
    let split_fits = ui.available_width() >= NOTE_SPLIT_MIN_WIDTH;
    // A capture of selected note text needs the text, not its rendering.
    if select_aid_names("note") {
        note.view = NoteView::Edit;
    }
    // Side by side, chosen in a wide window, reads as Edit in a narrow one
    // and comes back when there is room again.
    let view = if note.view == NoteView::Split && !split_fits { NoteView::Edit } else { note.view };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (choice, label) in [
            (NoteView::Edit, "Edit"),
            (NoteView::Preview, "Preview"),
            (NoteView::Split, "Side by side"),
        ] {
            if choice == NoteView::Split && !split_fits {
                continue;
            }
            if t::choice_chip(ui, view == choice, label).clicked() {
                note.view = choice;
                note.focus = choice != NoteView::Preview;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| note_status(ui, note));
    });
    ui.add_space(10.0);
    note_tags(ui, note);
    ui.add_space(10.0);
    let mut clicked = None;
    match view {
        NoteView::Edit => note_text(ui, note),
        NoteView::Preview => clicked = note_preview(ui, note),
        NoteView::Split => {
            ui.columns(2, |columns| {
                note_text(&mut columns[0], note);
                clicked = note_preview(&mut columns[1], note);
            });
        }
    }
    clicked
}

/// "Saving…" while edits wait, "Saved" once written, and a failure in red.
fn note_status(ui: &mut Ui, note: &NoteEditor) {
    let (text, color) = match &note.save {
        NoteSave::Failed(reason) => (reason.as_str(), t::danger()),
        _ if note.dirty => ("Saving…", t::dim_2()),
        NoteSave::Saved => ("Saved", t::dim_2()),
        NoteSave::Idle => return,
    };
    ui.label(RichText::new(text).size(12.0).color(color));
}

/// The tag chips, each removed by a click, and a field that adds what is
/// typed on Enter.
fn note_tags(ui: &mut Ui, note: &mut NoteEditor) {
    let mut remove = None;
    let mut added = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for (index, tag) in note.tags.iter().enumerate() {
            if tag_chip(ui, tag).hint("Remove this tag").clicked() {
                remove = Some(index);
            }
        }
        let field = ui.add(
            egui::TextEdit::singleline(&mut note.tag_draft)
                .id_salt(("note-tag", &note.video.video_id))
                .hint_text(if note.tags.is_empty() { "Add tags…" } else { "Add a tag…" })
                .desired_width(130.0)
                .margin(t::FIELD_MARGIN),
        );
        if field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            added = notes::add_tags(&mut note.tags, &note.tag_draft);
            note.tag_draft.clear();
            // Back into the field, so the next tag is typed straight away.
            field.request_focus();
        }
    });
    if let Some(index) = remove {
        note.tags.remove(index);
    }
    if added || remove.is_some() {
        note.changed();
    }
}

/// The Markdown source, in a monospace face with room between the lines. Tab
/// indents (Shift+Tab takes it back) instead of leaving the field.
fn note_text(ui: &mut Ui, note: &mut NoteEditor) {
    let font = FontId::monospace(13.5);
    let color = t::text();
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
        // egui's own layouter copies the text the same way; the galley is
        // cached, so an unchanged note is not laid out again.
        let mut job = egui::text::LayoutJob::single_section(
            text.as_str().to_owned(),
            egui::TextFormat {
                font_id: font.clone(),
                color,
                line_height: Some(21.0),
                ..Default::default()
            },
        );
        job.wrap.max_width = wrap_width;
        ui.fonts(|fonts| fonts.layout_job(job))
    };
    let response = ui.add(
        egui::TextEdit::multiline(&mut note.body)
            .id_salt(("note-text", &note.video.video_id))
            .hint_text(NOTE_HINT)
            .desired_width(f32::INFINITY)
            .desired_rows(12)
            .lock_focus(true)
            .margin(Vec2::new(12.0, 10.0))
            .layouter(&mut layouter),
    );
    if note.focus {
        response.request_focus();
        note.focus = false;
    }
    select_aid(ui.ctx(), &response, "note", &note.body);
    if response.changed() {
        note.changed();
    }
}

fn note_preview(ui: &mut Ui, note: &mut NoteEditor) -> Option<String> {
    if note.preview_stale {
        note.preview = notes::without_images(&note.body).into_owned();
        note.preview_stale = false;
    }
    if note.body.trim().is_empty() {
        ui.label(
            RichText::new("Nothing written yet. Switch to Edit to start.")
                .size(13.0)
                .color(t::dim_2()),
        );
        return None;
    }
    show_markdown(ui, &mut note.markdown, &note.preview)
}

/// Draws Markdown in the app's look and returns a link clicked in it. The
/// renderer asks egui to open links itself; those requests are taken back
/// here so only links the app accepts are ever opened.
fn show_markdown(ui: &mut Ui, cache: &mut egui_commonmark::CommonMarkCache, text: &str) -> Option<String> {
    let before = ui.ctx().output(|output| output.commands.len());
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        // The app pins every text to one colour, which made **bold** (egui's
        // "strong" is a colour, not a weight) look like the words around it
        // and left links white. Here body text is a shade softer than strong
        // text and headings, and links take the link colour.
        visuals.override_text_color = None;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t::prose());
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, t::text());
        // The code block's fill; on a panel the default is the panel itself.
        visuals.extreme_bg_color = t::bg();
        visuals.code_bg_color = t::panel_3();
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, t::line());
        // Checkbox boxes rest in this fill, which vanished on a panel, and
        // the app's rounding made them circles.
        visuals.widgets.inactive.bg_fill = t::line();
        visuals.widgets.inactive.weak_bg_fill = t::line();
        for widget in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            widget.corner_radius = CornerRadius::same(t::RADIUS_SMALL);
        }
        let style = ui.style_mut();
        // Links are laid out top-aligned by the renderer; the words around
        // them follow, or a link sits higher than its sentence.
        style.override_text_valign = Some(Align::Min);
        style.spacing.item_spacing.y = 7.0;
        style.text_styles.insert(egui::TextStyle::Heading, t::semibold(20.0));
        style.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
        egui_commonmark::CommonMarkViewer::new().show(ui, cache, text);
    });
    ui.ctx().output_mut(|output| {
        let at = before.min(output.commands.len());
        let mut clicked = None;
        for command in output.commands.split_off(at) {
            match command {
                egui::OutputCommand::OpenUrl(open) => clicked = Some(open.url),
                other => output.commands.push(other),
            }
        }
        clicked
    })
}

/// A tag on a note being edited: a pill a click removes.
fn tag_chip(ui: &mut Ui, tag: &str) -> egui::Response {
    t::chip(ui, true, &format!("{tag}  ×"), 12.0, 24.0)
}

/// A tag shown on a row of the Notes page: read only.
fn tag_label(ui: &mut Ui, tag: &str) {
    egui::Frame::NONE
        .fill(t::tint(t::TINT_HOVER))
        .corner_radius(CornerRadius::same(t::RADIUS_SMALL))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(tag).size(11.0).color(t::dim())).selectable(false));
        });
}

/// A video's moment notes: the time opens the video there, × deletes the note.
/// Returns the time clicked and the note to delete.
fn moment_rows(ui: &mut Ui, moments: &[db::VideoNote]) -> (Option<f64>, Option<String>) {
    let mut seek = None;
    let mut delete = None;
    ui.label(RichText::new("Moments").font(t::semibold(14.0)));
    ui.add_space(4.0);
    let right = ui.max_rect().right();
    for moment in moments {
        ui.horizontal_top(|ui| {
            let time = RichText::new(t::format_clock(moment.seconds))
                .font(t::semibold(13.0))
                .color(ui.visuals().hyperlink_color);
            if ui.link(time).hint("Play from here").clicked() {
                seek = Some(moment.seconds);
            }
            // The text wraps short of the row's end, where × always sits.
            let room = (right - ui.cursor().left() - 30.0).max(60.0);
            let top = ui.cursor().top();
            ui.allocate_ui_with_layout(Vec2::new(room, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(room);
                ui.add(egui::Label::new(RichText::new(&moment.note).size(13.0)).wrap());
            });
            let cross = Rect::from_min_size(egui::pos2(right - 22.0, top - 4.0), Vec2::new(22.0, 18.0));
            let response = ui
                .interact(cross, ui.id().with(("moment-delete", &moment.id)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            t::paint_chrome_button(ui, cross, &response, true, |painter, rect, color| {
                painter.text(rect.center(), Align2::CENTER_CENTER, "×", t::regular(14.0), color);
            });
            if response.hint("Delete this note").clicked() {
                delete = Some(moment.id.clone());
            }
        });
    }
    (seek, delete)
}

/// The tab the Subscriptions page opens on: the one remembered on this
/// device while it still exists, otherwise "All" (`None`), for instance after
/// it was deleted here or on another device.
fn remembered_feed_tab(stored: Option<&str>, tabs: &[db::FeedTab]) -> Option<String> {
    let stored = stored.map(str::trim).filter(|id| !id.is_empty())?;
    tabs.iter().find(|tab| tab.tab_id == stored).map(|tab| tab.tab_id.clone())
}

/// The tab `feed:<spec>` names: one whose name it is, letter case aside, or
/// else the one at that place in the row, counting from 1.
fn find_feed_tab<'a>(tabs: &'a [db::FeedTab], spec: &str) -> Option<&'a db::FeedTab> {
    let spec = spec.trim();
    let folded = spec.to_lowercase();
    tabs.iter().find(|tab| tab.name.to_lowercase() == folded).or_else(|| {
        let place: usize = spec.parse().ok()?;
        tabs.get(place.checked_sub(1)?)
    })
}

/// What `UNLISTD_START=feed:<tab>` names after the colon, if anything.
fn start_feed_tab(value: &str) -> Option<&str> {
    match value.trim().split_once(':') {
        Some(("feed", spec)) if !spec.trim().is_empty() => Some(spec.trim()),
        _ => None,
    }
}

/// The tab editor's list: every subscription, then the channels in the tab
/// that are not subscriptions, so those can be taken out too.
fn picker_rows(subs: &[Subscription], members: &[db::FeedTabChannel]) -> Vec<PickerRow> {
    let inside: HashSet<&str> = members.iter().map(|member| member.channel_id.as_str()).collect();
    let subscribed: HashSet<&str> = subs.iter().map(|sub| sub.channel_id.as_str()).collect();
    let row = |channel_id: &str, name: &str, avatar: &str, subscribed: bool| {
        let name = if name.is_empty() { channel_id } else { name };
        // An avatar off YouTube's image hosts, say from a sync file, is not fetched.
        let avatar = if is_youtube_image(avatar) { avatar } else { "" };
        PickerRow {
            channel_id: channel_id.to_string(),
            name: name.to_string(),
            avatar: avatar.to_string(),
            key: name.to_lowercase(),
            subscribed,
            inside: inside.contains(channel_id),
        }
    };
    let mut rows: Vec<PickerRow> = subs
        .iter()
        .map(|sub| row(&sub.channel_id, &sub.channel_name, &sub.channel_avatar, true))
        .collect();
    let mut others: Vec<PickerRow> = members
        .iter()
        .filter(|member| !subscribed.contains(member.channel_id.as_str()))
        .map(|member| row(&member.channel_id, &member.channel_name, &member.channel_avatar, false))
        .collect();
    others.sort_by(|a, b| a.key.cmp(&b.key));
    rows.append(&mut others);
    rows
}

/// The rows whose name holds `filter`, letter case aside, as indices.
fn filter_picker(rows: &[PickerRow], filter: &str) -> Vec<usize> {
    let filter = filter.trim().to_lowercase();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.key.contains(&filter))
        .map(|(index, _)| index)
        .collect()
}

/// A one-line field for a tab name. Returns whether Enter confirmed it and
/// whether Escape left it.
fn tab_name_input(ui: &mut Ui, field: &mut TabNameField, hint: &str, width: f32) -> (bool, bool) {
    let response = ui.add(
        egui::TextEdit::singleline(&mut field.text)
            .hint_text(RichText::new(hint).color(t::dim_2()))
            .desired_width(width)
            .margin(t::FIELD_MARGIN),
    );
    if std::mem::take(&mut field.focus) {
        response.request_focus();
    }
    if response.changed() {
        field.error = None;
    }
    let (enter, escape) =
        ui.input(|input| (input.key_pressed(egui::Key::Enter), input.key_pressed(egui::Key::Escape)));
    (response.lost_focus() && enter, response.lost_focus() && escape)
}

/// The video `UNLISTD_START=notes:<id>` opens the Notes page on.
fn start_notes_video(value: &str) -> Option<String> {
    match value.trim().split_once(':') {
        Some(("notes", id)) if unlistd_youtube::is_video_id(id) => Some(id.to_string()),
        _ => None,
    }
}

/// The Settings tab `UNLISTD_START=settings:<tab>` names, such as
/// `settings:ai`. Plain `settings` names none, and the page opens on its
/// remembered tab.
fn start_settings_tab(value: &str) -> Option<SettingsTab> {
    match value.trim().split_once(':') {
        Some(("settings", tab)) => SettingsTab::from_id(tab),
        _ => None,
    }
}

/// The tab of the Podcasts page `UNLISTD_START` names: `podcasts` is New
/// episodes, `podcasts:following` and `podcasts:search` the others.
fn start_podcast_tab(value: &str) -> Option<PodcastTab> {
    match value.trim() {
        "podcasts" => Some(PodcastTab::Episodes),
        "podcasts:following" => Some(PodcastTab::Following),
        "podcasts:search" => Some(PodcastTab::Search),
        _ => None,
    }
}

/// The page `UNLISTD_START` names: `channel:<id>`, `channel-podcasts:<id>`
/// (the channel's Podcasts tab), `playlist:<id>`,
/// `podcast:<id>`, `local-playlist:<id>`, `video:<id>`, `settings:<tab>`,
/// `feed:<tab name or place>`,
/// `feed-edit`, `podcasts[:<tab>]`, or one of the pages that need no id.
/// Anything else is ignored.
fn start_route(value: &str) -> Option<Route> {
    let value = value.trim();
    if start_podcast_tab(value).is_some() {
        return Some(Route::Podcasts);
    }
    match value.split_once(':') {
        Some(("channel" | "channel-podcasts", id)) if unlistd_youtube::is_channel_id(id) => {
            Some(Route::Channel(id.to_string()))
        }
        Some(("playlist", id)) if unlistd_youtube::is_playlist_id(id) => {
            Some(Route::RemotePlaylist(id.to_string()))
        }
        Some(("podcast", id)) if unlistd_youtube::is_playlist_id(id) => Some(Route::Podcast(id.to_string())),
        // One of the user's own playlists, by its local id.
        Some(("local-playlist", id)) if !id.trim().is_empty() => Some(Route::Playlist(id.trim().to_string())),
        Some(("video", id)) if unlistd_youtube::is_video_id(id) => Some(Route::Watch(id.to_string())),
        Some(("settings", tab)) if SettingsTab::from_id(tab).is_some() => Some(Route::Settings),
        Some(("notes", id)) if unlistd_youtube::is_video_id(id) => Some(Route::Notes),
        Some(("feed", _)) if start_feed_tab(value).is_some() => Some(Route::Subscriptions),
        Some(_) => None,
        None => match value {
            "settings" => Some(Route::Settings),
            "feed" | "feed-edit" => Some(Route::Subscriptions),
            "history" => Some(Route::History),
            "downloads" => Some(Route::Downloads),
            "notes" => Some(Route::Notes),
            "projects" => Some(Route::Projects),
            "saved" => Some(Route::Saved),
            "playlists" => Some(Route::Playlists),
            "stats" => Some(Route::Stats),
            "signin" => Some(Route::SignIn),
            _ => None,
        },
    }
}

/// Whether a refresh may start: one runs at a time, and none starts before the
/// pause YouTube asked for is over. Times are in milliseconds.
fn may_refresh(running: bool, cooldown_until: i64, now: i64) -> bool {
    !running && now >= cooldown_until
}

/// Whether the subscriptions feed or the podcast episodes may start a
/// refresh. They ask the same YouTube, so neither starts while either runs,
/// and both keep to the one pause YouTube asked for.
fn both_feeds_may_refresh(feed_running: bool, podcasts_running: bool, cooldown_until: i64, now: i64) -> bool {
    may_refresh(feed_running || podcasts_running, cooldown_until, now)
}

/// When the pause YouTube asked for ends, in milliseconds; 0 for never. One
/// setting for both feeds.
fn cooldown_until(conn: &Connection) -> i64 {
    db::get_setting(conn, FEED_COOLDOWN_KEY).and_then(|until| until.parse().ok()).unwrap_or(0)
}

/// Starts the half-hour pause after YouTube turned a refresh away, whichever
/// feed it was.
fn start_cooldown(conn: &Connection, now: i64) -> rusqlite::Result<()> {
    db::set_setting(conn, FEED_COOLDOWN_KEY, &(now + FEED_COOLDOWN_MS).to_string())
}

/// What a finished episodes refresh has to say, in the words the
/// subscriptions feed uses.
fn podcast_note(asked: usize, failed: usize, blocked: bool) -> Option<String> {
    if blocked {
        Some("YouTube asked for a pause. Podcasts refresh again in 30 minutes.".into())
    } else if failed == 0 {
        None
    } else if failed == asked {
        Some("Could not refresh the podcasts".into())
    } else if failed == 1 {
        Some("Could not refresh 1 podcast".into())
    } else {
        Some(format!("Could not refresh {failed} podcasts"))
    }
}

/// Writes what one podcast answered into the episode cache. A failure only
/// stamps the podcast: the episodes cached for it earlier stay.
fn store_podcast_feed(
    conn: &Connection,
    playlist_id: &str,
    answer: &Result<PodcastFeed, String>,
    now: i64,
) -> rusqlite::Result<()> {
    let result = match answer {
        Ok(feed) => {
            let rows: Vec<db::PodcastEpisode> = feed
                .episodes
                .iter()
                .enumerate()
                .map(|(position, card)| db::PodcastEpisode {
                    playlist_id: playlist_id.to_string(),
                    video_id: card.id.clone(),
                    title: card.title.clone(),
                    channel_id: card.channel_id.clone(),
                    channel_name: card.channel_name.clone(),
                    podcast_title: String::new(),
                    published: card.published_unix,
                    published_exact: feed.exact,
                    views: card.views,
                    duration: card.duration,
                    position: position as i64,
                })
                .collect();
            db::upsert_podcast_episodes(conn, &rows, now)?;
            if rows.is_empty() { "empty" } else { "ok" }
        }
        Err(error) => error,
    };
    db::stamp_podcast(conn, playlist_id, result, now)
}

/// The card of a cached episode. The podcast's name stands where the
/// channel's would; the channel id stays, so the name still opens the
/// channel. Its age is written now, from the stored time.
fn episode_card(episode: db::PodcastEpisode) -> VideoCard {
    VideoCard {
        thumbnail: unlistd_youtube::thumbnail(&episode.video_id),
        published: if episode.published > 0 {
            t::format_relative(episode.published * 1000)
        } else {
            String::new()
        },
        id: episode.video_id,
        title: episode.title,
        channel_id: episode.channel_id,
        channel_name: if episode.podcast_title.is_empty() { episode.channel_name } else { episode.podcast_title },
        channel_avatar: String::new(),
        duration: episode.duration,
        views: episode.views,
        published_unix: episode.published,
        live: false,
    }
}

/// A podcast's episodes newest first, by the ages its page gave them. The
/// sort is stable, so episodes of the same age keep the playlist's order,
/// and those without an age go last. An ordinary playlist keeps its order.
fn newest_first_if_podcast(playlist: &mut RemotePlaylist) {
    if playlist.podcast.is_some() {
        playlist.videos.sort_by_key(|video| (video.published_unix == 0, std::cmp::Reverse(video.published_unix)));
    }
}

/// The part of a picture, as texture coordinates, that fills a frame of
/// `aspect` (width over height) without stretching it: the middle of it.
fn cover_uv(width: f32, height: f32, aspect: f32) -> Rect {
    let full = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    if width <= 0.0 || height <= 0.0 || aspect <= 0.0 {
        return full;
    }
    let picture = width / height;
    if picture > aspect {
        let keep = aspect / picture;
        Rect::from_min_max(egui::pos2((1.0 - keep) / 2.0, 0.0), egui::pos2((1.0 + keep) / 2.0, 1.0))
    } else {
        let keep = picture / aspect;
        Rect::from_min_max(egui::pos2(0.0, (1.0 - keep) / 2.0), egui::pos2(1.0, (1.0 + keep) / 2.0))
    }
}

/// "459 episodes", "1 episode", or "Podcast" when the count is unknown.
fn episode_count_text(count: i64) -> String {
    match count {
        0 => "Podcast".to_string(),
        1 => "1 episode".to_string(),
        count => format!("{} episodes", t::format_compact(count as u64)),
    }
}

/// A podcast's description as its page shows it: the first paragraphs, up
/// to about 400 characters, ending on a whole word.
fn short_description(text: &str) -> String {
    const LIMIT: usize = 400;
    let text = text.trim();
    if text.chars().count() <= LIMIT {
        return text.to_string();
    }
    let cut: String = text.chars().take(LIMIT).collect();
    let end = cut.rfind(char::is_whitespace).unwrap_or(cut.len());
    format!("{}…", cut[..end].trim_end())
}

/// A text laid out to `width`, at most `rows` lines, ending in "…" when it
/// does not fit.
fn elided(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, width);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    job.wrap.overflow_character = Some('…');
    painter.layout_job(job)
}

/// What a finished feed refresh has to say, if anything.
/// One action of the Library card from its file dialog to its result line, on
/// the thread `start_library_job` gave it. `None` when the dialog was closed
/// without a file.
fn run_library_job(
    job: LibraryJob,
    conn: &Mutex<Connection>,
    device: &str,
) -> Option<Result<String, String>> {
    let dialog = rfd::FileDialog::new();
    Some(match job {
        LibraryJob::Takeout => {
            let path = dialog
                .set_title("Import from Google Takeout")
                .add_filter("Google Takeout", &["zip", "csv"])
                .pick_file()?;
            import_takeout(&path, conn)
        }
        LibraryJob::Export => {
            let path = dialog
                .set_title("Export library")
                .add_filter("UnlistD library", &["json"])
                .set_file_name("unlistd-library.json")
                .save_file()?;
            export_library(&path, conn, device)
        }
        LibraryJob::Import => {
            let path = dialog
                .set_title("Import library")
                .add_filter("UnlistD library", &["json"])
                .pick_file()?;
            import_library(&path, conn)
        }
    })
}

/// Follows the channels of a Takeout archive or `subscriptions.csv`. The
/// file is read before the database is locked, so the window never waits on
/// the disk.
fn import_takeout(path: &Path, conn: &Mutex<Connection>) -> Result<String, String> {
    let channels = unlistd_youtube::takeout::read_subscriptions(path)?;
    let mut conn = conn.lock().map_err(|_| "database lock poisoned".to_string())?;
    Ok(db::import_subscriptions(&mut conn, &channels)?.summary())
}

fn export_library(path: &Path, conn: &Mutex<Connection>, device: &str) -> Result<String, String> {
    let snapshot = {
        let conn = conn.lock().map_err(|_| "database lock poisoned".to_string())?;
        db::library_snapshot(&conn, device)?
    };
    std::fs::write(path, snapshot).map_err(|e| format!("The library could not be saved: {e}"))?;
    Ok(format!("Library saved to {}", path.display()))
}

fn import_library(path: &Path, conn: &Mutex<Connection>) -> Result<String, String> {
    let library = db::read_library(path)?;
    let mut conn = conn.lock().map_err(|_| "database lock poisoned".to_string())?;
    let report = db::merge_payload(&mut conn, &library)?;
    Ok(format!("Library imported: {} changes", report.records_applied))
}

fn feed_note(asked: usize, failed: usize, blocked: bool) -> Option<String> {
    if blocked {
        Some("YouTube asked for a pause. The feed refreshes again in 30 minutes.".into())
    } else if failed == 0 {
        None
    } else if failed == asked {
        Some("Could not refresh the feed".into())
    } else if failed == 1 {
        Some("Could not refresh 1 channel".into())
    } else {
        Some(format!("Could not refresh {failed} channels"))
    }
}

/// Writes what one channel answered into the feed cache. A failure only
/// stamps the channel: the videos cached for it earlier stay.
fn store_channel_feed(
    conn: &Connection,
    channel_id: &str,
    answer: &Result<ChannelFeed, String>,
    now: i64,
) -> rusqlite::Result<()> {
    let result = match answer {
        Ok(feed) => {
            let exact = feed.source == FeedSource::Rss;
            let rows: Vec<db::FeedVideo> = feed.videos.iter().map(|card| feed_row(card, exact)).collect();
            db::upsert_feed_videos(conn, &rows, now)?;
            if rows.is_empty() { "empty" } else { "ok" }
        }
        Err(error) => error,
    };
    db::stamp_feed_channel(conn, channel_id, result, now)
}

/// A card as the feed cache keeps it. `exact` says whether its upload time
/// came from a feed or was worked out from "3 weeks ago".
fn feed_row(card: &VideoCard, exact: bool) -> db::FeedVideo {
    db::FeedVideo {
        video_id: card.id.clone(),
        channel_id: card.channel_id.clone(),
        title: card.title.clone(),
        channel_name: card.channel_name.clone(),
        published: card.published_unix,
        published_exact: exact,
        views: card.views,
        duration: card.duration,
        live: card.live,
    }
}

/// The card of a cached feed video. Its age is written now, from the stored
/// time, because the row may be days old.
fn feed_card(video: db::FeedVideo, channel_avatar: &str) -> VideoCard {
    VideoCard {
        thumbnail: unlistd_youtube::thumbnail(&video.video_id),
        published: if video.published > 0 {
            t::format_relative(video.published * 1000)
        } else {
            String::new()
        },
        id: video.video_id,
        title: video.title,
        channel_id: video.channel_id,
        channel_name: video.channel_name,
        channel_avatar: channel_avatar.to_string(),
        duration: video.duration,
        views: video.views,
        published_unix: video.published,
        live: video.live,
    }
}

/// Whether an image address is on one of YouTube's own image hosts.
fn is_youtube_image(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "https"
        && [".ggpht.com", ".googleusercontent.com", ".ytimg.com"]
            .iter()
            .any(|site| host.ends_with(site))
}

/// The length to store for a video: the one its card gave, and otherwise the
/// one the player reports, which is 0 until it has opened the stream.
fn watched_duration(card: i64, reported: f64) -> i64 {
    if card > 0 {
        card
    } else {
        reported as i64
    }
}

/// Where a video starts when no time was asked for: the stored position,
/// unless that is within its first seconds or its last ones. A live stream
/// starts where it is now. A length of 0 is a length nobody told the card
/// (the subscriptions feed and the library do not), not a live stream, so
/// such a video resumes too.
fn resume_point(live: bool, resume: i64, duration: i64) -> f64 {
    if !live && resume > 5 && (duration == 0 || resume < duration - 10) {
        resume as f64
    } else {
        0.0
    }
}

/// The position and the length history keeps for what is being watched. A
/// live stream has neither: there is nothing to come back to, and the numbers
/// mpv reports for one would list it under Continue watching or tick it off
/// as watched. Its watch time is counted all the same.
fn watch_progress(live: bool, duration_hint: i64, position: f64, reported: f64) -> (i64, i64) {
    if live {
        (0, 0)
    } else {
        (position as i64, watched_duration(duration_hint, reported))
    }
}

fn relative_seek_target(position: f64, pending: Option<f64>, delta: f64, limit: f64) -> f64 {
    (pending.unwrap_or(position) + delta).clamp(0.0, limit)
}

/// A ChatGPT sign-in that has the app keep each refresh token OpenAI
/// replaces the last with, so that the next launch can still use it, and
/// forget the sign-in once OpenAI no longer accepts it.
fn kept_chatgpt(
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    session: crate::summary_auth::ChatGptSession,
) -> Arc<crate::summary_auth::ChatGptSession> {
    let (tx, ctx, id) = (tx.clone(), ctx.clone(), session.id());
    Arc::new(session.on_change(move |kept| {
        let _ = tx.send(Msg::ChatGptKept(id, kept));
        ctx.request_repaint();
    }))
}

/// An explicit seek during stream lookup wins. Otherwise a first load uses
/// its saved start, and an active reload continues from the playback clock.
fn arrival_start(pending: &PendingPlay, last_seek: Option<f64>, snapshot: crate::embed::Snapshot) -> f64 {
    match (pending.reopen, last_seek) {
        (_, Some(seek)) => seek,
        (false, None) => pending.start_at,
        (true, None) if snapshot.started => snapshot.position,
        (true, None) => pending.start_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reopening(reopen: bool) -> PendingPlay {
        PendingPlay {
            card: App::stored_card("abc", "", "", "", 0),
            start_at: 120.0,
            height: 1080,
            reopen,
            started_at: Instant::now(),
        }
    }

    fn played_to(position: f64) -> crate::embed::Snapshot {
        crate::embed::Snapshot { position, started: position > 0.0, ..Default::default() }
    }

    #[test]
    fn a_reopened_stream_keeps_a_seek_made_while_it_was_looked_up() {
        assert_eq!(arrival_start(&reopening(true), Some(300.0), played_to(130.0)), 300.0);
        // 0:00 reads as not started, and the seek still wins.
        assert_eq!(arrival_start(&reopening(true), Some(0.0), played_to(0.0)), 0.0);
        // The seek sent, its position not reported yet.
        assert_eq!(arrival_start(&reopening(true), Some(45.0), played_to(130.0)), 45.0);
    }

    #[test]
    fn a_reopened_stream_without_a_seek_goes_on_from_where_it_played_to() {
        assert_eq!(arrival_start(&reopening(true), None, played_to(130.0)), 130.0);
        assert_eq!(arrival_start(&reopening(true), None, played_to(0.0)), 120.0);
    }

    #[test]
    fn relative_shortcut_uses_the_pending_resume_before_the_clock_starts() {
        assert_eq!(relative_seek_target(0.0, Some(120.0), 10.0, f64::MAX), 130.0);
        assert_eq!(relative_seek_target(0.0, Some(130.0), 10.0, f64::MAX), 140.0);
        assert_eq!(relative_seek_target(120.0, Some(240.0), 10.0, f64::MAX), 250.0);
    }

    #[test]
    fn a_seek_during_first_load_lookup_overrides_the_saved_start() {
        assert_eq!(arrival_start(&reopening(false), Some(300.0), played_to(0.0)), 300.0);
        assert_eq!(arrival_start(&reopening(false), Some(0.0), played_to(0.0)), 0.0);
        assert_eq!(arrival_start(&reopening(false), None, played_to(0.0)), 120.0);
    }

    fn memory_library() -> Mutex<Connection> {
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        Mutex::new(conn)
    }

    /// Cancel closes the sign-in page while YouTube is still being asked: the
    /// answer that comes later is for no one, and so is one for an attempt
    /// before the present one.
    #[test]
    fn a_sign_in_answer_is_taken_only_by_the_attempt_still_waiting_for_it() {
        let flow = |finishing| SignInFlow {
            view: None,
            opened: Instant::now(),
            last_read: Instant::now(),
            found: None,
            finishing,
            first_page_logged: false,
            bounds: [0; 4],
        };
        assert!(sign_in_awaits(Some(&flow(Some(2))), 2));
        assert!(!sign_in_awaits(Some(&flow(Some(2))), 1), "an earlier attempt, cancelled and started over");
        assert!(!sign_in_awaits(Some(&flow(None)), 2), "a new page that has asked nothing yet");
        assert!(!sign_in_awaits(None, 2), "cancelled, or the page was left");
    }

    /// A file in the temporary folder that no other test uses.
    fn temp_file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("unlistd-app-test-{}-{name}", std::process::id()))
    }

    fn subscription_names(conn: &Mutex<Connection>) -> Vec<String> {
        db::list_subscriptions(&conn.lock().unwrap()).into_iter().map(|sub| sub.channel_name).collect()
    }

    #[test]
    fn a_takeout_file_ends_as_subscriptions_and_one_result_line() {
        let conn = memory_library();
        db::set_subscription(&conn.lock().unwrap(), "UC0000000000000000000001", "Already Here", "", true)
            .unwrap();
        let path = temp_file("subscriptions.csv");
        std::fs::write(
            &path,
            "Channel Id,Channel Url,Channel Title\n\
             UC0000000000000000000001,http://www.youtube.com/channel/UC0000000000000000000001,Already Here\n\
             UC0000000000000000000002,http://www.youtube.com/channel/UC0000000000000000000002,New One\n\
             UC0000000000000000000003,https://www.youtube.com/channel/UC0000000000000000000003,\"New, Two\"\n",
        )
        .unwrap();
        let line = import_takeout(&path, &conn);
        assert_eq!(line, Ok("2 added, 1 already subscribed".to_string()));
        assert_eq!(subscription_names(&conn), ["Already Here", "New One", "New, Two"]);

        // A file that is something else gives its one line and changes nothing.
        std::fs::write(&path, "not a list of channels").unwrap();
        let refused = import_takeout(&path, &conn);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(refused, Err("This file has no subscriptions in it.".to_string()));
        assert_eq!(subscription_names(&conn).len(), 3);
    }

    #[test]
    fn a_library_goes_out_to_a_file_and_into_another_install() {
        let a = memory_library();
        db::set_subscription(&a.lock().unwrap(), "UC0000000000000000000001", "Followed", "", true).unwrap();
        db::set_saved(&a.lock().unwrap(), "savedvideo1", "Saved", "UC0000000000000000000001", "Followed", 300, true)
            .unwrap();
        let path = temp_file("library.json");
        assert_eq!(export_library(&path, &a, "dev-a"), Ok(format!("Library saved to {}", path.display())));

        let b = memory_library();
        // One subscription and one saved video are new to it.
        assert_eq!(import_library(&path, &b), Ok("Library imported: 2 changes".to_string()));
        assert_eq!(subscription_names(&b), ["Followed"]);
        assert!(db::is_saved(&b.lock().unwrap(), "savedvideo1"));
        // The same file again has nothing newer than what is here now.
        assert_eq!(import_library(&path, &b), Ok("Library imported: 0 changes".to_string()));

        std::fs::write(&path, "{}").unwrap();
        let refused = import_library(&path, &b);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(refused, Err("This file is not a UnlistD library.".to_string()));
    }

    #[test]
    fn previews_start_at_ten_percent_clamped_between_five_and_thirty_seconds() {
        assert_eq!(App::preview_start(30), 5.0);
        assert_eq!(App::preview_start(120), 12.0);
        assert_eq!(App::preview_start(213), 21.3);
        assert_eq!(App::preview_start(600), 30.0);
        assert_eq!(App::preview_start(0), 5.0);
        assert_eq!(App::preview_start(-1), 5.0);
    }

    #[test]
    fn player_width_matches_the_watch_layout() {
        // Wide mode uses everything.
        assert_eq!(player_width(1000.0, true), 1000.0);
        // Normal mode is 64 %, but never below 320 and never leaving less than
        // 300 px for the related rail.
        assert!((player_width(1440.0, false) - 921.6).abs() < 0.01);
        assert_eq!(player_width(500.0, false), 320.0);
        assert_eq!(player_width(400.0, false), 320.0);
        // A page that cannot fit the rail still yields a usable player.
        assert!(player_width(600.0, false) >= 320.0);
    }

    #[test]
    fn closing_page_shift_is_the_open_in_reverse() {
        let close = |(push, opacity): (f32, f32), push_expected: f32, opacity_expected: f32| {
            assert!((push - push_expected).abs() < 1e-5, "push {push}");
            assert!(
                (opacity - opacity_expected).abs() < 1e-5,
                "opacity {opacity}"
            );
        };
        close(page_shift(0.0, true), 0.0, 1.0);
        close(page_shift(1.0, true), 1.0, 0.28);
        close(page_shift(0.0, false), 1.0, 0.28);
        close(page_shift(1.0, false), 0.0, 1.0);
        for step in 0..=10 {
            let p = step as f32 / 10.0;
            let open = page_shift(p, true);
            let close = page_shift(1.0 - p, false);
            assert!((open.0 - close.0).abs() < 1e-6);
            assert!((open.1 - close.1).abs() < 1e-6);
        }
    }

    #[test]
    fn the_route_swaps_only_after_the_full_motion() {
        assert!(!transition_finished(0.31, 0.32));
        assert!(!transition_finished(0.0, 0.32));
        assert!(transition_finished(0.32, 0.32));
        assert!(transition_finished(0.9, 0.32));
        // Slow mode stretches the same check, so it swaps later, not earlier.
        assert_eq!(anim_scale("slow") * 0.32, 0.528);
        assert!(!transition_finished(0.32, anim_scale("slow") * 0.32));
    }

    #[test]
    fn reversal_takes_only_the_remaining_distance() {
        assert_eq!(travel_duration(0.2, 0.0, 1.0), 0.2);
        assert!((travel_duration(0.2, 0.4, 0.0) - 0.08).abs() < 1e-6);
        assert_eq!(travel_duration(0.0, 1.0, 1.0), 0.001, "a zero-length slide still divides by something");
    }

    #[test]
    fn animation_presets_scale_around_the_default() {
        assert_eq!(anim_scale("normal"), 1.0);
        // Missing or stale values must not change the original timing.
        assert_eq!(anim_scale(""), 1.0);
        assert_eq!(anim_scale("turbo"), 1.0);
        assert!(anim_scale("slow") > 1.0);
        assert!(anim_scale("fast") < 1.0);
        assert_eq!(anim_preset("fast"), "fast");
        assert_eq!(anim_preset(" slow "), "slow");
    }

    #[test]
    fn the_save_menu_opens_above_a_control_bar_that_has_room_over_it() {
        // A large window: the bar at the bottom of a tall player.
        let area = Rect::from_min_max(egui::pos2(264.0, 56.0), egui::pos2(1900.0, 1060.0));
        let bar = Rect::from_min_max(egui::pos2(300.0, 780.0), egui::pos2(1300.0, 860.0));
        let button = Rect::from_min_max(egui::pos2(1100.0, 816.0), egui::pos2(1134.0, 850.0));
        let place = bookmark_menu_place(area, bar, button);
        assert_eq!(place.align, egui::RectAlign::TOP_END);
        // Its bottom is over the bar's top, not over the button's.
        assert_eq!(place.gap, button.top() - bar.top() + MENU_CLEARANCE);
        // All of it below the top bar.
        assert!(bar.top() - MENU_CLEARANCE - place.room - POPUP_FRAME_ALLOWANCE >= area.top());
    }

    #[test]
    fn under_a_short_player_the_save_menu_opens_below_its_bar_inside_the_page() {
        // 900 by 560: the player is short and at the top, with no room over
        // its bar for the menu between it and the top bar.
        let area = Rect::from_min_max(egui::pos2(264.0, 56.0), egui::pos2(880.0, 540.0));
        let bar = Rect::from_min_max(egui::pos2(278.0, 106.0), egui::pos2(570.0, 186.0));
        let button = Rect::from_min_max(egui::pos2(414.0, 146.0), egui::pos2(448.0, 180.0));
        let place = bookmark_menu_place(area, bar, button);
        assert_eq!(place.align, egui::RectAlign::BOTTOM_START, "below, and not over the sidebar");
        let top = button.bottom() + place.gap;
        assert_eq!(top, bar.bottom() + MENU_CLEARANCE, "clear of the whole control bar");
        assert!(top + place.room + POPUP_FRAME_ALLOWANCE <= area.bottom());
        assert!(button.left() + BOOKMARK_MENU_OUTER_WIDTH <= area.right());
    }

    #[test]
    fn the_window_size_reads_back_as_it_was_stored() {
        let size = UiSize { size: Vec2::new(1440.0, 900.0), zoom: 1.25 };
        assert_eq!(size.format(), "1440x900@1.25");
        assert_eq!(UiSize::parse(&size.format()), Some(size));
        // Below the window's minimum, a zoom egui would not take, or not a
        // size at all: the default is used instead.
        assert_eq!(UiSize::parse("640x480@1"), None);
        assert_eq!(UiSize::parse("1440x900@9"), None);
        assert_eq!(UiSize::parse("1440x900"), None);
        assert_eq!(UiSize::parse(""), None);
    }

    #[test]
    fn a_card_shows_its_upload_date_beside_its_views() {
        let mut card = uploaded("a", 0);
        card.published = "3 days ago".into();
        assert_eq!(card_meta(&card), "10 views · 3 days ago");
        card.views = 0;
        assert_eq!(card_meta(&card), "3 days ago");
        card.published = "0 seconds ago".into();
        assert_eq!(card_meta(&card), "New");
        card.live = true;
        assert_eq!(card_meta(&card), "Live now");
    }

    #[test]
    fn the_save_menu_never_claims_more_height_than_the_page_has() {
        // A page with less height than the menu's frame on either side.
        let area = Rect::from_min_max(egui::pos2(0.0, 56.0), egui::pos2(900.0, 80.0));
        let point = Rect::from_center_size(egui::pos2(450.0, 68.0), Vec2::ZERO);
        assert_eq!(bookmark_menu_place(area, point, point).room, 0.0);
        let area = Rect::from_min_max(egui::pos2(0.0, 56.0), egui::pos2(900.0, 120.0));
        let point = Rect::from_center_size(egui::pos2(450.0, 90.0), Vec2::ZERO);
        let place = bookmark_menu_place(area, point, point);
        assert!(90.0 - MENU_CLEARANCE - place.room - POPUP_FRAME_ALLOWANCE >= area.top());
        // The list gives up its height before the field under it does.
        assert_eq!(playlist_list_height(-20.0), 0.0);
        assert_eq!(playlist_list_height(120.0), 120.0);
        assert_eq!(playlist_list_height(900.0), BOOKMARK_PLAYLISTS_HEIGHT);
        // Projects take a share of the lists' room, never all of it.
        assert_eq!(project_list_height(-20.0), 0.0);
        assert_eq!(project_list_height(100.0), 40.0);
        // Less than a row folds the projects into a button.
        assert_eq!(project_list_height(80.0), 0.0);
        assert_eq!(project_list_height(900.0), BOOKMARK_PROJECTS_HEIGHT);
    }

    #[test]
    fn with_the_speed_off_every_motion_is_done_at_once() {
        assert_eq!(anim_preset("off"), "off");
        assert_eq!(anim_scale("off"), 0.0);
        let duration = REVEAL_DURATION * anim_scale("off");
        assert_eq!(motion_progress(0.0, duration), 1.0, "no division by a zero duration");
        assert!(transition_finished(0.0, duration));
        assert_eq!(motion_progress(0.16, 0.32), 0.5);
        assert_eq!(motion_progress(1.0, 0.32), 1.0);
    }

    #[test]
    fn a_toast_rises_rests_and_leaves_the_way_it_came() {
        let travel = 0.24;
        let (start, next) = toast_motion(0.0, travel);
        assert_eq!(start, 0.0);
        assert_eq!(next, Duration::from_millis(16));
        let (arriving, _) = toast_motion(0.06, travel);
        assert!(arriving > 0.3 && arriving < 1.0);
        // Resting, it sleeps until it has to leave.
        let (resting, next) = toast_motion(1.0, travel);
        assert_eq!(resting, 1.0);
        assert!(next > Duration::from_secs(2));
        let (leaving, next) = toast_motion(TOAST_SECONDS - 0.06, travel);
        assert!((leaving - arriving).abs() < 1e-4, "it leaves along the path it came by");
        assert_eq!(next, Duration::from_millis(16));
        // With the motion off it simply appears and goes.
        assert_eq!(toast_motion(0.0, 0.0).0, 1.0);
    }

    #[test]
    fn sidebar_target_follows_pin_and_pointer() {
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(1200.0, 800.0));
        // Pinning always wins.
        assert_eq!(sidebar_target(true, true, 0.0, None, screen), 1.0);
        assert_eq!(sidebar_target(true, false, 0.0, None, screen), 1.0);
        // Classic mode never reveals on hover.
        assert_eq!(
            sidebar_target(false, false, 0.0, Some(egui::pos2(2.0, 400.0)), screen),
            0.0
        );
        // Hover mode: the whole hot zone reveals, just past it does not.
        for x in [0.0, 8.0, 20.0, SIDEBAR_HOT_ZONE] {
            assert_eq!(
                sidebar_target(false, true, 0.0, Some(egui::pos2(x, 400.0)), screen),
                1.0,
                "x = {x} should arm the drawer"
            );
        }
        assert_eq!(
            sidebar_target(
                false,
                true,
                0.0,
                Some(egui::pos2(SIDEBAR_HOT_ZONE + 1.0, 400.0)),
                screen
            ),
            0.0
        );
        assert_eq!(
            sidebar_target(false, true, 0.0, Some(egui::pos2(200.0, 400.0)), screen),
            0.0
        );
        assert_eq!(
            sidebar_target(false, true, 0.0, Some(egui::pos2(600.0, 400.0)), screen),
            0.0
        );
        // Hovering the open panel keeps it open, but only once it is out.
        let panel = egui::pos2(120.0, 400.0);
        assert_eq!(sidebar_target(false, true, 0.8, Some(panel), screen), 1.0);
        // Once open, the whole column keeps it open.
        assert_eq!(sidebar_target(false, true, 0.1, Some(panel), screen), 1.0);
        // Closed: hovering the content area does nothing.
        assert_eq!(sidebar_target(false, true, 0.0, Some(panel), screen), 0.0);
    }

    #[test]
    fn top_bar_target_is_pinned_or_follows_the_pointer() {
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(1200.0, 800.0));
        let page = Some(egui::pos2(600.0, 400.0));
        // Pinned is always shown, wherever the pointer is or is not.
        assert_eq!(top_bar_target(true, 0.0, None, screen, false), 1.0);
        assert_eq!(top_bar_target(true, 1.0, page, screen, false), 1.0);
        // Hidden: the top 16 points reopen it, anything lower does not.
        assert_eq!(top_bar_target(false, 0.0, Some(egui::pos2(600.0, 4.0)), screen, false), 1.0);
        assert_eq!(top_bar_target(false, 0.0, Some(egui::pos2(600.0, 16.0)), screen, false), 1.0);
        assert_eq!(top_bar_target(false, 0.0, Some(egui::pos2(600.0, 40.0)), screen, false), 0.0);
        // Shown: the whole 56-point bar plus 14 points of slack keep it open.
        assert_eq!(top_bar_target(false, 1.0, Some(egui::pos2(600.0, 40.0)), screen, false), 1.0);
        assert_eq!(top_bar_target(false, 0.3, Some(egui::pos2(600.0, 70.0)), screen, false), 1.0);
        assert_eq!(top_bar_target(false, 1.0, Some(egui::pos2(600.0, 71.0)), screen, false), 0.0);
        // Over the page, or out of the window, it hides.
        assert_eq!(top_bar_target(false, 1.0, page, screen, false), 0.0);
        assert_eq!(top_bar_target(false, 1.0, None, screen, false), 0.0);
        // Typing in the search field or an open dropdown keeps it shown.
        assert_eq!(top_bar_target(false, 1.0, page, screen, true), 1.0);
        assert_eq!(top_bar_target(false, 0.0, None, screen, true), 1.0);
        // No pointer (window unfocused) settles hidden.
        assert_eq!(sidebar_target(false, true, 0.8, None, screen), 0.0);
    }

    #[test]
    fn the_next_page_waits_until_the_end_is_near() {
        // Content far below the viewport: nothing to do yet.
        assert!(!wants_more_page(1000.0, 4000.0, false, true));
        // Within two card rows of the end.
        assert!(wants_more_page(1000.0, 1500.0, false, true));
        // Never while a page is in flight, or when YouTube gave no token for
        // another one.
        assert!(!wants_more_page(1000.0, 1100.0, true, true));
        assert!(!wants_more_page(1000.0, 1100.0, false, false));
    }

    fn comment(id: &str) -> Comment {
        Comment {
            id: id.into(),
            author: "@someone".into(),
            text: "A comment".into(),
            likes: String::new(),
            published: "1 day ago".into(),
            replies: None,
            reply_count: String::new(),
        }
    }

    fn comment_page(ids: &[&str], next: Option<&str>) -> Result<Page<Comment>, String> {
        Ok(Page { items: ids.iter().map(|id| comment(id)).collect(), next: next.map(str::to_owned) })
    }

    fn comment_ids(list: &CommentList) -> Vec<&str> {
        list.items.iter().map(|comment| comment.id.as_str()).collect()
    }

    #[test]
    fn a_comment_list_grows_a_page_at_a_time() {
        let mut list = CommentList::starting("first".into());
        assert_eq!(list.ask().as_deref(), Some("first"));
        // While that page is on its way, asking again sends nothing.
        assert!(list.loading);
        assert_eq!(list.ask(), None);

        list.receive("first", comment_page(&["a", "b"], Some("second")));
        assert_eq!(comment_ids(&list), ["a", "b"]);
        assert!(!list.loading);
        assert_eq!(list.ask().as_deref(), Some("second"));
        list.receive("second", comment_page(&["c"], None));
        assert_eq!(comment_ids(&list), ["a", "b", "c"]);

        // The last page leaves nothing to ask for: no "Load more".
        assert_eq!(list.next, None);
        assert_eq!(list.ask(), None);
        assert!(!list.loading);
    }

    /// A video opened twice in a row asks for its first comments twice.
    #[test]
    fn a_comment_list_drops_an_answer_it_is_not_waiting_for() {
        let mut list = CommentList::starting("first".into());
        list.ask();
        list.receive("first", comment_page(&["a", "b"], Some("second")));
        // The user asks for more, and the other first page arrives instead.
        list.ask();
        list.receive("first", comment_page(&["a", "b"], Some("second")));
        assert_eq!(comment_ids(&list), ["a", "b"]);
        assert!(list.loading);
        list.receive("second", comment_page(&["c"], None));
        assert_eq!(comment_ids(&list), ["a", "b", "c"]);

        // Nothing was asked for, so nothing is taken.
        list.receive("second", comment_page(&["c"], None));
        assert_eq!(comment_ids(&list), ["a", "b", "c"]);
    }

    #[test]
    fn a_comment_page_that_failed_can_be_asked_for_again() {
        let mut list = CommentList::starting("first".into());
        list.ask();
        list.receive("first", comment_page(&["a"], Some("second")));
        list.ask();
        list.receive("second", Err("Could not connect to YouTube".into()));
        // What was loaded stays, with the reason and the same token.
        assert_eq!(comment_ids(&list), ["a"]);
        assert_eq!(list.failed.as_deref(), Some("Could not connect to YouTube"));
        assert!(!list.loading);

        assert_eq!(list.ask().as_deref(), Some("second"));
        assert_eq!(list.failed, None);
        list.receive("second", comment_page(&["b"], None));
        assert_eq!(comment_ids(&list), ["a", "b"]);
    }

    /// A search has one page that grows, so its scroll position belongs to
    /// the query and nothing else.
    #[test]
    fn a_search_keeps_one_scroll_position_per_query() {
        assert_eq!(Route::Search("rust egui".into()).scroll_key(), "search:rust egui");
        assert_eq!(Route::Search("rust egui".into()).nav_key(), "search");
        assert!(Route::Search("rust".into()) != Route::Search("rust egui".into()));
    }

    fn feed_tab(id: &str, name: &str) -> db::FeedTab {
        db::FeedTab { tab_id: id.into(), name: name.into(), ..Default::default() }
    }

    #[test]
    fn the_start_route_opens_the_subscriptions_page_on_the_tab_it_names() {
        assert!(start_route("feed") == Some(Route::Subscriptions));
        assert!(start_route("feed-edit") == Some(Route::Subscriptions));
        assert!(start_route("feed:Tech") == Some(Route::Subscriptions));
        assert!(start_route(" feed:2 ") == Some(Route::Subscriptions));
        assert!(start_route("feed:").is_none());
        assert_eq!(start_feed_tab("feed:Tech"), Some("Tech"));
        assert_eq!(start_feed_tab(" feed: Car care "), Some("Car care"));
        assert_eq!(start_feed_tab("feed"), None);
        assert_eq!(start_feed_tab("feed:  "), None);
        assert_eq!(start_feed_tab("settings:ai"), None);

        let tabs = [feed_tab("a", "Tech"), feed_tab("b", "Music"), feed_tab("c", "1984")];
        let found = |spec: &str| find_feed_tab(&tabs, spec).map(|tab| tab.tab_id.as_str());
        assert_eq!(found("music"), Some("b"));
        assert_eq!(found("1"), Some("a"));
        assert_eq!(found("2"), Some("b"));
        // A name wins over a place.
        assert_eq!(found("1984"), Some("c"));
        assert_eq!(found("0"), None);
        assert_eq!(found("4"), None);
        assert_eq!(found("News"), None);
    }

    #[test]
    fn the_remembered_tab_falls_back_to_all_once_it_is_gone() {
        let tabs = [feed_tab("a", "Tech"), feed_tab("b", "Music")];
        assert_eq!(remembered_feed_tab(Some("b"), &tabs).as_deref(), Some("b"));
        assert_eq!(remembered_feed_tab(Some("deleted"), &tabs), None);
        assert_eq!(remembered_feed_tab(Some(""), &tabs), None);
        assert_eq!(remembered_feed_tab(None, &tabs), None);
        assert_eq!(remembered_feed_tab(Some("a"), &[]), None);

        // Through the database: the setting outlives a tab deleted since.
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        let tab = db::create_feed_tab(&conn, "Tech").expect("tab");
        db::set_setting(&conn, FEED_TAB_KEY, &tab.tab_id).expect("remembered");
        let stored = db::get_setting(&conn, FEED_TAB_KEY);
        assert_eq!(remembered_feed_tab(stored.as_deref(), &db::list_feed_tabs(&conn)), Some(tab.tab_id.clone()));
        db::delete_feed_tab(&conn, &tab.tab_id).expect("deleted");
        assert_eq!(remembered_feed_tab(stored.as_deref(), &db::list_feed_tabs(&conn)), None);
        // And it stays on this device.
        assert!(!db::SYNCED_SETTINGS.contains(&FEED_TAB_KEY));
    }

    #[test]
    fn the_tab_picker_lists_subscriptions_then_tab_only_channels_and_filters_by_name() {
        let sub = |id: &str, name: &str| Subscription { channel_id: id.into(), channel_name: name.into(), ..Default::default() };
        let member = |id: &str, name: &str| db::FeedTabChannel {
            tab_id: "t".into(),
            channel_id: id.into(),
            channel_name: name.into(),
            ..Default::default()
        };
        let subs = [sub("UC1", "Alpha Cars"), sub("UC2", "Beta Music")];
        let members = [member("UC2", "Beta Music"), member("UC9", "Zeta Detail"), member("UC8", "")];
        let rows = picker_rows(&subs, &members);
        let summary: Vec<(&str, bool, bool)> =
            rows.iter().map(|row| (row.name.as_str(), row.subscribed, row.inside)).collect();
        assert_eq!(
            summary,
            [
                ("Alpha Cars", true, false),
                ("Beta Music", true, true),
                // A channel without a name is listed by its id.
                ("UC8", false, true),
                ("Zeta Detail", false, true),
            ]
        );
        assert_eq!(filter_picker(&rows, ""), [0, 1, 2, 3]);
        assert_eq!(filter_picker(&rows, " CAR"), [0]);
        assert_eq!(filter_picker(&rows, "detail"), [3]);
        assert!(filter_picker(&rows, "nothing").is_empty());
    }

    #[test]
    fn the_start_route_opens_the_page_it_names() {
        let channel = "UCuAXFkgsw1L7xaCfnd5JJOw";
        let playlist = "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI";
        let video = "dQw4w9WgXcQ";
        assert!(start_route(&format!("channel:{channel}")) == Some(Route::Channel(channel.into())));
        assert!(start_route(&format!("channel-podcasts:{channel}")) == Some(Route::Channel(channel.into())));
        assert!(start_route("channel-podcasts:nope").is_none());
        assert!(start_route(&format!("playlist:{playlist}")) == Some(Route::RemotePlaylist(playlist.into())));
        assert!(start_route(&format!("video:{video}")) == Some(Route::Watch(video.into())));
        assert!(start_route(&format!("podcast:{playlist}")) == Some(Route::Podcast(playlist.into())));
        assert!(start_route("podcast:not/an/id").is_none());
        assert!(start_route("podcasts") == Some(Route::Podcasts));
        assert!(start_route("podcasts:following") == Some(Route::Podcasts));
        assert!(start_route(" podcasts:search ") == Some(Route::Podcasts));
        assert!(start_route("podcasts:elsewhere").is_none());
        assert!(start_route("settings") == Some(Route::Settings));
        assert!(start_route("history") == Some(Route::History));
        assert!(start_route("downloads") == Some(Route::Downloads));
        assert!(start_route("saved") == Some(Route::Saved));
        assert!(start_route("playlists") == Some(Route::Playlists));
        assert!(start_route("stats") == Some(Route::Stats));
        assert!(start_route(" settings ") == Some(Route::Settings));
        assert!(start_route("signin") == Some(Route::SignIn));
        assert!(start_route("signin:x").is_none());
        assert!(start_route("notes") == Some(Route::Notes));
        assert!(start_route(&format!("notes:{video}")) == Some(Route::Notes));
        assert!(start_route("notes:not-an-id").is_none());
        for tab in ["playback", "interface", "account", "library", "ai"] {
            assert!(start_route(&format!("settings:{tab}")) == Some(Route::Settings), "{tab}");
        }
    }

    #[test]
    fn the_start_route_opens_the_podcast_tab_it_names() {
        assert_eq!(start_podcast_tab("podcasts"), Some(PodcastTab::Episodes));
        assert_eq!(start_podcast_tab("podcasts:following"), Some(PodcastTab::Following));
        assert_eq!(start_podcast_tab(" podcasts:search "), Some(PodcastTab::Search));
        for value in ["podcasts:", "podcasts:new", "podcast:PLx", "feed", ""] {
            assert_eq!(start_podcast_tab(value), None, "{value:?}");
        }
        // Each tab of the row is one a start route can name.
        assert_eq!(PodcastTab::ALL.map(PodcastTab::label), ["New episodes", "Following", "Search"]);
    }

    #[test]
    fn the_start_route_opens_the_notes_of_the_video_it_names() {
        assert_eq!(start_notes_video("notes:dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(start_notes_video(" notes:dQw4w9WgXcQ ").as_deref(), Some("dQw4w9WgXcQ"));
        for value in ["notes", "notes:", "notes:short", "video:dQw4w9WgXcQ"] {
            assert_eq!(start_notes_video(value), None, "{value:?}");
        }
    }

    #[test]
    fn the_start_route_opens_the_settings_tab_it_names() {
        assert_eq!(start_settings_tab("settings:playback"), Some(SettingsTab::Playback));
        assert_eq!(start_settings_tab("settings:interface"), Some(SettingsTab::Interface));
        assert_eq!(start_settings_tab("settings:account"), Some(SettingsTab::Account));
        assert_eq!(start_settings_tab("settings:library"), Some(SettingsTab::Library));
        assert_eq!(start_settings_tab(" settings:ai "), Some(SettingsTab::Ai));
        assert_eq!(start_settings_tab("settings:views"), Some(SettingsTab::Views));
        // Plain "settings" keeps the remembered tab.
        assert_eq!(start_settings_tab("settings"), None);
        for value in ["settings:extra", "settings:", "settings:AI", "video:ai", "history"] {
            assert_eq!(start_settings_tab(value), None, "{value:?}");
        }
    }

    #[test]
    fn every_settings_tab_id_round_trips() {
        for tab in SettingsTab::ALL {
            assert_eq!(SettingsTab::from_id(tab.id()), Some(tab));
        }
        assert_eq!(SettingsTab::from_id("extra"), None);
        assert_eq!(SettingsTab::from_id(""), None);
    }

    #[test]
    fn a_link_into_settings_opens_the_tab_it_is_about() {
        assert_eq!(SettingsLink::AiSummaries.tab(), SettingsTab::Ai);
        assert_eq!(SettingsLink::Account.tab(), SettingsTab::Account);
        assert_eq!(SettingsLink::Sync.tab(), SettingsTab::Library);
        assert_eq!(SettingsLink::Update.tab(), SettingsTab::Library);
    }

    #[test]
    fn only_tabs_with_draft_settings_show_the_save_action() {
        assert!(SettingsTab::Playback.shows_save());
        assert!(SettingsTab::Interface.shows_save());
        assert!(SettingsTab::Library.shows_save());
        assert!(SettingsTab::Ai.shows_save());
        assert!(!SettingsTab::Account.shows_save());
        assert!(!SettingsTab::Views.shows_save());
    }

    #[test]
    fn the_views_tab_follows_interface_and_is_a_start_route() {
        assert_eq!(SettingsTab::from_id("views"), Some(SettingsTab::Views));
        assert_eq!(SettingsTab::Views.label(), "Views");
        let after_interface = SettingsTab::ALL
            .iter()
            .position(|tab| *tab == SettingsTab::Interface)
            .map(|index| SettingsTab::ALL[index + 1]);
        assert_eq!(after_interface, Some(SettingsTab::Views));
        assert!(start_route("settings:views") == Some(Route::Settings));
    }

    #[test]
    fn every_view_switch_starts_on_under_its_own_synced_key() {
        let expected = [
            (ViewSwitch::UpNext, "view_watch_up_next"),
            (ViewSwitch::Description, "view_watch_description"),
            (ViewSwitch::Comments, "view_watch_comments"),
            (ViewSwitch::SearchTitles, "view_search_titles"),
        ];
        assert_eq!(ViewSwitch::ALL.len(), expected.len());
        let prefs = ViewPrefs::default();
        for (switch, key) in expected {
            assert_eq!(switch.key(), key);
            assert!(switch.default_on(), "{key}");
            assert!(prefs.shows(switch), "{key}");
            assert!(db::SYNCED_SETTINGS.contains(&key), "{key} is not synced");
        }
        // Every switch is on exactly one card of the tab.
        for switch in ViewSwitch::ALL {
            let cards = VIEW_CARDS.iter().filter(|card| card.switches.contains(&switch)).count();
            assert_eq!(cards, 1, "{switch:?}");
        }
    }

    #[test]
    fn view_switches_read_off_only_from_a_stored_zero() {
        let library = memory_library();
        let conn = library.lock().unwrap();
        assert_eq!(ViewPrefs::read(&conn), ViewPrefs::default());
        db::set_setting(&conn, "view_watch_comments", "0").unwrap();
        db::set_setting(&conn, "view_watch_up_next", "1").unwrap();
        db::set_setting(&conn, "view_search_titles", " 0 ").unwrap();
        let prefs = ViewPrefs::read(&conn);
        assert!(!prefs.shows(ViewSwitch::Comments));
        assert!(!prefs.shows(ViewSwitch::SearchTitles));
        assert!(prefs.shows(ViewSwitch::UpNext));
        assert!(prefs.shows(ViewSwitch::Description));
    }

    #[test]
    fn comments_are_requested_only_while_they_are_shown() {
        let fresh = CommentList::starting("first".to_string());
        assert!(first_comments_due(true, Some(&fresh)));
        assert!(!first_comments_due(false, Some(&fresh)));
        // Turned off with no request made, the list still holds its first
        // token, so turning comments on asks then.
        let mut list = CommentList::starting("first".to_string());
        assert!(!first_comments_due(false, Some(&list)));
        assert_eq!(list.ask().as_deref(), Some("first"));
        // Asked once: not asked again while it is on its way.
        assert!(!first_comments_due(true, Some(&list)));
        // A video with comments turned off by its uploader has no list.
        assert!(!first_comments_due(true, None));
        let failed = CommentList { failed: Some("offline".to_string()), ..CommentList::starting("first".to_string()) };
        assert!(!first_comments_due(true, Some(&failed)));
    }

    #[test]
    fn only_search_cards_lose_their_titles() {
        let mut prefs = ViewPrefs::default();
        assert!(prefs.grid_titles(Grid::Search));
        assert!(prefs.grid_titles(Grid::Other));
        prefs.set(ViewSwitch::SearchTitles, false);
        assert!(!prefs.grid_titles(Grid::Search));
        assert!(prefs.grid_titles(Grid::Other));
        // The watch page switches do not touch any grid.
        let mut watch_off = ViewPrefs::default();
        watch_off.set(ViewSwitch::UpNext, false);
        watch_off.set(ViewSwitch::Description, false);
        watch_off.set(ViewSwitch::Comments, false);
        assert!(watch_off.grid_titles(Grid::Search));
    }

    #[test]
    fn the_saved_ids_follow_every_save_and_removal() {
        let library = memory_library();
        let conn = library.lock().unwrap();
        let card = App::stored_card("savedvideo1", "A video", "UC0000000000000000000001", "A channel", 300);
        let mut ids = HashSet::new();
        assert_eq!(store_saved(&conn, &mut ids, &card, true), Ok(true));
        assert!(ids.contains("savedvideo1"));
        assert!(db::is_saved(&conn, "savedvideo1"));
        assert_eq!(db::saved_ids(&conn).unwrap(), vec!["savedvideo1".to_string()]);
        // Saving twice keeps one entry.
        assert_eq!(store_saved(&conn, &mut ids, &card, true), Ok(true));
        assert_eq!(ids.len(), 1);
        assert_eq!(store_saved(&conn, &mut ids, &card, false), Ok(false));
        assert!(ids.is_empty());
        assert!(!db::is_saved(&conn, "savedvideo1"));
        assert!(db::saved_ids(&conn).unwrap().is_empty());
        // The set read back after a restart matches the one kept in step.
        assert_eq!(store_saved(&conn, &mut ids, &card, true), Ok(true));
        let reread: HashSet<String> = db::saved_ids(&conn).unwrap().into_iter().collect();
        assert_eq!(reread, ids);
    }

    #[test]
    fn the_save_button_sits_inside_the_thumbnail_corner() {
        let thumb = Rect::from_min_size(egui::pos2(10.0, 20.0), Vec2::new(232.0, 130.0));
        let button = save_corner(thumb, 28.0);
        assert!(thumb.contains_rect(button));
        assert!(button.right() < thumb.right() && button.top() > thumb.top());
        // Clear of the length badge in the bottom-right corner.
        assert!(button.bottom() < thumb.center().y);
    }

    #[test]
    fn a_running_download_shows_percent_speed_and_time_left() {
        let progress = |percent, speed: &str, eta: &str| downloads::Progress {
            percent,
            speed: speed.into(),
            eta: eta.into(),
        };
        assert_eq!(
            progress_line(Some(&progress(42.3, "1.2MiB/s", "00:31"))),
            "42.3% · 1.2MiB/s · 00:31 left"
        );
        // What yt-dlp does not know yet is left out, not shown as "NA".
        assert_eq!(progress_line(Some(&progress(100.0, "388.57KiB/s", ""))), "100.0% · 388.57KiB/s");
        assert_eq!(progress_line(Some(&progress(3.0, "", ""))), "3.0%");
        assert_eq!(progress_line(None), "Starting…");
    }

    #[test]
    fn the_start_route_ignores_what_it_does_not_know() {
        for value in [
            "",
            "trending",
            "channel:",
            "channel:not-a-channel",
            "video:../../../ab",
            "playlist:has space",
            "settings:extra",
            "search:cats",
        ] {
            assert!(start_route(value).is_none(), "{value:?}");
        }
    }

    #[test]
    fn only_youtubes_own_image_hosts_count_as_an_avatar() {
        for url in [
            "https://yt3.ggpht.com/abc=s176-c-k-c0x00ffffff-no-rj",
            "https://yt3.googleusercontent.com/abc=s160",
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg",
            "https://lh3.googleusercontent.com/a/abc",
        ] {
            assert!(is_youtube_image(url), "{url}");
        }
        for url in [
            "",
            // Image hosts that are not YouTube's own.
            "https://proxy.example.org/abc=s176?host=yt3.ggpht.com",
            "https://instance.example/ggpht/abc=s176",
            // The name of a YouTube host inside another host's name.
            "https://yt3.ggpht.com.example.org/abc",
            "https://notggpht.com/abc",
            "https://ggpht.com.evil.example/abc",
            "https://yt3.ggpht.com@evil.example/abc",
            "//yt3.ggpht.com/abc",
            "not a url",
        ] {
            assert!(!is_youtube_image(url), "{url}");
        }
    }

    /// The watch page does not say how long a video is, so a video opened
    /// without a card is stored with the length the player found.
    #[test]
    fn history_keeps_the_duration_the_player_reports_when_the_card_has_none() {
        assert_eq!(watched_duration(0, 212.6), 212);
        assert_eq!(watched_duration(213, 212.6), 213);
        // Nothing known yet, or a live stream.
        assert_eq!(watched_duration(0, 0.0), 0);
    }

    /// A length of 0 means "not known": feed and library cards have none. It
    /// does not mean live, so such a video still resumes.
    #[test]
    fn a_video_of_unknown_length_resumes_and_a_live_stream_never_does() {
        assert_eq!(resume_point(false, 600, 0), 600.0);
        assert_eq!(resume_point(false, 600, 7200), 600.0);
        assert_eq!(resume_point(true, 600, 0), 0.0);
        assert_eq!(resume_point(true, 600, 7200), 0.0);
        // The first seconds and the last ones are not worth coming back to.
        assert_eq!(resume_point(false, 5, 7200), 0.0);
        assert_eq!(resume_point(false, 7195, 7200), 0.0);
    }

    #[test]
    fn a_live_stream_stores_no_position_and_no_length() {
        // mpv reports a position in a live stream, and sometimes a length.
        assert_eq!(watch_progress(true, 0, 5400.7, 30.0), (0, 0));
        assert_eq!(watch_progress(false, 0, 40.2, 600.9), (40, 600));
        assert_eq!(watch_progress(false, 213, 40.2, 212.6), (40, 213));
    }

    fn watch<'a>(video_id: &'a str, progress: (i64, i64), seconds: i64, new_view: bool) -> db::WatchUpdate<'a> {
        db::WatchUpdate {
            video_id,
            title: "A video",
            channel_id: "UC_test",
            channel_name: "A channel",
            duration: progress.1,
            position: progress.0,
            seconds,
            new_view,
        }
    }

    /// A card from the subscriptions feed or the library has length 0. Opening
    /// it must not tick it off in playlists, and it must come back where it
    /// was left.
    #[test]
    fn a_video_of_unknown_length_is_not_completed_at_once_and_keeps_its_place() {
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        // The start, as `record_view` writes it for a card that was never watched.
        let start = resume_point(false, db::history_position(&conn, "feed0000001"), 0) as i64;
        db::record_watch(&conn, &watch("feed0000001", (start, 0), 0, true)).unwrap();
        assert!(!db::completed_video_ids(&conn).contains("feed0000001"));
        // A flush a little later, with the length the player found.
        db::record_watch(&conn, &watch("feed0000001", watch_progress(false, 0, 40.2, 600.9), 15, false)).unwrap();
        assert!(!db::completed_video_ids(&conn).contains("feed0000001"));
        assert_eq!(db::history_position(&conn, "feed0000001"), 40);
        assert_eq!(resume_point(false, db::history_position(&conn, "feed0000001"), 0), 40.0);
    }

    /// Covers AE6: watching a live stream counts as watch time and leaves
    /// nothing to resume, nothing completed and nothing to continue.
    #[test]
    fn a_finished_video_of_unknown_length_starts_over() {
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        db::record_watch(&conn, &watch("feed0000002", (0, 0), 0, true)).unwrap();
        db::record_watch(&conn, &watch("feed0000002", (313, 313), 15, false)).unwrap();
        let resume = db::history_position(&conn, "feed0000002");
        assert_eq!(resume, 313);
        assert_eq!(db::history_duration(&conn, "feed0000002"), 313);
        assert_eq!(resume_point(false, resume, db::history_duration(&conn, "feed0000002")), 0.0);
        assert_eq!(db::history_duration(&conn, "never-watched"), 0);
    }

    #[test]
    fn live_playback_adds_watch_time_and_no_history_position() {
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        db::record_watch(&conn, &watch("live0000001", (0, 0), 0, true)).unwrap();
        for _ in 0..3 {
            db::record_watch(&conn, &watch("live0000001", watch_progress(true, 0, 5400.7, 30.0), 15, false)).unwrap();
        }
        assert_eq!(db::history_position(&conn, "live0000001"), 0);
        assert!(!db::completed_video_ids(&conn).contains("live0000001"));
        assert!(db::continue_watching(&conn, 12).is_empty());
        let stats = db::stats_overview(&conn);
        assert_eq!(stats.total_seconds, 45);
        assert_eq!(stats.total_videos, 1);
    }

    const MINUTE: i64 = 60_000;
    /// 2026-11-29, in milliseconds.
    const NOW: i64 = 1_795_990_000_000;

    fn feed_db() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        db::set_subscription(&conn, "UC1", "One", "", true).expect("subscribe");
        conn
    }

    fn uploaded(id: &str, published_unix: i64) -> VideoCard {
        VideoCard {
            id: id.into(),
            title: format!("Video {id}"),
            channel_id: "UC1".into(),
            channel_name: "One".into(),
            channel_avatar: String::new(),
            duration: 0,
            views: 10,
            published: String::new(),
            published_unix,
            thumbnail: String::new(),
            live: false,
        }
    }

    fn answered(source: FeedSource, videos: Vec<VideoCard>) -> Result<ChannelFeed, String> {
        Ok(ChannelFeed { videos, source, avatar: String::new() })
    }

    fn stamp(conn: &Connection, channel: &str) -> String {
        conn.query_row("SELECT result FROM feed_channels WHERE channel_id = ?1", [channel], |row| row.get(0))
            .expect("a stamp")
    }

    fn followed(conn: &Connection, id: &str, title: &str) {
        let podcast = db::Podcast { playlist_id: id.into(), title: title.into(), ..Default::default() };
        db::set_podcast_follow(conn, &podcast, true).expect("follow");
    }

    fn episodes(videos: Vec<VideoCard>, exact: bool) -> Result<PodcastFeed, String> {
        Ok(PodcastFeed { episodes: videos, exact })
    }

    fn podcast_stamp(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT result FROM podcast_fetches WHERE playlist_id = ?1", [id], |row| row.get(0))
            .expect("a stamp")
    }

    #[test]
    fn a_podcast_refresh_caches_episodes_newest_first_with_the_podcasts_name() {
        let conn = feed_db();
        followed(&conn, "PLa", "Alpha Show");
        followed(&conn, "PLb", "Beta Show");
        store_podcast_feed(&conn, "PLa", &episodes(vec![uploaded("a1", 300), uploaded("a2", 100)], true), NOW)
            .expect("stored");
        store_podcast_feed(&conn, "PLb", &episodes(vec![uploaded("b1", 200)], false), NOW).expect("stored");
        let cards: Vec<VideoCard> =
            db::list_podcast_feed(&conn, PODCAST_FEED_LIMIT).into_iter().map(episode_card).collect();
        let ids: Vec<&str> = cards.iter().map(|card| card.id.as_str()).collect();
        assert_eq!(ids, ["a1", "b1", "a2"]);
        // The podcast's name where the channel's would be, the channel kept.
        assert_eq!(cards[0].channel_name, "Alpha Show");
        assert_eq!(cards[1].channel_name, "Beta Show");
        assert_eq!(cards[0].channel_id, "UC1");
        assert_eq!(cards[0].thumbnail, "https://i.ytimg.com/vi/a1/mqdefault.jpg");
        assert_eq!(podcast_stamp(&conn, "PLa"), "ok");
        // Following a podcast left the subscriptions as they were.
        assert_eq!(db::list_subscriptions(&conn).len(), 1);
    }

    #[test]
    fn a_failed_podcast_refresh_keeps_its_cached_episodes() {
        let conn = feed_db();
        followed(&conn, "PLa", "Alpha Show");
        store_podcast_feed(&conn, "PLa", &episodes(vec![uploaded("a1", 300)], true), NOW).expect("stored");
        store_podcast_feed(&conn, "PLa", &Err("HTTP 500".into()), NOW + MINUTE).expect("stamped");
        let ids: Vec<String> =
            db::list_podcast_feed(&conn, PODCAST_FEED_LIMIT).into_iter().map(|episode| episode.video_id).collect();
        assert_eq!(ids, ["a1"]);
        assert_eq!(podcast_stamp(&conn, "PLa"), "HTTP 500");
        // It was still asked, so it waits half an hour like the others.
        assert!(db::stale_podcasts(&conn, NOW + MINUTE).is_empty());
        assert_eq!(db::stale_podcasts(&conn, NOW + 32 * MINUTE), ["PLa"]);
        // An answer with nothing in it is stamped as such and keeps them too.
        store_podcast_feed(&conn, "PLa", &episodes(Vec::new(), true), NOW + 40 * MINUTE).expect("stamped");
        assert_eq!(podcast_stamp(&conn, "PLa"), "empty");
        assert_eq!(db::list_podcast_feed(&conn, PODCAST_FEED_LIMIT).len(), 1);
    }

    #[test]
    fn the_two_feeds_share_one_pause_and_never_refresh_together() {
        let conn = feed_db();
        assert!(both_feeds_may_refresh(false, false, cooldown_until(&conn), NOW));
        // Either one running holds back the other.
        assert!(!both_feeds_may_refresh(true, false, cooldown_until(&conn), NOW));
        assert!(!both_feeds_may_refresh(false, true, cooldown_until(&conn), NOW));
        // A pause asked of either is the pause of both, for half an hour.
        start_cooldown(&conn, NOW).expect("stored");
        assert_eq!(cooldown_until(&conn), NOW + FEED_COOLDOWN_MS);
        assert!(!both_feeds_may_refresh(false, false, cooldown_until(&conn), NOW + 29 * MINUTE));
        assert!(both_feeds_may_refresh(false, false, cooldown_until(&conn), NOW + 30 * MINUTE));
        // The pause stays on this device.
        assert!(!db::SYNCED_SETTINGS.contains(&FEED_COOLDOWN_KEY));
    }

    #[test]
    fn a_podcast_refresh_note_reads_like_the_feeds() {
        assert_eq!(podcast_note(5, 0, false), None);
        assert_eq!(podcast_note(5, 1, false).as_deref(), Some("Could not refresh 1 podcast"));
        assert_eq!(podcast_note(5, 3, false).as_deref(), Some("Could not refresh 3 podcasts"));
        assert_eq!(podcast_note(2, 2, false).as_deref(), Some("Could not refresh the podcasts"));
        assert!(podcast_note(5, 0, true).is_some_and(|note| note.contains("pause")));
    }

    #[test]
    fn a_podcasts_episodes_are_newest_first_by_age_and_a_playlist_keeps_its_order() {
        let mut playlist = RemotePlaylist {
            videos: vec![uploaded("old", 100), uploaded("none", 0), uploaded("new", 300), uploaded("mid", 200)],
            ..Default::default()
        };
        newest_first_if_podcast(&mut playlist);
        let ids = |playlist: &RemotePlaylist| playlist.videos.iter().map(|video| video.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&playlist), ["old", "none", "new", "mid"]);
        playlist.podcast = Some(Default::default());
        newest_first_if_podcast(&mut playlist);
        assert_eq!(ids(&playlist), ["new", "mid", "old", "none"]);
    }

    #[test]
    fn a_cover_is_cut_from_the_middle_and_never_stretched() {
        let full = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        // A square cover in a square frame is whole.
        assert_eq!(cover_uv(240.0, 240.0, 1.0), full);
        // A 16:9 thumbnail in a square frame keeps its middle 9/16.
        let wide = cover_uv(1280.0, 720.0, 1.0);
        assert!((wide.width() - 0.5625).abs() < 1e-6 && (wide.center().x - 0.5).abs() < 1e-6);
        assert_eq!((wide.top(), wide.bottom()), (0.0, 1.0));
        // A tall picture keeps its middle rows.
        let tall = cover_uv(100.0, 200.0, 1.0);
        assert!((tall.height() - 0.5).abs() < 1e-6 && (tall.center().y - 0.5).abs() < 1e-6);
        // A picture of no size is drawn whole rather than divided by zero.
        assert_eq!(cover_uv(0.0, 0.0, 1.0), full);
    }

    #[test]
    fn a_podcasts_counts_and_description_read_well() {
        assert_eq!(episode_count_text(459), "459 episodes");
        assert_eq!(episode_count_text(1), "1 episode");
        assert_eq!(episode_count_text(0), "Podcast");
        assert_eq!(episode_count_text(1_200), "1.2K episodes");
        assert_eq!(short_description("  Short.  "), "Short.");
        let long = "word ".repeat(200);
        let short = short_description(&long);
        assert!(short.ends_with("word…") && short.chars().count() <= 401);
    }

    /// A refresh keeps eight feed requests in flight, two per channel, and
    /// three Videos tabs.
    #[test]
    fn a_refresh_keeps_eight_feed_requests_and_three_tabs_in_flight() {
        assert_eq!(FEED_RSS_CHANNELS * 2, 8);
        assert_eq!(FEED_TAB_CHANNELS, 3);
        assert_eq!(FEED_LIMIT, 200);
    }

    #[test]
    fn one_refresh_runs_at_a_time() {
        assert!(may_refresh(false, 0, NOW));
        assert!(!may_refresh(true, 0, NOW));
    }

    #[test]
    fn nothing_is_refreshed_for_half_an_hour_after_youtube_turned_one_away() {
        let until = NOW + FEED_COOLDOWN_MS;
        assert!(!may_refresh(false, until, NOW));
        assert!(!may_refresh(false, until, NOW + 29 * MINUTE));
        assert!(may_refresh(false, until, NOW + 30 * MINUTE));
        assert!(!may_refresh(true, until, NOW + 30 * MINUTE));
    }

    #[test]
    fn a_refresh_says_how_many_channels_it_could_not_read() {
        assert_eq!(feed_note(300, 0, false), None);
        assert_eq!(feed_note(300, 1, false).as_deref(), Some("Could not refresh 1 channel"));
        assert_eq!(feed_note(300, 7, false).as_deref(), Some("Could not refresh 7 channels"));
        // Offline: no channel answered.
        assert_eq!(feed_note(300, 300, false).as_deref(), Some("Could not refresh the feed"));
        assert_eq!(feed_note(1, 1, false).as_deref(), Some("Could not refresh the feed"));
        let paused = feed_note(300, 2, true).expect("a note");
        assert!(paused.contains("pause") && paused.contains("30 minutes"), "{paused}");
    }

    #[test]
    fn an_answered_channel_is_cached_and_not_asked_again_at_once() {
        let conn = feed_db();
        let feed = answered(FeedSource::Rss, vec![uploaded("v1", 1_795_000_000), uploaded("v2", 1_795_000_500)]);
        store_channel_feed(&conn, "UC1", &feed, NOW).expect("stored");

        let rows = db::list_feed(&conn, FEED_LIMIT);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].video_id, "v2");
        assert!(rows.iter().all(|row| row.published_exact));
        assert_eq!(stamp(&conn, "UC1"), "ok");
        assert!(db::stale_feed_channels(&conn, NOW + 10 * MINUTE).is_empty());
        assert_eq!(db::stale_feed_channels(&conn, NOW + 31 * MINUTE), ["UC1"]);
    }

    #[test]
    fn a_channel_that_failed_keeps_its_videos_and_records_why() {
        let conn = feed_db();
        store_channel_feed(&conn, "UC1", &answered(FeedSource::Rss, vec![uploaded("v1", 1_795_000_000)]), NOW)
            .expect("stored");
        let failed = Err("YouTube answered HTTP 503".to_string());
        store_channel_feed(&conn, "UC1", &failed, NOW + 40 * MINUTE).expect("stamped");

        let rows = db::list_feed(&conn, FEED_LIMIT);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].video_id, "v1");
        assert_eq!(stamp(&conn, "UC1"), "YouTube answered HTTP 503");
        // It was asked, so it waits half an hour like the others.
        assert!(db::stale_feed_channels(&conn, NOW + 50 * MINUTE).is_empty());
    }

    #[test]
    fn a_channel_with_nothing_to_show_is_stamped_empty() {
        let conn = feed_db();
        store_channel_feed(&conn, "UC1", &answered(FeedSource::Rss, Vec::new()), NOW).expect("stamped");
        assert_eq!(stamp(&conn, "UC1"), "empty");
        assert!(db::list_feed(&conn, FEED_LIMIT).is_empty());
        assert!(db::unfetched_feed_channels(&conn).is_empty());
    }

    #[test]
    fn the_videos_tab_does_not_blur_a_time_the_feed_knew() {
        let conn = feed_db();
        store_channel_feed(&conn, "UC1", &answered(FeedSource::Rss, vec![uploaded("v1", 1_795_000_000)]), NOW)
            .expect("stored");
        // "1 week ago", and the length a feed does not carry.
        let from_tab = VideoCard { duration: 213, views: 25, ..uploaded("v1", 1_794_950_000) };
        let also_new = uploaded("v2", 1_794_900_000);
        store_channel_feed(&conn, "UC1", &answered(FeedSource::VideosTab, vec![from_tab, also_new]), NOW)
            .expect("stored");

        let rows = db::list_feed(&conn, FEED_LIMIT);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].video_id, "v1");
        assert_eq!(rows[0].published, 1_795_000_000);
        assert!(rows[0].published_exact);
        assert_eq!(rows[0].duration, 213);
        assert_eq!(rows[0].views, 25);
        assert_eq!(rows[1].published, 1_794_900_000);
        assert!(!rows[1].published_exact);
    }

    #[test]
    fn a_cached_video_becomes_the_card_the_grid_draws() {
        let row = db::FeedVideo {
            video_id: "dQw4w9WgXcQ".into(),
            channel_id: "UC1".into(),
            title: "Never Gonna Give You Up".into(),
            channel_name: "One".into(),
            published: chrono::Utc::now().timestamp() - 3 * 86_400 - 60,
            published_exact: true,
            views: 1_600_000_000,
            duration: 213,
            live: false,
        };
        let published = row.published;
        let card = feed_card(row, "https://yt3.ggpht.com/a=s88");
        assert_eq!(card.id, "dQw4w9WgXcQ");
        assert_eq!(card.title, "Never Gonna Give You Up");
        assert_eq!(card.channel_id, "UC1");
        assert_eq!(card.channel_name, "One");
        assert_eq!(card.channel_avatar, "https://yt3.ggpht.com/a=s88");
        assert_eq!(card.thumbnail, "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg");
        assert_eq!(card.duration, 213);
        assert_eq!(card.views, 1_600_000_000);
        assert_eq!(card.published_unix, published);
        assert_eq!(card.published, "3d ago");
        assert!(!card.live);

        // A video whose upload time is unknown says nothing about its age.
        let undated = feed_card(db::FeedVideo::default(), "");
        assert_eq!(undated.published, "");
    }

    /// A watch page with nothing on it but the video's id and a description.
    fn watch_page(id: &str, description: &str) -> Watch {
        Watch {
            detail: VideoDetail {
                card: App::stored_card(id, "", "", "", 0),
                description: description.to_string(),
                likes: 0,
                related: Vec::new(),
            },
            chapters: Vec::new(),
            comments: CommentSection::Off,
            upcoming: false,
        }
    }

    #[test]
    fn a_watch_page_is_fetched_once_while_its_fetch_is_on_its_way() {
        let mut details = DetailCache::default();
        let now = Instant::now();
        assert!(details.claim("v1", now));
        assert!(!details.claim("v1", now + Duration::from_secs(1)));
        // Another video is not held up by it.
        assert!(details.claim("v2", now));
    }

    #[test]
    fn a_kept_watch_page_answers_for_five_minutes_and_is_fetched_again_after() {
        let mut details = DetailCache::default();
        let fetched = Instant::now();
        assert!(details.claim("v1", fetched));
        details.store("v1", watch_page("v1", "first"), fetched);

        // Hovering again inside five minutes starts nothing: the page is here.
        let inside = fetched + Duration::from_secs(299);
        assert_eq!(details.get("v1", inside).map(|watch| watch.detail.description.as_str()), Some("first"));
        assert!(!details.claim("v1", inside));

        // Past five minutes it is neither served nor in the way of a new fetch.
        let after = fetched + Duration::from_secs(301);
        assert!(details.get("v1", after).is_none());
        assert!(details.claim("v1", after));
        assert!(!details.claim("v1", after));
        details.store("v1", watch_page("v1", "second"), after);
        let later = after + Duration::from_secs(299);
        assert_eq!(details.get("v1", later).map(|watch| watch.detail.description.as_str()), Some("second"));
        assert_eq!(details.kept.len(), 1);
    }

    #[test]
    fn a_failed_watch_page_fetch_keeps_nothing_and_can_be_tried_again() {
        let mut details = DetailCache::default();
        let now = Instant::now();
        assert!(details.claim("v1", now));
        details.release("v1");
        assert!(details.get("v1", now).is_none());
        assert!(details.kept.is_empty());
        assert!(details.claim("v1", now));
    }

    #[test]
    fn the_kept_watch_pages_stop_at_thirty_two_and_the_oldest_goes_first() {
        let mut details = DetailCache::default();
        let start = Instant::now();
        // One a second, so all forty are younger than five minutes at the end.
        for index in 0..40u64 {
            let id = format!("v{index}");
            let now = start + Duration::from_secs(index);
            assert!(details.claim(&id, now));
            details.store(&id, watch_page(&id, ""), now);
            assert!(details.kept.len() <= 32);
        }
        let end = start + Duration::from_secs(40);
        assert_eq!(details.kept.len(), 32);
        assert!(details.in_flight.is_empty());
        for index in 0..8 {
            assert!(details.get(&format!("v{index}"), end).is_none(), "v{index} should have been dropped");
        }
        for index in 8..40 {
            let id = format!("v{index}");
            assert_eq!(details.get(&id, end).map(|watch| watch.detail.card.id.as_str()), Some(id.as_str()));
        }
        // Fetching one of the kept videos again takes no other video's place.
        details.store("v8", watch_page("v8", "again"), end);
        assert_eq!(details.kept.len(), 32);
        assert!(details.get("v9", end).is_some());
    }

    #[test]
    fn the_watch_page_of_a_stream_that_has_not_started_is_not_kept() {
        let mut details = DetailCache::default();
        let now = Instant::now();
        assert!(details.claim("v1", now));
        details.store("v1", Watch { upcoming: true, ..watch_page("v1", "") }, now);
        // It is asked about again on the next hover or open: it may have started.
        assert!(details.get("v1", now + Duration::from_secs(1)).is_none());
        assert!(details.claim("v1", now + Duration::from_secs(1)));

        // A kept page gives way when the next fetch says the same.
        let mut details = DetailCache::default();
        details.store("v2", watch_page("v2", ""), now);
        details.store("v2", Watch { upcoming: true, ..watch_page("v2", "") }, now + Duration::from_secs(301));
        assert!(details.kept.is_empty());
    }
}

fn skins_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("UNLISTD_SKINS_DIR") {
        return PathBuf::from(dir);
    }
    data_dir().join("skins")
}

fn data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Library/Application Support/UnlistD")
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("UnlistD")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".local/share/unlistd")
    }
}
