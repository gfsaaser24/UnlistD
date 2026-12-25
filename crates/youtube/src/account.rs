// SPDX-License-Identifier: AGPL-3.0-or-later
//! The signed-in user's own pages and actions: the one module that asks
//! `client.rs` for a signed request.
//!
//! The app reads the account to import it into the local library: the
//! channels it follows, its playlists with Watch later and Liked videos, and
//! its watch history. These calls only read. Each follows the pages of its
//! list one after another, with a short pause, and returns plain data: no
//! signed answer leaves the crate. The probe's helpers sit behind the `probe`
//! feature, which the app never enables.

use crate::parse::{CHANGED, cards, continuation, find, holds_entries, text, unix_date, unix_now, videos, walk};
use crate::session;
use crate::{SessionState, VideoCard, YouTube, is_channel_id, is_playlist_id};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Duration;

/// The pause between two pages of a list, so that an import reads the account
/// at about the pace a person scrolling it would.
const PAGE_PAUSE: Duration = Duration::from_millis(400);

/// No list is followed past this many pages, whatever its tokens say: a token
/// that led back to an earlier page would otherwise never end.
const MAX_PAGES: usize = 200;

/// Why a read of the account gave nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountError {
    /// YouTube answered as it does someone signed out: the session is over.
    /// The session state is Expired from here on.
    Expired,
    /// YouTube asked for a pause (HTTP 429). Nothing more should be asked now.
    TooMany,
    /// Anything else, worded for the person reading it.
    Failed(String),
}

impl AccountError {
    /// The line the app shows.
    pub fn message(&self) -> String {
        match self {
            AccountError::Expired => "your YouTube sign-in has expired".to_string(),
            AccountError::TooMany => "YouTube asked UnlistD to slow down; try again later".to_string(),
            AccountError::Failed(why) => why.clone(),
        }
    }
}

/// A list read from the account, and whether a cap cut it short.
#[derive(Clone, Debug, PartialEq)]
pub struct Capped<T> {
    pub items: Vec<T>,
    /// The account holds more than the cap let through.
    pub cut: bool,
}

/// A channel the account follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountChannel {
    pub id: String,
    pub name: String,
    /// Empty when the page names none.
    pub avatar: String,
}

/// A playlist the account made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountPlaylist {
    pub id: String,
    pub title: String,
}

/// A video of the watch history.
#[derive(Clone, Debug)]
pub struct Watched {
    pub card: VideoCard,
    /// Midnight UTC, in unix seconds, of the day the history lists it under;
    /// `None` when the heading of that day could not be read. Every request
    /// asks for UTC, so "Today" is the current day in UTC.
    pub day: Option<i64>,
}

impl YouTube {
    /// Every channel the account is subscribed to, each once: the full list
    /// of channels (`FEchannels`) with all its pages, and the channels of the
    /// side menu (`guide`) that list did not name. The menu is read as well
    /// because YouTube has been seen to stop the full list short.
    pub async fn subscriptions(&self) -> Result<Vec<AccountChannel>, AccountError> {
        let mut channels: Vec<AccountChannel> = Vec::new();
        let mut seen = HashSet::new();
        let mut body = json!({ "browseId": "FEchannels" });
        for page in 0..MAX_PAGES {
            let (answer, epoch) = self.account_page(&body, page).await?;
            let found = account_channels(&answer);
            if self.ended(&answer, found.as_ref().map_or(0, Vec::len), page, epoch).await {
                return Err(AccountError::Expired);
            }
            let found = found?;
            for channel in found {
                if seen.insert(channel.id.clone()) {
                    channels.push(channel);
                }
            }
            match continuation(&answer) {
                Some(token) => body = json!({ "continuation": token }),
                None => break,
            }
        }
        // The menu is a second opinion; when it cannot be read, the full list
        // stands as it is.
        tokio::time::sleep(PAGE_PAUSE).await;
        if let Ok((answer, epoch)) = self.signed_call("guide", json!({})).await {
            let found = guide_channels(&answer);
            if self.session_ended(&answer, found.len() + channels.len(), epoch) {
                return Err(AccountError::Expired);
            }
            for channel in found {
                if seen.insert(channel.id.clone()) {
                    channels.push(channel);
                }
            }
        }
        Ok(channels)
    }

    /// The playlists the account made, from its list of playlists
    /// (`FEplaylist_aggregation`). Watch later and Liked videos are left out,
    /// as are playlists of other people that the account only saved.
    pub async fn playlists(&self) -> Result<Vec<AccountPlaylist>, AccountError> {
        let mut playlists: Vec<AccountPlaylist> = Vec::new();
        let mut seen = HashSet::new();
        let mut body = json!({ "browseId": "FEplaylist_aggregation" });
        for page in 0..MAX_PAGES {
            let (answer, epoch) = self.account_page(&body, page).await?;
            let found = own_playlists(&answer);
            if self.ended(&answer, found.as_ref().map_or(0, Vec::len), page, epoch).await {
                return Err(AccountError::Expired);
            }
            let found = found?;
            for playlist in found {
                if seen.insert(playlist.id.clone()) {
                    playlists.push(playlist);
                }
            }
            match continuation(&answer) {
                Some(token) => body = json!({ "continuation": token }),
                None => break,
            }
        }
        Ok(playlists)
    }

    /// The videos of one of the account's playlists, in its order, `cap` at
    /// most. `WL` is Watch later and `LL` Liked videos. A video that is
    /// deleted or private is left out.
    pub async fn playlist_videos(&self, id: &str, cap: usize) -> Result<Capped<VideoCard>, AccountError> {
        if !is_playlist_id(id) {
            return Err(AccountError::Failed("Invalid playlist id".to_string()));
        }
        let mut items: Vec<VideoCard> = Vec::new();
        let mut seen = HashSet::new();
        let mut body = json!({ "browseId": format!("VL{id}") });
        for page in 0..MAX_PAGES {
            let (answer, epoch) = self.account_page(&body, page).await?;
            let read = playlist_page(&answer, page == 0, unix_now());
            if self.ended(&answer, read.as_ref().map_or(0, |(found, _)| found.len()), page, epoch).await {
                return Err(AccountError::Expired);
            }
            let (found, next) = read?;
            for card in found {
                if items.len() == cap {
                    return Ok(Capped { items, cut: true });
                }
                if seen.insert(card.id.clone()) {
                    items.push(card);
                }
            }
            match next {
                Some(token) if items.len() < cap => body = json!({ "continuation": token }),
                Some(_) => return Ok(Capped { items, cut: true }),
                None => break,
            }
        }
        Ok(Capped { items, cut: false })
    }

    /// The most recent `cap` videos of the watch history, newest first, each
    /// once, with the day it was watched on where the page says.
    pub async fn history(&self, cap: usize) -> Result<Capped<Watched>, AccountError> {
        let mut items: Vec<Watched> = Vec::new();
        let mut seen = HashSet::new();
        let mut body = json!({ "browseId": "FEhistory" });
        let now = unix_now();
        for page in 0..MAX_PAGES {
            let (answer, epoch) = self.account_page(&body, page).await?;
            let found = history_page(&answer, now);
            if self.ended(&answer, found.as_ref().map_or(0, Vec::len), page, epoch).await {
                return Err(AccountError::Expired);
            }
            let found = found?;
            for watched in found {
                if items.len() == cap {
                    return Ok(Capped { items, cut: true });
                }
                if seen.insert(watched.card.id.clone()) {
                    items.push(watched);
                }
            }
            match continuation(&answer) {
                Some(token) if items.len() < cap => body = json!({ "continuation": token }),
                Some(_) => return Ok(Capped { items, cut: true }),
                None => break,
            }
        }
        Ok(Capped { items, cut: false })
    }

    /// One page of an account list: the first, or the one a token names after
    /// a pause. Signing it is left to `client.rs`; a session that is not
    /// signed in has nothing to sign with.
    async fn account_page(&self, body: &Value, page: usize) -> Result<(Value, u64), AccountError> {
        if self.session_state() == SessionState::Expired {
            return Err(AccountError::Expired);
        }
        if page > 0 {
            tokio::time::sleep(PAGE_PAUSE).await;
        }
        match self.signed_call("browse", body.clone()).await {
            Ok(answer) => Ok(answer),
            Err(why) if crate::client::http_status(&why) == Some(429) => Err(AccountError::TooMany),
            Err(_) if self.session_state() == SessionState::Expired => Err(AccountError::Expired),
            Err(why) => Err(AccountError::Failed(why)),
        }
    }

    /// Whether the page just read ends the session: the page of someone
    /// signed out, on a first page only, where a token could not have come
    /// from. A page that looks signed out on its own is not proof enough —
    /// YouTube has been seen to answer a live session with one, and ending
    /// the session on it stopped imports that should have run — so one more
    /// signed call decides before the session is ended.
    async fn ended(&self, answer: &Value, items: usize, page: usize, epoch: u64) -> bool {
        if page != 0 || !session::is_signed_out_page(answer, items) {
            return false;
        }
        // The side menu reads no private list and costs one call.
        let menu = self.signed_call("guide", json!({})).await;
        let menu = menu.as_ref().ok().map(|(answer, _)| answer);
        if !ends_session(menu) {
            return false;
        }
        self.session_ended(answer, items, epoch)
    }
}

/// Whether the answer to the call that decides a page which looks signed out
/// ends the session: `None` when the call could not be made, and an unasked
/// question is not an answer — nothing is ended on a call that failed. The
/// menu of a session that is still the user's own keeps the session; one that
/// looks signed out, like the page it decides, ends it.
fn ends_session(menu: Option<&Value>) -> bool {
    match menu {
        None => false,
        Some(menu) => session::is_signed_out_page(menu, 0),
    }
}

/// The channels of one page of the full list. Avatars come protocol-relative
/// (`//yt3…`) and are given a scheme.
fn account_channels(answer: &Value) -> Result<Vec<AccountChannel>, AccountError> {
    let mut channels = Vec::new();
    let mut unreadable = false;
    walk(answer, &mut |object| {
        let Some(renderer) = object.get("channelRenderer") else { return };
        let id = renderer["channelId"].as_str().filter(|id| is_channel_id(id));
        let name = text(&renderer["title"]).filter(|name| !name.is_empty());
        match (id, name) {
            (Some(id), Some(name)) => channels.push(AccountChannel {
                id: id.to_string(),
                name,
                avatar: image(&renderer["thumbnail"]["thumbnails"]),
            }),
            _ => unreadable = true,
        }
    });
    if channels.is_empty() && (unreadable || holds_entries(answer)) {
        return Err(AccountError::Failed(CHANGED.to_string()));
    }
    Ok(channels)
}

/// The channels of the side menu's Subscriptions section, the expanded part
/// ("Show more") included. The menu's other entries are pages, not channels.
fn guide_channels(answer: &Value) -> Vec<AccountChannel> {
    let mut channels = Vec::new();
    let Some(section) = find(answer, "guideSubscriptionsSectionRenderer") else { return channels };
    walk(section, &mut |object| {
        let Some(entry) = object.get("guideEntryRenderer") else { return };
        let id = entry["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str().filter(|id| is_channel_id(id));
        let name = text(&entry["formattedTitle"]).or_else(|| entry["accessibility"]["accessibilityData"]["label"]
            .as_str()
            .map(str::to_string));
        if let (Some(id), Some(name)) = (id, name.filter(|name| !name.is_empty())) {
            channels.push(AccountChannel {
                id: id.to_string(),
                name,
                avatar: image(&entry["thumbnail"]["thumbnails"]),
            });
        }
    });
    channels
}

/// The last (largest) image of a list, with a scheme.
fn image(images: &Value) -> String {
    let url = crate::parse::largest_image(images);
    if url.starts_with("//") { format!("https:{url}") } else { url }
}

/// The words a playlist of the account's own shows where another person's
/// playlist shows its owner.
const VISIBILITY: [&str; 3] = ["Private", "Public", "Unlisted"];

/// The playlists of one page of the list of playlists that the account made.
///
/// A playlist is a `lockupViewModel` of the playlist type. Its first line
/// below the title says, for one of the account's own, how visible it is
/// ("Private", "Public", "Unlisted"), and for one only saved, whose it is. One
/// that says neither cannot be told apart, and is kept.
fn own_playlists(answer: &Value) -> Result<Vec<AccountPlaylist>, AccountError> {
    let mut playlists = Vec::new();
    let mut understood = false;
    let mut unreadable = false;
    walk(answer, &mut |object| {
        if let Some(lockup) = object.get("lockupViewModel") {
            if lockup["contentType"] != "LOCKUP_CONTENT_TYPE_PLAYLIST" {
                understood = true;
                return;
            }
            let metadata = &lockup["metadata"]["lockupMetadataViewModel"];
            let id = lockup["contentId"].as_str().filter(|id| is_playlist_id(id));
            let title = metadata["title"]["content"].as_str().filter(|title| !title.is_empty());
            let (Some(id), Some(title)) = (id, title) else {
                unreadable = true;
                return;
            };
            understood = true;
            let first = metadata["metadata"]["contentMetadataViewModel"]["metadataRows"][0]["metadataParts"][0]["text"]
                ["content"]
                .as_str();
            let saved = first.is_some_and(|line| !VISIBILITY.iter().any(|word| line.starts_with(word)));
            if !saved && id != "WL" && id != "LL" {
                playlists.push(AccountPlaylist { id: id.to_string(), title: title.to_string() });
            }
        } else if let Some(grid) = object.get("gridPlaylistRenderer") {
            // The older layout names the owner of a playlist only when it is
            // someone else.
            let id = grid["playlistId"].as_str().filter(|id| is_playlist_id(id));
            let title = text(&grid["title"]).filter(|title| !title.is_empty());
            let (Some(id), Some(title)) = (id, title) else {
                unreadable = true;
                return;
            };
            understood = true;
            let owner = grid["shortBylineText"]["runs"][0]["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str();
            if owner.is_none() && id != "WL" && id != "LL" {
                playlists.push(AccountPlaylist { id: id.to_string(), title });
            }
        }
    });
    if !understood && (unreadable || holds_entries(answer)) {
        return Err(AccountError::Failed(CHANGED.to_string()));
    }
    Ok(playlists)
}

/// The videos of one page of a playlist and the token for the next. On the
/// first page the token is the one that ends the section of videos: the page
/// can hold another after it, and following that one returns nothing.
fn playlist_page(answer: &Value, first: bool, now: i64) -> Result<(Vec<VideoCard>, Option<String>), AccountError> {
    let found = cards(answer, now).map_err(AccountError::Failed)?;
    let available = found.into_iter().filter(|card| !is_unavailable(card)).collect();
    let next = if first { find(answer, "itemSectionRenderer").and_then(continuation) } else { continuation(answer) };
    Ok((available, next))
}

/// What a playlist shows in place of a video that was deleted or made
/// private: an entry with only this as its title.
fn is_unavailable(card: &VideoCard) -> bool {
    matches!(card.title.as_str(), "[Deleted video]" | "[Private video]")
}

/// The videos of one page of the watch history, each with the day its
/// section is headed with. A page groups its videos in one section per day.
fn history_page(answer: &Value, now: i64) -> Result<Vec<Watched>, AccountError> {
    let today = now.div_euclid(86_400);
    let mut found = Vec::new();
    let mut changed = false;
    walk(answer, &mut |object| {
        let Some(section) = object.get("itemSectionRenderer") else { return };
        let heading = find(&section["header"], "title").and_then(|title| text(title).or_else(|| {
            title["content"].as_str().map(str::to_string)
        }));
        let day = heading.as_deref().and_then(|heading| day_of_heading(heading, today));
        match videos(&section["contents"], now) {
            Ok(items) => {
                found.extend(items.into_iter().map(|item| Watched { card: item.card, day: day.map(|day| day * 86_400) }))
            }
            Err(_) => changed = true,
        }
    });
    if found.is_empty() && changed {
        return Err(AccountError::Failed(CHANGED.to_string()));
    }
    Ok(found)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The day a heading of the history names, in days since 1970-01-01, given
/// `today` in the same count: "Today", "Yesterday", a weekday of the past
/// week, "Nov 3" of the past year, or "Nov 3, 2024". `None` for anything
/// else.
pub fn day_of_heading(heading: &str, today: i64) -> Option<i64> {
    let heading = heading.trim();
    match heading {
        "Today" => return Some(today),
        "Yesterday" => return Some(today - 1),
        _ => {}
    }
    if let Some(weekday) = WEEKDAYS.iter().position(|name| *name == heading) {
        // 1970-01-01 was a Thursday. A weekday names one of the five days
        // before yesterday.
        return (2..=6).map(|back| today - back).find(|day| (day + 4).rem_euclid(7) == weekday as i64);
    }
    let (date, year) = match heading.split_once(',') {
        Some((date, year)) => (date, Some(year.trim().parse::<i64>().ok()?)),
        None => (heading, None),
    };
    let (month, day) = date.trim().split_once(' ')?;
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    let day: i64 = day.trim().parse().ok()?;
    match year {
        Some(year) => Some(unix_date(year, month, day)? / 86_400),
        None => {
            // A date without a year is of the past twelve months.
            let this_year = civil_year(today);
            let this = unix_date(this_year, month, day).map(|date| date / 86_400);
            match this {
                Some(this) if this <= today => Some(this),
                _ => Some(unix_date(this_year - 1, month, day)? / 86_400),
            }
        }
    }
}

/// The year, in UTC, of a day counted from 1970-01-01.
fn civil_year(day: i64) -> i64 {
    // Close enough to start from, then corrected by the exact start of year.
    let mut year = 1970 + day.div_euclid(365);
    while unix_date(year, 1, 1).is_some_and(|start| start / 86_400 > day) {
        year -= 1;
    }
    while unix_date(year + 1, 1, 1).is_some_and(|start| start / 86_400 <= day) {
        year += 1;
    }
    year
}

/// What `examples/probe.rs` needs for its one sitting with a real account:
/// signed answers as YouTube sent them, and the few decisions the probe makes
/// that are worth testing without an account.
#[cfg(feature = "probe")]
pub mod probe {
    use crate::parse::{continuation, find, walk};
    use crate::{YouTube, is_channel_id, session};
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::hash::{BuildHasher, Hasher};
    use std::path::{Path, PathBuf};

    /// One InnerTube call as the signed-in user, answered as YouTube sent it.
    pub async fn signed_call(youtube: &YouTube, endpoint: &str, body: Value) -> Result<Value, String> {
        youtube.signed_call(endpoint, body).await.map(|(answer, _)| answer)
    }

    /// One of the addresses that report what was watched, fetched with the
    /// session's cookies. The core refuses every other address.
    pub async fn signed_get(youtube: &YouTube, url: &str) -> Result<String, String> {
        youtube.signed_get(url).await
    }

    /// Whether `answer` is the page YouTube shows someone who is not signed
    /// in, given how many `items` were read from it.
    ///
    /// Unlike [`YouTube::session_ended`] this does not end the session. The
    /// probe is run to learn whether the test is right, and a wrong "signed
    /// out" must not cost the rest of the sitting.
    pub fn looks_signed_out(answer: &Value, items: usize) -> bool {
        session::is_signed_out_page(answer, items)
    }

    /// The changes the probe makes to an account, each with the one that
    /// takes it back.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Action {
        Like,
        RemoveLike,
        Subscribe,
        Unsubscribe,
        AddToWatchLater,
        RemoveFromWatchLater,
    }

    impl Action {
        /// The path after `youtubei/v1/`. It comes from this list and never
        /// from an answer of YouTube's.
        pub fn endpoint(self) -> &'static str {
            match self {
                Action::Like => "like/like",
                Action::RemoveLike => "like/removelike",
                Action::Subscribe => "subscription/subscribe",
                Action::Unsubscribe => "subscription/unsubscribe",
                Action::AddToWatchLater | Action::RemoveFromWatchLater => "browse/edit_playlist",
            }
        }

        /// The request without its `context`, for the video or channel `id`.
        /// It carries no `params`: whether YouTube accepts the bare body is
        /// one of the things the probe is run to find out.
        pub fn body(self, id: &str) -> Value {
            match self {
                Action::Like | Action::RemoveLike => json!({ "target": { "videoId": id } }),
                Action::Subscribe | Action::Unsubscribe => json!({ "channelIds": [id] }),
                Action::AddToWatchLater => json!({
                    "playlistId": "WL",
                    "actions": [{ "action": "ACTION_ADD_VIDEO", "addedVideoId": id }]
                }),
                Action::RemoveFromWatchLater => json!({
                    "playlistId": "WL",
                    "actions": [{ "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID", "removedVideoId": id }]
                }),
            }
        }

        /// Whether `reply` says the change was made, or `None` when the reply
        /// is not in a shape that says. No shape is known for a rating.
        pub fn confirmed(self, reply: &Value) -> Option<bool> {
            match self {
                Action::Like | Action::RemoveLike => None,
                Action::Subscribe | Action::Unsubscribe => {
                    let subscribed = find(reply, "updateSubscribeButtonAction")?["subscribed"].as_bool()?;
                    Some(subscribed == (self == Action::Subscribe))
                }
                Action::AddToWatchLater | Action::RemoveFromWatchLater => {
                    Some(reply["status"].as_str()? == "STATUS_SUCCEEDED")
                }
            }
        }
    }

    /// Whether `id` is a text anywhere in `answer`, under any name. An account
    /// page names a video or channel only when it lists it, and the probe
    /// holds back a change whenever it does, so this looks as widely as it
    /// can and follows no layout.
    pub fn mentions(answer: &Value, id: &str) -> bool {
        match answer {
            Value::String(text) => text == id,
            Value::Array(items) => items.iter().any(|item| mentions(item, id)),
            Value::Object(map) => map.values().any(|item| mentions(item, id)),
            _ => false,
        }
    }

    /// Whether the account is subscribed to `channel_id`, as far as the
    /// signed watch page (`viewer_state`) and the list of subscribed
    /// `channels` say. `None` when neither says: only a subscribe button for
    /// this very channel can say no, and the watch page has one only for the
    /// channel of the video.
    pub fn subscribed(viewer_state: Option<&Value>, channels: Option<&Value>, channel_id: &str) -> Option<bool> {
        let mut button = None;
        if let Some(viewer_state) = viewer_state {
            walk(viewer_state, &mut |object| {
                if object.get("channelId").and_then(Value::as_str) == Some(channel_id)
                    && let Some(subscribed) = object.get("subscribed").and_then(Value::as_bool)
                {
                    button = Some(button == Some(true) || subscribed);
                }
            });
        }
        if channels.is_some_and(|channels| mentions(channels, channel_id)) {
            return Some(true);
        }
        button
    }

    /// Whether the account has liked or disliked `video_id`, as far as the
    /// signed watch page (`viewer_state`) and the Liked videos list say.
    /// `None` when the watch page names no rating and the list does not hold
    /// the video: the list shows its first page only, and never a dislike.
    pub fn rated(viewer_state: Option<&Value>, liked: Option<&Value>, video_id: &str) -> Option<bool> {
        if liked.is_some_and(|liked| mentions(liked, video_id)) {
            return Some(true);
        }
        let mut statuses = Vec::new();
        walk(viewer_state?, &mut |object| {
            if let Some(status) = object.get("likeStatus").and_then(Value::as_str) {
                statuses.push(status);
            }
        });
        if statuses.is_empty() { None } else { Some(statuses.iter().any(|status| *status != "INDIFFERENT")) }
    }

    /// Whether `video_id` is in a list of the account's, such as Watch later,
    /// going by the first page of it. `None` when the page was not read, or
    /// does not hold the video and has more pages after it.
    pub fn listed(list: Option<&Value>, video_id: &str) -> Option<bool> {
        let list = list?;
        if mentions(list, video_id) {
            return Some(true);
        }
        continuation(list).is_none().then_some(false)
    }

    /// The channels `answer` names, each once. This is a count for the person
    /// reading the probe's output, taken without following any layout: a
    /// page can name channels other than the ones it lists.
    pub fn channel_ids(answer: &Value) -> BTreeSet<String> {
        fn collect(value: &Value, found: &mut BTreeSet<String>) {
            match value {
                Value::String(text) if is_channel_id(text) => {
                    found.insert(text.clone());
                }
                Value::Array(items) => items.iter().for_each(|item| collect(item, found)),
                Value::Object(map) => map.values().for_each(|item| collect(item, found)),
                _ => {}
            }
        }
        let mut found = BTreeSet::new();
        collect(answer, &mut found);
        found
    }

    /// The address that tells YouTube a playback started, built from the
    /// `videostatsPlaybackUrl` of a signed `player` answer. `position` is in
    /// seconds.
    pub fn playback_ping(base: &str, nonce: &str, position: u32) -> Result<reqwest::Url, String> {
        ping(base, nonce, position, false)
    }

    /// The address that tells YouTube the video was watched from its start
    /// to `position` and then closed, built from the `videostatsWatchtimeUrl`
    /// of the same answer.
    pub fn watch_time_ping(base: &str, nonce: &str, position: u32) -> Result<reqwest::Url, String> {
        ping(base, nonce, position, true)
    }

    /// The parameters YouTube's own player adds to a tracking address, as
    /// yt-dlp sends them. Whatever else the address holds stays. A parameter
    /// it already has under one of these names is replaced, so that none is
    /// sent twice.
    fn ping(base: &str, nonce: &str, position: u32, watch_time: bool) -> Result<reqwest::Url, String> {
        let mut url = reqwest::Url::parse(base).map_err(|_| "The tracking address is not an address".to_string())?;
        let position = position.to_string();
        let mut added = vec![("ver", "2"), ("cpn", nonce), ("el", "detailpage"), ("cmt", position.as_str())];
        if watch_time {
            added.extend([("st", "0"), ("et", position.as_str()), ("final", "1")]);
        }
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(name, _)| !added.iter().any(|(added, _)| added == name))
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        url.query_pairs_mut().clear().extend_pairs(kept).extend_pairs(added);
        Ok(url)
    }

    /// The name of one playback in the pings about it: 16 characters, new
    /// every time. YouTube asks nothing more of it, so the standard library's
    /// own source of randomness, the keys of a new hasher, is enough.
    pub fn nonce() -> String {
        const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        (0..16).map(|_| char::from(ALPHABET[(random() % 64) as usize])).collect()
    }

    /// The git repository `folder` is in, if any. Raw account answers must
    /// never be written where a commit could pick them up. The folder need
    /// not exist yet; a worktree, whose `.git` is a file, counts.
    pub fn git_repository_holding(folder: &Path) -> Option<PathBuf> {
        let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
        folder.ancestors().find(|ancestor| ancestor.join(".git").exists()).map(Path::to_path_buf)
    }

    /// Unix seconds as a date and time in UTC, for the lines of the probe's
    /// `results.txt`.
    pub fn utc(unix: i64) -> String {
        let (days, seconds) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
        // `parse::unix_date` backwards: 400-year cycles of a year that starts
        // in March, so the leap day falls at its end.
        let day_of_cycle = (days + 719_468).rem_euclid(146_097);
        let cycle = (days + 719_468).div_euclid(146_097);
        let year_of_cycle =
            (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524 - day_of_cycle / 146_096) / 365;
        let day_of_year = day_of_cycle - (year_of_cycle * 365 + year_of_cycle / 4 - year_of_cycle / 100);
        let month_from_march = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
        let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
        let year = cycle * 400 + year_of_cycle + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", seconds / 3_600, seconds % 3_600 / 60)
    }

    // Every answer of YouTube's in these tests is written by hand with made-up
    // ids, from what public descriptions of the web client say. None was seen
    // with a real account: the run of the probe is what shows whether the
    // shapes are right, and its captures replace these.
    #[cfg(test)]
    mod tests {
        use super::*;

        const VIDEO: &str = "aaaaaaaaaaa";
        const CHANNEL: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";
        const OTHER_CHANNEL: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";

        fn json(text: &str) -> Value {
            serde_json::from_str(text).expect("the test's own JSON")
        }

        /// Each action goes to its own path with the body YouTube expects.
        #[test]
        fn sends_the_documented_body_to_the_documented_path() {
            let documented = [
                (Action::Like, "like/like", r#"{"target":{"videoId":"aaaaaaaaaaa"}}"#),
                (Action::RemoveLike, "like/removelike", r#"{"target":{"videoId":"aaaaaaaaaaa"}}"#),
                (Action::Subscribe, "subscription/subscribe", r#"{"channelIds":["aaaaaaaaaaa"]}"#),
                (Action::Unsubscribe, "subscription/unsubscribe", r#"{"channelIds":["aaaaaaaaaaa"]}"#),
                (
                    Action::AddToWatchLater,
                    "browse/edit_playlist",
                    r#"{"playlistId":"WL","actions":[{"action":"ACTION_ADD_VIDEO","addedVideoId":"aaaaaaaaaaa"}]}"#,
                ),
                (
                    Action::RemoveFromWatchLater,
                    "browse/edit_playlist",
                    r#"{"playlistId":"WL","actions":[
                        {"action":"ACTION_REMOVE_VIDEO_BY_VIDEO_ID","removedVideoId":"aaaaaaaaaaa"}
                    ]}"#,
                ),
            ];
            for (action, endpoint, body) in documented {
                assert_eq!(action.endpoint(), endpoint, "{action:?}");
                assert_eq!(action.body(VIDEO), json(body), "{action:?}");
            }
        }

        #[test]
        fn a_ping_gets_the_documented_parameters_and_keeps_its_own() {
            // `el` is there already with another value, and `of` holds a
            // character that has to stay encoded.
            let base = "https://s.youtube.com/api/stats/playback?cl=123&docid=aaaaaaaaaaa&el=embedded&len=213&of=a%2Bb";
            let playback = playback_ping(base, "AbCdEfGh-_012345", 30).expect("an address");
            assert_eq!(
                playback.as_str(),
                "https://s.youtube.com/api/stats/playback?cl=123&docid=aaaaaaaaaaa&len=213&of=a%2Bb\
                 &ver=2&cpn=AbCdEfGh-_012345&el=detailpage&cmt=30"
            );

            let base = "https://s.youtube.com/api/stats/watchtime?cl=123&docid=aaaaaaaaaaa";
            let watch_time = watch_time_ping(base, "AbCdEfGh-_012345", 30).expect("an address");
            assert_eq!(
                watch_time.as_str(),
                "https://s.youtube.com/api/stats/watchtime?cl=123&docid=aaaaaaaaaaa\
                 &ver=2&cpn=AbCdEfGh-_012345&el=detailpage&cmt=30&st=0&et=30&final=1"
            );

            assert!(playback_ping("not an address", "AbCdEfGh-_012345", 30).is_err());
        }

        #[test]
        fn a_nonce_is_sixteen_characters_of_the_id_alphabet() {
            let nonces: Vec<String> = (0..50).map(|_| nonce()).collect();
            for nonce in &nonces {
                assert_eq!(nonce.len(), 16, "{nonce}");
                assert!(nonce.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'), "{nonce}");
            }
            let different: BTreeSet<&String> = nonces.iter().collect();
            assert_eq!(different.len(), nonces.len());
        }

        #[test]
        fn finds_the_repository_a_folder_is_in() {
            let root = std::env::temp_dir().join(format!("unlistd-account-{}-git", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let (repository, worktree, plain) = (root.join("repository"), root.join("worktree"), root.join("plain"));
            std::fs::create_dir_all(repository.join(".git")).expect("a folder");
            std::fs::create_dir_all(repository.join("docs")).expect("a folder");
            std::fs::create_dir_all(&worktree).expect("a folder");
            std::fs::write(worktree.join(".git"), "gitdir: elsewhere\n").expect("a file");
            std::fs::create_dir_all(&plain).expect("a folder");

            let found = [
                git_repository_holding(&repository),
                git_repository_holding(&repository.join("docs")),
                // A folder that does not exist yet, two levels down.
                git_repository_holding(&repository.join("docs/captures/today")),
                git_repository_holding(&worktree.join("captures")),
                git_repository_holding(&plain),
                git_repository_holding(&plain.join("captures")),
            ];
            let _ = std::fs::remove_dir_all(&root);

            let (repository, worktree) = (Some(repository), Some(worktree));
            assert_eq!(found, [repository.clone(), repository.clone(), repository, worktree, None, None]);
        }

        #[test]
        fn reads_from_the_watch_page_and_the_channel_list_whether_the_account_is_subscribed() {
            let button = |channel: &str, subscribed: bool| {
                json(&format!(
                    r#"{{"contents":{{"twoColumnWatchNextResults":{{"results":{{"results":{{"contents":[
                        {{"videoSecondaryInfoRenderer":{{"subscribeButton":{{"subscribeButtonRenderer":
                            {{"channelId":"{channel}","subscribed":{subscribed},"enabled":true}}}}}}}}
                    ]}}}}}}}}}}"#
                ))
            };
            let channels = |channel: &str| {
                json(&format!(
                    r#"{{"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":
                        {{"sectionListRenderer":{{"contents":[{{"itemSectionRenderer":{{"contents":[
                            {{"shelfRenderer":{{"content":{{"expandedShelfContentsRenderer":{{"items":[
                                {{"channelRenderer":{{"channelId":"{channel}","title":{{"simpleText":"A channel"}}}}}}
                            ]}}}}}}}}
                        ]}}}}]}}}}
                    }}}}]}}}}}}"#
                ))
            };
            let (yes, no, other) = (button(CHANNEL, true), button(CHANNEL, false), button(OTHER_CHANNEL, true));
            let (listed, not_listed) = (channels(CHANNEL), channels(OTHER_CHANNEL));

            assert_eq!(subscribed(Some(&yes), None, CHANNEL), Some(true));
            assert_eq!(subscribed(Some(&no), None, CHANNEL), Some(false));
            assert_eq!(subscribed(Some(&no), Some(&not_listed), CHANNEL), Some(false));
            assert_eq!(subscribed(None, Some(&listed), CHANNEL), Some(true));
            // The two disagree: a change is held back when either says yes.
            assert_eq!(subscribed(Some(&no), Some(&listed), CHANNEL), Some(true));
            // A button for another channel says nothing about this one, and
            // neither does a list this one is not on: it may have more pages.
            assert_eq!(subscribed(Some(&other), None, CHANNEL), None);
            assert_eq!(subscribed(Some(&other), Some(&not_listed), CHANNEL), None);
            assert_eq!(subscribed(None, None, CHANNEL), None);
        }

        #[test]
        fn reads_from_the_first_page_of_a_list_whether_a_video_is_on_it() {
            let entry = |video: &str| format!(r#"{{"lockupViewModel":{{"contentId":"{video}"}}}}"#);
            let page = |entries: &str| {
                json(&format!(
                    r#"{{"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":
                        {{"sectionListRenderer":{{"contents":[{{"itemSectionRenderer":{{"contents":[{entries}]}}}}]}}}}
                    }}}}]}}}}}}"#
                ))
            };
            let more = r#"{"continuationItemViewModel":{"continuationCommand":{"innertubeCommand":
                {"continuationCommand":{"token":"made-up-token"}}}}}"#;
            let other = entry("bbbbbbbbbbb");

            assert_eq!(listed(Some(&page(&format!("{other},{}", entry(VIDEO)))), VIDEO), Some(true));
            assert_eq!(listed(Some(&page(&format!("{},{more}", entry(VIDEO)))), VIDEO), Some(true));
            assert_eq!(listed(Some(&page(&other)), VIDEO), Some(false));
            assert_eq!(listed(Some(&page("")), VIDEO), Some(false));
            // The list goes on, and the video may be further down.
            assert_eq!(listed(Some(&page(&format!("{other},{more}"))), VIDEO), None);
            assert_eq!(listed(None, VIDEO), None);
        }

        #[test]
        fn reads_from_the_watch_page_and_the_liked_list_whether_a_video_is_rated() {
            let watch = |status: &str| {
                json(&format!(
                    r#"{{"frameworkUpdates":{{"entityBatchUpdate":{{"mutations":[
                        {{"payload":{{"likeStatusEntity":{{"key":"made-up-key","likeStatus":"{status}"}}}}}}
                    ]}}}}}}"#
                ))
            };
            let liked =
                |video: &str| json(&format!(r#"{{"contents":[{{"lockupViewModel":{{"contentId":"{video}"}}}}]}}"#));
            let no_rating = json(r#"{"contents":{"twoColumnWatchNextResults":{}}}"#);

            assert_eq!(rated(Some(&watch("LIKE")), None, VIDEO), Some(true));
            assert_eq!(rated(Some(&watch("DISLIKE")), None, VIDEO), Some(true));
            assert_eq!(rated(Some(&watch("INDIFFERENT")), None, VIDEO), Some(false));
            assert_eq!(rated(Some(&watch("INDIFFERENT")), Some(&liked("bbbbbbbbbbb")), VIDEO), Some(false));
            assert_eq!(rated(Some(&watch("INDIFFERENT")), Some(&liked(VIDEO)), VIDEO), Some(true));
            assert_eq!(rated(None, Some(&liked(VIDEO)), VIDEO), Some(true));
            assert_eq!(rated(Some(&no_rating), Some(&liked("bbbbbbbbbbb")), VIDEO), None);
            assert_eq!(rated(None, None, VIDEO), None);
        }

        #[test]
        fn reads_what_a_reply_says_about_the_change() {
            let subscribe_reply = |subscribed: bool| {
                json(&format!(
                    r#"{{"actions":[
                        {{"updateSubscribeButtonAction":{{"subscribed":{subscribed},"channelId":"{CHANNEL}"}}}}
                    ]}}"#
                ))
            };
            assert_eq!(Action::Subscribe.confirmed(&subscribe_reply(true)), Some(true));
            assert_eq!(Action::Subscribe.confirmed(&subscribe_reply(false)), Some(false));
            assert_eq!(Action::Unsubscribe.confirmed(&subscribe_reply(false)), Some(true));
            assert_eq!(Action::Unsubscribe.confirmed(&subscribe_reply(true)), Some(false));

            let edited = json(r#"{"status":"STATUS_SUCCEEDED","playlistEditResults":[{}]}"#);
            let refused = json(r#"{"status":"STATUS_FAILED"}"#);
            assert_eq!(Action::AddToWatchLater.confirmed(&edited), Some(true));
            assert_eq!(Action::RemoveFromWatchLater.confirmed(&edited), Some(true));
            assert_eq!(Action::AddToWatchLater.confirmed(&refused), Some(false));

            // A reply in another shape is not a failure, only not understood.
            let unknown = json(r#"{"responseContext":{},"actions":[{"openPopupAction":{}}]}"#);
            for action in [
                Action::Like,
                Action::RemoveLike,
                Action::Subscribe,
                Action::Unsubscribe,
                Action::AddToWatchLater,
                Action::RemoveFromWatchLater,
            ] {
                assert_eq!(action.confirmed(&unknown), None, "{action:?}");
            }
        }

        #[test]
        fn counts_each_channel_an_answer_names_once() {
            let answer = json(&format!(
                r#"{{"items":[
                    {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"{CHANNEL}"}}}}}}}},
                    {{"channelRenderer":{{"channelId":"{CHANNEL}","unsubscribe":{{"channelIds":["{CHANNEL}"]}}}}}},
                    {{"channelRenderer":{{"channelId":"{OTHER_CHANNEL}"}}}},
                    {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"FEhistory"}}}}}}}}
                ]}}"#
            ));
            let expected: Vec<&str> = vec![CHANNEL, OTHER_CHANNEL];
            assert_eq!(channel_ids(&answer).iter().map(String::as_str).collect::<Vec<_>>(), expected);
            assert!(mentions(&answer, OTHER_CHANNEL));
            assert!(!mentions(&answer, "UCcccccccccccccccccccccc"));
            // Part of a longer text is not a mention.
            assert!(!mentions(&json(&format!(r#"{{"url":"/channel/{CHANNEL}/videos"}}"#)), CHANNEL));
        }

        /// The expected texts are what `date -u -d @<seconds>` prints.
        #[test]
        fn writes_unix_seconds_as_a_utc_date() {
            assert_eq!(utc(0), "1970-01-01 00:00 UTC");
            assert_eq!(utc(951_782_399), "2000-02-28 23:59 UTC");
            assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
            assert_eq!(utc(1_795_968_180), "2026-11-29 16:03 UTC");
            assert_eq!(utc(1_798_761_599), "2026-12-31 23:59 UTC");
            assert_eq!(utc(1_798_761_600), "2027-01-01 00:00 UTC");
            assert_eq!(utc(1_835_395_200), "2028-02-29 00:00 UTC");
        }
    }
}

// Every page here is written by hand with made-up ids and names, in the shape
// of the account's pages: the lists sit where the anonymous pages keep theirs,
// in an `itemSectionRenderer` or a `richGridRenderer`, and a next page arrives
// in an `appendContinuationItemsAction`.
#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER_CHANNEL: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";
    const THIRD_CHANNEL: &str = "UCcccccccccccccccccccccc";
    /// 2026-11-30 12:00 UTC, a Monday.
    const NOW: i64 = 1_796_040_000;
    const TODAY: i64 = NOW / 86_400;
    const MORE: &str = r#"{"continuationItemRenderer":{"continuationEndpoint":
        {"continuationCommand":{"token":"made-up-token"}}}}"#;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).expect("the test's own JSON")
    }

    /// A first page: one section holding `entries`.
    fn first_page(entries: &str) -> Value {
        json(&format!(
            r#"{{"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":
                {{"sectionListRenderer":{{"contents":[{{"itemSectionRenderer":{{"contents":[{entries}]}}}}]}}}}
            }}}}]}}}}}}"#
        ))
    }

    /// A next page, holding `items`.
    fn next_page(items: &str) -> Value {
        json(&format!(
            r#"{{"onResponseReceivedActions":[{{"appendContinuationItemsAction":{{"continuationItems":[{items}]}}}}]}}"#
        ))
    }

    fn channel(id: &str, name: &str) -> String {
        format!(
            r#"{{"channelRenderer":{{"channelId":"{id}","title":{{"simpleText":"{name}"}},
                "thumbnail":{{"thumbnails":[{{"url":"//yt3.example/small"}},{{"url":"//yt3.example/{id}"}}]}}}}}}"#
        )
    }

    fn video(id: &str, title: &str) -> String {
        format!(
            r#"{{"lockupViewModel":{{"contentId":"{id}","contentType":"LOCKUP_CONTENT_TYPE_VIDEO",
                "metadata":{{"lockupMetadataViewModel":{{"title":{{"content":"{title}"}},
                    "metadata":{{"contentMetadataViewModel":{{"metadataRows":[
                        {{"metadataParts":[{{"text":{{"content":"A channel"}}}}]}},
                        {{"metadataParts":[{{"text":{{"content":"1K views"}}}},{{"text":{{"content":"2 days ago"}}}}]}}
                    ]}}}}}}}}}}}}"#
        )
    }

    fn playlist(id: &str, title: &str, line: &str) -> String {
        format!(
            r#"{{"lockupViewModel":{{"contentId":"{id}","contentType":"LOCKUP_CONTENT_TYPE_PLAYLIST",
                "metadata":{{"lockupMetadataViewModel":{{"title":{{"content":"{title}"}},
                    "metadata":{{"contentMetadataViewModel":{{"metadataRows":[
                        {{"metadataParts":[{{"text":{{"content":"{line}"}}}}]}},
                        {{"metadataParts":[{{"text":{{"content":"View full playlist"}}}}]}}
                    ]}}}}}}}}}}}}"#
        )
    }

    /// A day of the history: a section with a heading and its videos.
    fn day(heading: &str, entries: &str) -> String {
        format!(
            r#"{{"itemSectionRenderer":{{"header":{{"itemSectionHeaderRenderer":{{"title":{{"simpleText":"{heading}"}}}}}},
                "contents":[{entries}]}}}}"#
        )
    }

    fn ids(cards: &[VideoCard]) -> Vec<&str> {
        cards.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn reads_the_channels_of_the_full_list_and_of_its_next_page() {
        let first = first_page(&format!("{},{},{MORE}", channel(CHANNEL, "A channel"), channel(OTHER_CHANNEL, "B")));
        let found = account_channels(&first).expect("channels");
        assert_eq!(
            found,
            vec![
                AccountChannel {
                    id: CHANNEL.to_string(),
                    name: "A channel".to_string(),
                    avatar: format!("https://yt3.example/{CHANNEL}"),
                },
                AccountChannel {
                    id: OTHER_CHANNEL.to_string(),
                    name: "B".to_string(),
                    avatar: format!("https://yt3.example/{OTHER_CHANNEL}"),
                },
            ]
        );
        assert_eq!(continuation(&first).as_deref(), Some("made-up-token"));

        let next = next_page(&channel(THIRD_CHANNEL, "C"));
        let found = account_channels(&next).expect("channels");
        assert_eq!(found.iter().map(|channel| channel.id.as_str()).collect::<Vec<_>>(), [THIRD_CHANNEL]);
        assert_eq!(continuation(&next), None);
    }

    #[test]
    fn reads_the_channels_of_the_side_menu_and_nothing_else_of_it() {
        let guide = json(&format!(
            r#"{{"items":[
                {{"guideSectionRenderer":{{"items":[
                    {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"FEhistory"}}}},
                        "formattedTitle":{{"simpleText":"History"}}}}}}
                ]}}}},
                {{"guideSubscriptionsSectionRenderer":{{"items":[
                    {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"{CHANNEL}"}}}},
                        "formattedTitle":{{"simpleText":"A channel"}},
                        "thumbnail":{{"thumbnails":[{{"url":"https://yt3.example/a"}}]}}}}}},
                    {{"guideCollapsibleEntryRenderer":{{"expandableItems":[
                        {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"{OTHER_CHANNEL}"}}}},
                            "formattedTitle":{{"simpleText":"B"}}}}}},
                        {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"FEchannels"}}}},
                            "formattedTitle":{{"simpleText":"All subscriptions"}}}}}}
                    ]}}}}
                ]}}}}
            ]}}"#
        ));
        let found = guide_channels(&guide);
        assert_eq!(found.iter().map(|channel| channel.id.as_str()).collect::<Vec<_>>(), [CHANNEL, OTHER_CHANNEL]);
        assert_eq!(found[0].avatar, "https://yt3.example/a");
        assert_eq!(found[1].avatar, "");
        assert!(guide_channels(&json(r#"{"items":[]}"#)).is_empty());
    }

    /// A list that holds entries none of which could be read is not an empty
    /// list.
    #[test]
    fn a_page_of_entries_that_cannot_be_read_is_a_changed_page() {
        let changed = AccountError::Failed(CHANGED.to_string());
        let broken_channel = first_page(r#"{"channelRenderer":{"title":{"simpleText":"No id"}}}"#);
        assert_eq!(account_channels(&broken_channel), Err(changed.clone()));
        let unknown = first_page(r#"{"somethingNewRenderer":{"channelId":"UCaaaaaaaaaaaaaaaaaaaaaa"}}"#);
        assert_eq!(account_channels(&unknown), Err(changed.clone()));

        let broken_playlist = first_page(r#"{"lockupViewModel":{"contentType":"LOCKUP_CONTENT_TYPE_PLAYLIST"}}"#);
        assert_eq!(own_playlists(&broken_playlist), Err(changed.clone()));
        assert_eq!(own_playlists(&first_page(r#"{"somethingNewRenderer":{}}"#)), Err(changed.clone()));

        let broken_video = first_page(r#"{"lockupViewModel":{"contentType":"LOCKUP_CONTENT_TYPE_VIDEO"}}"#);
        assert_eq!(playlist_page(&broken_video, true, NOW).map(|_| ()), Err(changed.clone()));

        let broken_day = json(&format!(r#"{{"contents":[{}]}}"#, day("Today", r#"{"videoRenderer":{"title":{}}}"#)));
        assert_eq!(history_page(&broken_day, NOW).map(|_| ()), Err(changed));

        // An empty list is empty, and YouTube's own note says so.
        let empty = first_page(r#"{"messageRenderer":{"text":{"simpleText":"No subscriptions"}}}"#);
        assert_eq!(account_channels(&empty), Ok(Vec::new()));
        assert_eq!(own_playlists(&empty), Ok(Vec::new()));
        assert!(history_page(&empty, NOW).expect("a page").is_empty());
    }

    /// A page that looks signed out ends the session only when the side menu
    /// confirms it; a page that lists something, or a next page, never does.
    #[tokio::test]
    async fn a_signed_out_page_ends_the_session_only_when_the_menu_confirms_it() {
        let youtube = YouTube::new();
        let signed_out = first_page(
            r#"{"backgroundPromoRenderer":{"title":{"simpleText":"Keep track of what you watch"},
                "button":{"buttonRenderer":{"navigationEndpoint":{"signInEndpoint":{}}}}}}"#,
        );
        assert_eq!(account_channels(&signed_out), Ok(Vec::new()));
        assert!(!youtube.ended(&signed_out, 0, 1, 0).await);
        assert!(!youtube.ended(&signed_out, 3, 0, 0).await);
        assert!(!youtube.ended(&first_page(&channel(CHANNEL, "A channel")), 0, 0, 0).await);
        // With no session to sign the confirming call with, the call fails, and
        // an unconfirmed page keeps the session.
        assert!(!youtube.ended(&signed_out, 0, 0, 0).await);
        assert_eq!(AccountError::Expired.message(), "your YouTube sign-in has expired");

        // The confirming call is the menu: a menu that looks signed out ends
        // the session; one that lists something, or no answer at all, keeps it.
        assert!(ends_session(Some(&signed_out)));
        assert!(!ends_session(Some(&first_page(&channel(CHANNEL, "A channel")))));
        assert!(!ends_session(None));
    }

    #[test]
    fn keeps_the_accounts_own_playlists_and_leaves_out_saved_ones_watch_later_and_liked() {
        let page = json(&format!(
            r#"{{"contents":{{"richGridRenderer":{{"contents":[
                {{"richItemRenderer":{{"content":{}}}}},
                {{"richItemRenderer":{{"content":{}}}}},
                {{"richItemRenderer":{{"content":{}}}}},
                {{"richItemRenderer":{{"content":{}}}}},
                {{"richItemRenderer":{{"content":{}}}}},
                {MORE}
            ]}}}}}}"#,
            playlist("WL", "Watch later", "Private"),
            playlist("LL", "Liked videos", "Private"),
            playlist("PLaaaaaaaaaaaaaaaa", "A playlist", "Private · Playlist"),
            playlist("PLbbbbbbbbbbbbbbbb", "Another one", "Another channel · Playlist"),
            playlist("PLcccccccccccccccc", "Shared one", "Unlisted"),
        ));
        let found = own_playlists(&page).expect("playlists");
        let expected = [("PLaaaaaaaaaaaaaaaa", "A playlist"), ("PLcccccccccccccccc", "Shared one")];
        assert_eq!(
            found,
            expected.map(|(id, title)| AccountPlaylist { id: id.to_string(), title: title.to_string() })
        );
        assert_eq!(continuation(&page).as_deref(), Some("made-up-token"));

        let next = next_page(&format!(
            "{{\"richItemRenderer\":{{\"content\":{}}}}}",
            playlist("PLdddddddddddddddd", "D", "Public")
        ));
        assert_eq!(own_playlists(&next).expect("playlists")[0].id, "PLdddddddddddddddd");
    }

    #[test]
    fn reads_a_playlist_in_order_without_unavailable_videos_and_its_next_page() {
        let first = first_page(&format!(
            "{},{},{},{MORE}",
            video("aaaaaaaaaaa", "First"),
            video("bbbbbbbbbbb", "[Private video]"),
            video("ccccccccccc", "Third"),
        ));
        let (found, next) = playlist_page(&first, true, NOW).expect("a page");
        assert_eq!(ids(&found), ["aaaaaaaaaaa", "ccccccccccc"]);
        assert_eq!(found[0].title, "First");
        assert_eq!(next.as_deref(), Some("made-up-token"));

        let more = next_page(&format!("{},{}", video("ddddddddddd", "[Deleted video]"), video("eeeeeeeeeee", "Fifth")));
        let (found, next) = playlist_page(&more, false, NOW).expect("a page");
        assert_eq!(ids(&found), ["eeeeeeeeeee"]);
        assert_eq!(next, None);

        // Only unavailable videos: an empty page, not a changed one.
        let gone = first_page(&video("bbbbbbbbbbb", "[Private video]"));
        assert!(playlist_page(&gone, true, NOW).expect("a page").0.is_empty());
    }

    #[test]
    fn reads_the_history_with_the_day_of_each_section() {
        let first = json(&format!(
            r#"{{"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":
                {{"sectionListRenderer":{{"contents":[{},{},{MORE}]}}}}}}}}]}}}}}}"#,
            day("Today", &format!("{},{}", video("aaaaaaaaaaa", "A"), video("bbbbbbbbbbb", "B"))),
            day("Yesterday", &video("ccccccccccc", "C")),
        ));
        let found = history_page(&first, NOW).expect("a page");
        let days: Vec<(&str, Option<i64>)> = found.iter().map(|w| (w.card.id.as_str(), w.day)).collect();
        assert_eq!(
            days,
            [
                ("aaaaaaaaaaa", Some(TODAY * 86_400)),
                ("bbbbbbbbbbb", Some(TODAY * 86_400)),
                ("ccccccccccc", Some((TODAY - 1) * 86_400)),
            ]
        );
        assert_eq!(continuation(&first).as_deref(), Some("made-up-token"));

        let next = next_page(&format!(
            "{},{}",
            day("Nov 3", &video("ddddddddddd", "D")),
            day("Something new", &video("eeeeeeeeeee", "E"))
        ));
        let found = history_page(&next, NOW).expect("a page");
        assert_eq!(found[0].day, unix_date(2026, 11, 3));
        // A heading that cannot be read leaves the day unknown.
        assert_eq!(found[1].card.id, "eeeeeeeeeee");
        assert_eq!(found[1].day, None);
    }

    #[test]
    fn turns_each_heading_of_the_history_into_its_day() {
        let date = |year, month, day| unix_date(year, month, day).map(|unix| unix / 86_400);
        // TODAY is Monday 2026-11-30.
        assert_eq!(day_of_heading("Today", TODAY), date(2026, 11, 30));
        assert_eq!(day_of_heading("Yesterday", TODAY), date(2026, 11, 29));
        assert_eq!(day_of_heading("Saturday", TODAY), date(2026, 11, 28));
        assert_eq!(day_of_heading("Wednesday", TODAY), date(2026, 11, 25));
        assert_eq!(day_of_heading("Tuesday", TODAY), date(2026, 11, 24));
        // Today is a Monday, which the history calls "Today".
        assert_eq!(day_of_heading("Monday", TODAY), None);
        assert_eq!(day_of_heading("Nov 3", TODAY), date(2026, 11, 3));
        assert_eq!(day_of_heading("Nov 30", TODAY), date(2026, 11, 30));
        // Later in the year than today: last year's.
        assert_eq!(day_of_heading("Dec 24", TODAY), date(2025, 12, 24));
        assert_eq!(day_of_heading("Oct 8, 2024", TODAY), date(2024, 10, 8));
        assert_eq!(day_of_heading("Feb 29, 2024", TODAY), date(2024, 2, 29));
        for heading in ["", "Feb 30", "Smarch 3", "Nov", "Nov 3, twenty", "This week"] {
            assert_eq!(day_of_heading(heading, TODAY), None, "{heading}");
        }
        // Early in a year.
        let new_year = date(2027, 1, 2).expect("a date");
        assert_eq!(day_of_heading("Dec 31", new_year), date(2026, 12, 31));
        assert_eq!(day_of_heading("Jan 1", new_year), date(2027, 1, 1));
    }
}
