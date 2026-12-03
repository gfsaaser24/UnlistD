// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! Search: videos, channels and playlists, and the suggestions under the
//! search field.
//!
//! Each kind of result is its own request with YouTube's filter for that kind,
//! and pages on its own.

use crate::parse::{self, CHANGED, continuation, holds_entries, largest_image, parse_count, text, unix_now, walk};
use crate::{ChannelCard, Page, PlaylistCard, SearchResults, VideoCard, YouTube, is_playlist_id};
use serde_json::{Value, json};

/// The search filters "Videos", "Channels" and "Playlists".
const VIDEOS: &str = "EgIQAQ==";
const CHANNELS: &str = "EgIQAg==";
pub(crate) const PLAYLISTS: &str = "EgIQAw==";

const SUGGESTIONS: &str = "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&xhr=t&hl=en&q=";

/// The first page of a search for all three kinds of result.
#[derive(Clone, Debug, Default)]
pub struct SearchPage {
    pub results: SearchResults,
    /// Loads more videos, through [`YouTube::search_videos_more`].
    pub next: Option<String>,
}

impl YouTube {
    /// Videos, channels and playlists together. A channel or playlist search
    /// that fails must not hide the videos.
    pub async fn search(&self, query: &str) -> Result<SearchPage, String> {
        let (videos, channels, playlists) =
            tokio::join!(self.search_videos(query), self.search_channels(query), self.search_playlists(query));
        let videos = videos?;
        Ok(SearchPage {
            results: SearchResults {
                videos: videos.items,
                channels: channels.map(|page| page.items).unwrap_or_default(),
                playlists: playlists.map(|page| page.items).unwrap_or_default(),
            },
            next: videos.next,
        })
    }

    pub async fn search_videos(&self, query: &str) -> Result<Page<VideoCard>, String> {
        videos(&self.call("search", json!({ "query": query, "params": VIDEOS })).await?, unix_now())
    }

    pub async fn search_videos_more(&self, token: &str) -> Result<Page<VideoCard>, String> {
        videos(&self.call("search", json!({ "continuation": token })).await?, unix_now())
    }

    pub async fn search_channels(&self, query: &str) -> Result<Page<ChannelCard>, String> {
        channels(&self.call("search", json!({ "query": query, "params": CHANNELS })).await?)
    }

    pub async fn search_channels_more(&self, token: &str) -> Result<Page<ChannelCard>, String> {
        channels(&self.call("search", json!({ "continuation": token })).await?)
    }

    pub async fn search_playlists(&self, query: &str) -> Result<Page<PlaylistCard>, String> {
        playlists(&self.call("search", json!({ "query": query, "params": PLAYLISTS })).await?)
    }

    pub async fn search_playlists_more(&self, token: &str) -> Result<Page<PlaylistCard>, String> {
        playlists(&self.call("search", json!({ "continuation": token })).await?)
    }

    /// Search terms and channels for the dropdown under the search field.
    /// Neither half is worth failing the other one over.
    pub async fn suggest(&self, query: &str) -> (Vec<String>, Vec<ChannelCard>) {
        let (terms, channels) = tokio::join!(self.search_terms(query), self.search_channels(query));
        let mut channels = channels.map(|page| page.items).unwrap_or_default();
        channels.truncate(6);
        (terms.unwrap_or_default(), channels)
    }

    /// What YouTube would complete `query` to.
    pub async fn search_terms(&self, query: &str) -> Result<Vec<String>, String> {
        let answer = self.get(&format!("{SUGGESTIONS}{}", encode(query))).await?;
        let answer = serde_json::from_str(&answer).map_err(|_| "YouTube sent an unreadable answer".to_string())?;
        Ok(parse_terms(&answer, query))
    }
}

fn videos(page: &Value, now: i64) -> Result<Page<VideoCard>, String> {
    Ok(Page { items: parse::cards(page, now)?, next: continuation(page) })
}

fn channels(page: &Value) -> Result<Page<ChannelCard>, String> {
    let mut items = Vec::new();
    walk(page, &mut |object| items.extend(object.get("channelRenderer").and_then(channel_card)));
    if items.is_empty() && holds_entries(page) {
        return Err(CHANGED.into());
    }
    Ok(Page { items, next: continuation(page) })
}

fn channel_card(r: &Value) -> Option<ChannelCard> {
    let id = r["channelId"].as_str()?;
    let name = text(&r["title"]).filter(|name| !name.is_empty())?;
    // A channel with a handle shows the handle where the subscribers were,
    // and the subscribers where the number of videos was.
    let subscribers = ["subscriberCountText", "videoCountText"]
        .iter()
        .filter_map(|key| text(&r[*key]))
        .find(|count| count.contains("subscriber"))
        .and_then(|count| parse_count(&count));
    // The address comes without its scheme: `//yt3.ggpht.com/...`.
    let avatar = largest_image(&r["thumbnail"]["thumbnails"]);
    Some(ChannelCard {
        id: id.to_owned(),
        name,
        avatar: if avatar.starts_with("//") { format!("https:{avatar}") } else { avatar },
        subscribers: subscribers.unwrap_or(0),
        description: text(&r["descriptionSnippet"]).unwrap_or_default(),
    })
}

fn playlists(page: &Value) -> Result<Page<PlaylistCard>, String> {
    let mut items = Vec::new();
    walk(page, &mut |object| items.extend(object.get("lockupViewModel").and_then(playlist_card)));
    if items.is_empty() && holds_entries(page) {
        return Err(CHANGED.into());
    }
    Ok(Page { items, next: continuation(page) })
}

/// A playlist, or one of the other kinds of list YouTube files under the
/// playlist filter, such as a course.
pub(crate) fn playlist_card(lockup: &Value) -> Option<PlaylistCard> {
    if lockup["contentType"] == "LOCKUP_CONTENT_TYPE_VIDEO" {
        return None;
    }
    let id = lockup["contentId"].as_str().filter(|id| is_playlist_id(id))?;
    let metadata = &lockup["metadata"]["lockupMetadataViewModel"];
    let title = metadata["title"]["content"].as_str().filter(|title| !title.is_empty())?;
    // The first line under the title reads "Let's Get Rusty • Playlist", and
    // its first part links to the channel.
    let owner = &metadata["metadata"]["contentMetadataViewModel"]["metadataRows"][0]["metadataParts"][0]["text"];
    let channel = owner["commandRuns"][0]["onTap"]["innertubeCommand"]["browseEndpoint"]["browseId"].as_str();
    let image = &lockup["contentImage"]["collectionThumbnailViewModel"]["primaryThumbnail"]["thumbnailViewModel"];
    // The badge on the picture: "44 videos", or "64 lessons" on a course.
    let mut video_count = None;
    walk(&image["overlays"], &mut |object| {
        let badge = object.get("thumbnailBadgeViewModel").and_then(|badge| badge["text"].as_str());
        video_count = video_count.or(badge.and_then(parse_count));
    });
    Some(PlaylistCard {
        id: id.to_owned(),
        title: title.to_owned(),
        channel_id: channel.unwrap_or_default().to_owned(),
        channel_name: channel.and(owner["content"].as_str()).unwrap_or_default().to_owned(),
        video_count: video_count.unwrap_or(0) as i64,
        thumbnail: image["image"]["sources"][0]["url"].as_str().unwrap_or_default().to_owned(),
    })
}

/// The terms of a suggestion answer, `[query, [[term, 0, [..]], ..], ..]`:
/// at most seven, without repeats and without what was typed.
fn parse_terms(answer: &Value, query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for entry in answer[1].as_array().into_iter().flatten() {
        let term = entry[0].as_str().unwrap_or_default().trim();
        let known = terms.iter().any(|known| known.eq_ignore_ascii_case(term));
        if term.is_empty() || term.eq_ignore_ascii_case(query.trim()) || known {
            continue;
        }
        terms.push(term.to_owned());
        if terms.len() == 7 {
            break;
        }
    }
    terms
}

/// A query as the value of a URL parameter.
fn encode(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for byte in query.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, fixture_text};

    /// Shortly after the fixtures were captured, on 2026-11-29.
    const NOW: i64 = 1_795_990_000;

    /// The fixture with one renderer key renamed, as if YouTube had done it.
    fn renamed(name: &str, from: &str, to: &str) -> Value {
        let text = fixture_text(name).replace(&format!("\"{from}\""), &format!("\"{to}\""));
        serde_json::from_str(&text).expect("json")
    }

    #[test]
    fn reads_channel_results() {
        let page = channels(&fixture("search_channels.json")).expect("channels");
        let ids: Vec<&str> = page.items.iter().map(|channel| channel.id.as_str()).collect();
        assert_eq!(ids, ["UC_iD0xppBwwsrM9DegC5cQQ", "UCaYhcUwRBNscFNUKTjgPFiA", "UC0jzvznwtnsdXYIp415oC9g"]);
        let first = &page.items[0];
        assert_eq!(first.name, "Jon Gjengset");
        // The larger of the two sizes, with the scheme YouTube leaves off.
        assert_eq!(
            first.avatar,
            "https://yt3.ggpht.com/qeOPL5VD3HyYtB2IR45AamePTTlAPLAVMIJR1gnqB8-RB5giim7SBLhOz2NRYZx-CeBAF3wp=s176-c-k-c0x00ffffff-no-rj-mo"
        );
        assert_eq!(first.subscribers, 111_000);
        // The snippet's three runs joined; YouTube ends it with a no-break space and dots.
        assert_eq!(
            first.description,
            "We're building libraries and tools in the Rust programming language! The streams are intended for users who are already\u{a0}..."
        );
        // A channel without a description.
        assert_eq!(page.items[1].name, "Rust Programming Language");
        assert_eq!(page.items[1].description, "");
        assert_eq!(page.items[1].subscribers, 70_700);
        assert_eq!(page.items[2].subscribers, 7_430);
        assert!(page.next.is_some_and(|token| token.starts_with("EvkFEhBydXN0")));
    }

    /// Two of the three are "courses", which is what YouTube calls a playlist
    /// its owner marked as lessons.
    #[test]
    fn reads_playlist_results() {
        let page = playlists(&fixture("search_playlists.json")).expect("playlists");
        let ids: Vec<&str> = page.items.iter().map(|playlist| playlist.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "PLO5VPQH6OWdXR8NlZt0jRbC39W_IyzS-v",
                "PLai5B987bZ9CoVR-QEIN9foz4QCJ0H2Y8",
                "PLqbS7AVVErFiWDOAVrPt7aYmnuuOLYvOa"
            ]
        );
        let first = &page.items[0];
        assert_eq!(first.title, "Learn Rust");
        assert_eq!(first.channel_name, "Smart Contract Programmer");
        assert_eq!(first.channel_id, "UCJWh7F3AFyQ_x01VKzr9eyA");
        assert_eq!(first.video_count, 64);
        assert_eq!(
            first.thumbnail,
            "https://i.ytimg.com/vi/wq56EAYZqGg/hq720.jpg?sqp=-oaymwEXCOgCEMoBSFryq4qpAwkIARUAAIhCGAE=&rs=AOn4CLDlHqQb5d2UGCUXyUDWOxhMfMxbcw"
        );
        assert_eq!(page.items[1].title, "The Rust Lang Book");
        assert_eq!(page.items[1].channel_name, "Let's Get Rusty");
        assert_eq!(page.items[1].video_count, 44);
        assert_eq!(page.items[2].video_count, 15);
        assert!(page.next.is_some_and(|token| token.starts_with("EusHEhBydXN0")));
    }

    /// `search_videos_more.json` is what the token in `search_videos.json`
    /// loaded.
    #[test]
    fn a_next_page_adds_videos_without_repeating_the_first_page() {
        let first = videos(&fixture("search_videos.json"), NOW).expect("the first page");
        let more = videos(&fixture("search_videos_more.json"), NOW).expect("the next page");
        let ids = |page: &Page<VideoCard>| page.items.iter().map(|card| card.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&first), ["5C_HPTJg5ek", "0y6RKiIk6cs", "rQ_J9WH6CGk"]);
        assert_eq!(ids(&more), ["2hXNd6x9sZs", "CLMOAn8fLnM", "S6qI4bYRM20"]);
        let card = &more.items[0];
        assert_eq!(card.title, "How to Learn Rust");
        assert_eq!(card.channel_name, "No Boilerplate");
        assert_eq!(card.duration, 10 * 60 + 36);
        assert_eq!(card.views, 732_890);
        assert_eq!(card.published, "3 years ago");

        let mut all = ids(&first);
        all.extend(ids(&more));
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 6);

        // Each page carries the token for the one after it.
        assert!(first.next.as_deref().is_some_and(|token| token.starts_with("Eq4DEhlydXN0")));
        assert!(more.next.is_some());
        assert_ne!(more.next, first.next);
    }

    #[test]
    fn a_page_of_unknown_results_is_an_error_and_an_empty_one_is_not() {
        let page = renamed("search_channels.json", "channelRenderer", "channelCardRenderer");
        assert_eq!(channels(&page).err().as_deref(), Some("YouTube changed this page"));
        let page = renamed("search_playlists.json", "lockupViewModel", "lockupCardViewModel");
        assert_eq!(playlists(&page).err().as_deref(), Some("YouTube changed this page"));

        // A search that found nothing.
        let empty = fixture("search_empty.json");
        let page = channels(&empty).expect("channels");
        assert!(page.items.is_empty() && page.next.is_none());
        let page = playlists(&empty).expect("playlists");
        assert!(page.items.is_empty() && page.next.is_none());
    }

    #[test]
    fn reads_search_terms() {
        let answer = fixture("suggest.json");
        assert_eq!(
            parse_terms(&answer, "rust prog"),
            [
                "rust programming language",
                "rust programming",
                "rust programming language book",
                "rust programming book",
                "rust programming language examples",
                "rust programming language tutorial",
                "rust programming language what is it used for"
            ]
        );
        // What was typed is not offered back.
        let terms = parse_terms(&answer, " Rust Programming ");
        assert_eq!(terms[..2], ["rust programming language", "rust programming language book"]);
        assert_eq!(terms.len(), 7);
    }

    #[test]
    fn encodes_a_query_for_an_address() {
        assert_eq!(encode("rust & c++ ñ"), "rust+%26+c%2B%2B+%C3%B1");
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_search() {
        let youtube = YouTube::new();
        let found = youtube.search("rust programming").await.expect("a search");
        assert!(!found.results.videos.is_empty());
        assert!(!found.results.channels.is_empty());
        assert!(!found.results.playlists.is_empty());
        let token = found.next.expect("a token for more videos");
        let more = youtube.search_videos_more(&token).await.expect("more videos");
        assert!(!more.items.is_empty());

        let (terms, channels) = youtube.suggest("rust prog").await;
        assert!(!terms.is_empty());
        assert!(!channels.is_empty() && channels.len() <= 6);
        println!(
            "search: {} videos, {} channels, {} playlists, {} more videos, {} terms, {} suggested channels",
            found.results.videos.len(),
            found.results.channels.len(),
            found.results.playlists.len(),
            more.items.len(),
            terms.len(),
            channels.len()
        );
    }
}
