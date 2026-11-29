// SPDX-License-Identifier: AGPL-3.0-or-later
//! RustTube's direct YouTube client.
//!
//! Everything the app asks YouTube for metadata goes through this crate, and
//! the types it shows come from here. It has no GUI dependency, so it builds
//! and tests on Linux, where the app itself cannot.
//!
//! Every request here is anonymous: the transport in `client.rs` has no way to
//! attach a cookie or an `Authorization` header.
//!
//! The calls are methods of [`YouTube`], one file per page of the app:
//! `search.rs`, `watch.rs`, `channel.rs`, `playlist.rs`, `captions.rs`. A call
//! that returns a list returns one page of it and the token that loads the
//! next page, and has a `_more` twin that takes that token.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

mod captions;
mod channel;
mod client;
mod feed;
pub mod parse;
mod playlist;
mod search;
pub mod text;
mod watch;

pub use channel::ChannelPage;
pub use feed::{ChannelFeed, FeedError, FeedSource};
pub use playlist::PlaylistPage;
pub use search::SearchPage;
pub use watch::Watch;

/// The handle the app keeps and clones into every request it spawns. A clone
/// shares the connection pool and the client version.
#[derive(Clone)]
pub struct YouTube {
    client: Arc<client::Client>,
}

impl YouTube {
    pub fn new() -> Self {
        Self { client: Arc::new(client::Client::new()) }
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
}

/// One page of a list.
#[derive(Clone, Debug)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// The token that loads the next page; `None` on the last one.
    pub next: Option<String>,
}

/// The address the app has always stored on a card for its thumbnail.
pub(crate) fn thumbnail(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
}

/// A captured response from `tests/fixtures`. Each is a real anonymous
/// answer cut down to a few entries, without tracking tokens, menus, or
/// anything that named the machine it was captured on.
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
