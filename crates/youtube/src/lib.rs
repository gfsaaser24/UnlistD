// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unlisted's direct YouTube client.
//!
//! Everything the app asks YouTube for metadata goes through this crate, and
//! the types it shows come from here. It has no GUI dependency, so it builds
//! and tests on Linux, where the app itself cannot.
//!
//! Every request is anonymous unless the user signed in, and then only the
//! calls for their own account carry the session: `client.rs` is the one
//! place that can attach it, and the pages below have no signed variant.
//!
//! The calls are methods of [`YouTube`], one file per page of the app:
//! `search.rs`, `watch.rs`, `channel.rs`, `playlist.rs`, `captions.rs`. A call
//! that returns a list returns one page of it and the token that loads the
//! next page, and has a `_more` twin that takes that token.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub mod account;
mod captions;
mod channel;
mod client;
mod feed;
pub mod parse;
mod playlist;
mod podcast;
mod search;
mod session;
pub mod takeout;
pub mod text;
mod watch;

/// What turns the cookies of a browser view into a sign-in: the app's own
/// sign-in view and `probe browser-sign-in` both hand the text to
/// [`YouTube::sign_in`], as `probe account` does with a file.
pub mod browser_sign_in {
    /// The `cookies` array of a DevTools `Storage.getCookies` answer, as the
    /// text of a Netscape cookie file with YouTube's cookies only.
    pub fn cookies_txt(devtools_cookies: &serde_json::Value) -> String {
        crate::session::netscape_from_devtools(devtools_cookies)
    }

    /// Whether `cookies_txt` passes the check [`crate::YouTube::sign_in`]
    /// makes before it asks YouTube anything: a YouTube sign-in is in it.
    pub fn is_sign_in(cookies_txt: &str) -> bool {
        crate::session::Session::from_netscape(cookies_txt).is_ok()
    }
}

pub use channel::ChannelPage;
pub use feed::{ChannelFeed, FeedError, FeedSource};
pub use playlist::PlaylistPage;
pub use podcast::{PODCAST_SEARCH_PAGES, PodcastFeed};
pub use search::SearchPage;
pub use watch::{Comment, CommentSection, Watch};

/// The handle the app keeps and clones into every request it spawns. A clone
/// shares the connection pool and the client version.
#[derive(Clone)]
pub struct YouTube {
    client: Arc<client::Client>,
    /// The signed-in user's session, shared by every clone. The pages of the
    /// app that anyone can see never ask for it.
    session: Arc<session::Session>,
}

/// A sign-in YouTube has confirmed and nothing has stored yet. Dropping it
/// leaves no trace: [`YouTube::adopt_sign_in`] is what makes it the session.
pub struct VerifiedSignIn {
    candidate: session::Session,
    bootstrap: session::Bootstrap,
}

impl YouTube {
    pub fn new() -> Self {
        Self { client: Arc::new(client::Client::new()), session: Arc::new(session::Session::new()) }
    }

    pub fn session_state(&self) -> SessionState {
        self.session.state()
    }

    /// Picks up the session an earlier launch stored in `folder`, without
    /// asking YouTube anything. With no stored session the state stays as it
    /// is.
    pub fn load_session(&self, folder: &Path) -> SessionState {
        let state = self.session.load(folder);
        if state != SessionState::Private {
            self.client.reset_visitor();
        }
        state
    }

    /// Signs in with the cookies of a browser that is signed in to YouTube,
    /// given as the text of a Netscape cookie file, and stores the session in
    /// `folder`. YouTube's home page is fetched once with them: it says
    /// whether they are a sign-in, and whose. Until that has succeeded nothing
    /// is stored and the state does not change.
    pub async fn sign_in(&self, cookies: &str, folder: &Path) -> Result<(), String> {
        let verified = self.verify_sign_in(cookies).await?;
        self.adopt_sign_in(verified, folder)
    }

    /// The asking half of [`YouTube::sign_in`]: YouTube's home page is fetched
    /// once with the cookies. Nothing is stored and the state does not change,
    /// so a caller whose user has cancelled in the meantime drops the answer.
    pub async fn verify_sign_in(&self, cookies: &str) -> Result<VerifiedSignIn, String> {
        let candidate = session::Session::from_netscape(cookies)?;
        let home = client::signed_get(&self.client, &candidate, "https://www.youtube.com/").await?;
        let bootstrap = session::parse_bootstrap(&home)?;
        Ok(VerifiedSignIn { candidate, bootstrap })
    }

    /// The storing half of [`YouTube::sign_in`]: `verified` becomes the
    /// session and is stored in `folder`.
    pub fn adopt_sign_in(&self, verified: VerifiedSignIn, folder: &Path) -> Result<(), String> {
        self.session.adopt(verified.candidate, verified.bootstrap, folder)?;
        self.client.reset_visitor();
        Ok(())
    }

    /// Back to Private. The cookies are dropped and the session folder is
    /// deleted with every file in it; an error means only that deleting
    /// failed.
    pub fn sign_out(&self) -> Result<(), String> {
        let deleted = self.session.sign_out();
        self.client.reset_visitor();
        deleted
    }

    /// Writes a copy of the signed-in session's cookies to `name` in `folder`
    /// for a helper program, readable by this user only, and returns where it
    /// is. The one caller is the stream lookup that asks as the user after
    /// YouTube refused the anonymous one; it deletes the copy when the helper
    /// has run. Nothing is written unless a session is signed in.
    pub fn write_session_cookies(&self, folder: &Path, name: &str) -> Result<PathBuf, String> {
        self.session.export(folder, name)
    }

    /// One InnerTube call as the signed-in user. The number beside the answer
    /// is for [`YouTube::session_ended`]. Only `account.rs` calls it.
    pub(crate) async fn signed_call(&self, endpoint: &str, body: Value) -> Result<(Value, u64), String> {
        client::signed_call(&self.client, &self.session, endpoint, body).await
    }

    /// A page fetched with the session's cookies. Only the addresses that
    /// report what was watched are allowed, and the home page.
    // The app makes no signed call yet; `account::probe` does.
    #[allow(dead_code)]
    pub(crate) async fn signed_get(&self, url: &str) -> Result<String, String> {
        client::signed_get(&self.client, &self.session, url).await
    }

    /// Whether `answer` to a signed call is the page YouTube shows someone who
    /// is not signed in, given how many `items` were read from it. If it is,
    /// the session that asked is Expired from here on.
    pub(crate) fn session_ended(&self, answer: &Value, items: usize, epoch: u64) -> bool {
        if !session::is_signed_out_page(answer, items) {
            return false;
        }
        if self.session.expire(epoch) {
            self.client.reset_visitor();
        }
        true
    }

    /// One anonymous InnerTube call: `endpoint` is the path after
    /// `youtubei/v1/` and `body` is the request without its `context`.
    pub(crate) async fn call(&self, endpoint: &str, body: Value) -> Result<Value, String> {
        client::call(&self.client, endpoint, body).await
    }

    /// The text of a page that is not an InnerTube call.
    pub(crate) async fn get(&self, url: &str) -> Result<String, String> {
        client::get(&self.client, url).await
    }

    /// What `player` answers the visionOS app about a video.
    pub(crate) async fn player(&self, video_id: &str) -> Result<Value, String> {
        client::player(&self.client, video_id).await
    }
}

impl Default for YouTube {
    fn default() -> Self {
        Self::new()
    }
}

/// Whose YouTube the app shows. It says which mode the app is in and holds
/// nothing of the session itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// No account: nothing the app sends says who is asking.
    Private,
    SignedIn,
    /// Signed in with a session YouTube no longer accepts. Requests go out as
    /// in `Private` until the user signs in again or signs out.
    Expired,
}

/// Video ids end up in URLs, command lines and folder names, and they reach the
/// app from the sync file and library imports as well as from YouTube.
pub fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(is_id_byte)
}

/// A channel id: `UC` and 22 more id characters.
pub fn is_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.bytes().all(is_id_byte)
}

/// A playlist id. Its length depends on the kind of list (`PL…`, `UU…`,
/// `OLAK5uy_…`, `RD…`, `WL`), so only the alphabet and a generous length are
/// checked.
pub fn is_playlist_id(id: &str) -> bool {
    (2..=64).contains(&id.len()) && id.bytes().all(is_id_byte)
}

fn is_id_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

// The serialized field names of these types are a stored format: `VideoCard`
// is the saved queue. A renamed or removed field empties that queue for good
// on the next write, so a new field must carry `#[serde(default)]`.

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoCard {
    pub id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub channel_avatar: String,
    /// Length in seconds; 0 for live or unknown.
    pub duration: i64,
    pub views: u64,
    pub published: String,
    /// Unix seconds, used for sorting feeds. 0 when unknown.
    pub published_unix: i64,
    pub thumbnail: String,
    pub live: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoDetail {
    #[serde(flatten)]
    pub card: VideoCard,
    pub description: String,
    pub likes: u64,
    pub related: Vec<VideoCard>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChannelCard {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub subscribers: u64,
    pub description: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SearchResults {
    pub videos: Vec<VideoCard>,
    pub channels: Vec<ChannelCard>,
    pub playlists: Vec<PlaylistCard>,
}

/// A playlist owned by someone else, found through search.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlaylistCard {
    pub id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub video_count: i64,
    pub thumbnail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RemotePlaylist {
    pub id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub thumbnail: String,
    pub videos: Vec<VideoCard>,
    /// What the page says when its owner marked the playlist as a podcast;
    /// `None` for an ordinary playlist.
    #[serde(default)]
    pub podcast: Option<PodcastInfo>,
}

/// A podcast found through search. On YouTube a podcast is a playlist its
/// owner marked as one, so `id` is a playlist id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PodcastCard {
    pub id: String,
    pub title: String,
    /// Empty when the result does not link the channel.
    pub channel_id: String,
    pub channel_name: String,
    /// Usually square, where a video's thumbnail is 16:9.
    pub cover: String,
    /// 0 when the result does not say.
    pub episode_count: i64,
}

/// A podcast is listed as a playlist is: the same entry, read the same way.
impl From<PlaylistCard> for PodcastCard {
    fn from(card: PlaylistCard) -> Self {
        Self {
            id: card.id,
            title: card.title,
            channel_id: card.channel_id,
            channel_name: card.channel_name,
            cover: card.thumbnail,
            episode_count: card.video_count,
        }
    }
}

/// What a podcast's own page says beyond what a playlist's says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PodcastInfo {
    /// Usually square; empty when the page has none.
    pub cover: String,
    pub description: String,
    /// 0 when the page does not say.
    pub episode_count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chapter {
    pub seconds: i64,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesPoint {
    pub prefix: String,
    pub number: u32,
}

#[derive(Clone, Debug, Default)]
pub struct CaptionTrack {
    pub label: String,
    pub language: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub banner: String,
    pub subscribers: u64,
    pub description: String,
    pub videos: Vec<VideoCard>,
    /// True when the channel's page has a Podcasts tab, which YouTube gives
    /// only to a channel that has podcasts.
    pub has_podcasts: bool,
}

/// One page of a list.
#[derive(Clone, Debug)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// The token that loads the next page; `None` on the last one.
    pub next: Option<String>,
}

/// The address the app has always stored on a card for its thumbnail.
pub fn thumbnail(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
}

/// A captured response from `tests/fixtures`. Each is a real anonymous
/// answer cut down to a few entries, without tracking tokens, menus, or
/// anything that named the machine it was captured on. `bootstrap.html` is the
/// exception: it is written by hand, with made-up ids.
#[cfg(test)]
pub(crate) fn fixture_text(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[cfg(test)]
pub(crate) fn fixture(name: &str) -> Value {
    serde_json::from_str(&fixture_text(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_well_formed_ids() {
        assert!(is_video_id("dQw4w9WgXcQ"));
        assert!(!is_video_id("..\\x"));
        assert!(!is_video_id(""));
        assert!(!is_video_id("dQw4w9WgXcQQ"));
        // Eleven characters, one of them outside the id alphabet.
        assert!(!is_video_id("dQw4w9WgXc/"));

        assert!(is_channel_id("UCuAXFkgsw1L7xaCfnd5JJOw"));
        assert!(!is_channel_id("UCuAXFkgsw1L7xaCfnd5JJO"));
        assert!(!is_channel_id("PLuAXFkgsw1L7xaCfnd5JJOw"));
        assert!(!is_channel_id("UC/../../../../../../etc"));
    }

    /// Playlist ids come in several lengths, one per kind of list.
    #[test]
    fn accepts_playlist_ids_of_every_form() {
        for id in [
            "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
            "PLCIkLZab-UIM",
            "UULFuAXFkgsw1L7xaCfnd5JJOw",
            "OLAK5uy_kFfTTO8Xb4nMCqyjPRWHcWGO2MIqyVkqg",
            "RDdQw4w9WgXcQ",
            "WL",
        ] {
            assert!(is_playlist_id(id), "{id}");
        }
        assert!(!is_playlist_id(""));
        assert!(!is_playlist_id("P"));
        assert!(!is_playlist_id("PL/../../etc"));
        assert!(!is_playlist_id("PLFgquLnL59alCl 2TQvOiD5Vgm1hCaGSI"));
        assert!(!is_playlist_id(&"P".repeat(65)));
    }

    /// The saved queue is `serde_json::to_string(&Vec<VideoCard>)` as version
    /// 0.3.15 writes it. Every entry has to survive the move of the type.
    #[test]
    fn reads_the_queue_the_app_saved() {
        let saved = r#"[
            {"id":"dQw4w9WgXcQ","title":"Rick Astley - Never Gonna Give You Up","channel_id":"UCuAXFkgsw1L7xaCfnd5JJOw","channel_name":"Rick Astley","channel_avatar":"https://yt3.ggpht.com/a=s88","duration":213,"views":1600000000,"published":"16 years ago","published_unix":1256428800,"thumbnail":"https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg","live":false},
            {"id":"jfKfPfyJRdk","title":"lofi hip hop radio","channel_id":"UCSJ4gkVC6NrvII8umztf0Ow","channel_name":"Lofi Girl","channel_avatar":"","duration":0,"views":0,"published":"","published_unix":0,"thumbnail":"","live":true}
        ]"#;
        let queue: Vec<VideoCard> = serde_json::from_str(saved).expect("the saved queue");
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].id, "dQw4w9WgXcQ");
        assert_eq!(queue[0].title, "Rick Astley - Never Gonna Give You Up");
        assert_eq!(queue[0].channel_id, "UCuAXFkgsw1L7xaCfnd5JJOw");
        assert_eq!(queue[0].channel_name, "Rick Astley");
        assert_eq!(queue[0].channel_avatar, "https://yt3.ggpht.com/a=s88");
        assert_eq!(queue[0].duration, 213);
        assert_eq!(queue[0].views, 1_600_000_000);
        assert_eq!(queue[0].published, "16 years ago");
        assert_eq!(queue[0].published_unix, 1_256_428_800);
        assert_eq!(queue[0].thumbnail, "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg");
        assert!(!queue[0].live);
        assert_eq!(queue[1].id, "jfKfPfyJRdk");
        assert!(queue[1].live);

        // And it is written back under the same names.
        let written = serde_json::to_value(&queue).expect("json");
        let again: Value = serde_json::from_str(saved).expect("json");
        assert_eq!(written, again);
    }

    /// The app clones the handle into every task it spawns.
    #[test]
    fn the_handle_can_be_cloned_into_tasks() {
        fn spawnable<T: Clone + Send + Sync + 'static>() {}
        spawnable::<YouTube>();
    }
}
