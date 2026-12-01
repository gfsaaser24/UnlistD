// SPDX-License-Identifier: AGPL-3.0-or-later
//! A playlist someone else made: its name, its owner and its videos.

use crate::parse::{cards, continuation, find, owner, parse_count, unix_now, walk};
use crate::{Page, PodcastInfo, RemotePlaylist, VideoCard, YouTube, is_playlist_id};
use serde_json::{Value, json};

/// A playlist and the first page of its videos, a hundred at most.
#[derive(Clone, Debug)]
pub struct PlaylistPage {
    pub playlist: RemotePlaylist,
    /// Loads the next videos, through [`YouTube::playlist_more`].
    pub next: Option<String>,
}

impl YouTube {
    pub async fn playlist(&self, id: &str) -> Result<PlaylistPage, String> {
        if !is_playlist_id(id) {
            return Err("Invalid playlist id".into());
        }
        let page = self.call("browse", json!({ "browseId": format!("VL{id}") })).await?;
        parse_playlist(&page, id, unix_now())
    }

    pub async fn playlist_more(&self, token: &str) -> Result<Page<VideoCard>, String> {
        next_page(&self.call("browse", json!({ "continuation": token })).await?, unix_now())
    }
}

pub(crate) fn parse_playlist(page: &Value, id: &str, now: i64) -> Result<PlaylistPage, String> {
    // A playlist that is private, deleted or never existed has no title.
    let title = find(page, "playlistMetadataRenderer").and_then(|about| about["title"].as_str()).unwrap_or_default();
    if title.is_empty() {
        return Err("Playlist unavailable".into());
    }
    let owner = owner(page);
    let videos = cards(page, now)?;
    let playlist = RemotePlaylist {
        id: id.to_owned(),
        title: title.to_owned(),
        channel_id: owner.id,
        channel_name: owner.name,
        // A playlist is pictured by its first video.
        thumbnail: videos.first().map(|video| video.thumbnail.clone()).unwrap_or_default(),
        videos,
        podcast: podcast_info(page),
    };
    // The token for the next videos ends the section that lists them. The
    // page can hold another one after that section, even when the playlist
    // fits on one page, and following that one returns nothing.
    let next = find(page, "itemSectionRenderer").and_then(continuation);
    Ok(PlaylistPage { playlist, next })
}

/// What the page's header says when the playlist is a podcast: its second
/// line reads "Podcast • 459 episodes • Updated 5 days ago" where an ordinary
/// playlist's reads "Playlist • 44 videos". Every request asks in English.
fn podcast_info(page: &Value) -> Option<PodcastInfo> {
    let header = find(page, "pageHeaderViewModel")?;
    let mut parts = Vec::new();
    walk(&header["metadata"], &mut |object| {
        if let Some(text) = object.get("text").and_then(|text| text["content"].as_str()) {
            parts.push(text);
        }
    });
    if !parts.contains(&"Podcast") {
        return None;
    }
    let episodes = parts.iter().find(|part| part.ends_with(" episodes") || part.ends_with(" episode"));
    let cover = find(header, "contentPreviewImageViewModel")
        .and_then(|image| image["image"]["sources"].as_array())
        .and_then(|sources| sources.last())
        .and_then(|source| source["url"].as_str())
        .unwrap_or_default();
    let description = find(page, "playlistMetadataRenderer")
        .and_then(|about| about["description"].as_str())
        .or_else(|| header["description"]["descriptionPreviewViewModel"]["description"]["content"].as_str())
        .unwrap_or_default();
    Some(PodcastInfo {
        cover: cover.to_owned(),
        description: description.trim().to_owned(),
        episode_count: episodes.and_then(|part| parse_count(part)).unwrap_or(0) as i64,
    })
}

fn next_page(page: &Value, now: i64) -> Result<Page<VideoCard>, String> {
    Ok(Page { items: cards(page, now)?, next: continuation(page) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::parse::continuation;

    /// Shortly after the fixtures were captured, on 2026-11-29.
    const NOW: i64 = 1_795_990_000;

    fn ids(cards: &[VideoCard]) -> Vec<&str> {
        cards.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn reads_a_hundred_videos_and_the_token_for_more() {
        let page = fixture("playlist_100.json");
        let found = parse_playlist(&page, "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI", NOW).expect("a playlist");
        let playlist = &found.playlist;
        assert_eq!(playlist.id, "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI");
        assert_eq!(playlist.title, "Popular Music Videos");
        assert_eq!(playlist.channel_name, "Music");
        assert_eq!(playlist.channel_id, "UC-9-kyTW8ZkZNDHQJ6FgpwQ");
        assert_eq!(playlist.thumbnail, "https://i.ytimg.com/vi/fOT0BUpITw8/mqdefault.jpg");

        assert_eq!(playlist.videos.len(), 100);
        let first = &playlist.videos[0];
        assert_eq!(first.id, "fOT0BUpITw8");
        assert_eq!(first.title, "BELLAKEO (Video Oficial) - Peso Pluma, Anitta");
        assert_eq!(first.channel_name, "Peso Pluma");
        assert_eq!(first.channel_id, "UCzrM_068Odho89mTRrrxqbA");
        assert_eq!(first.duration, 3 * 60 + 55);
        assert_eq!(first.views, 783_000_000);
        assert_eq!(playlist.videos[99].id, "L7mSNTMb5sY");

        // The token in the view-model shape that ends the list of videos.
        let section = &page["contents"]["twoColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]["content"]
            ["sectionListRenderer"]["contents"];
        let expected = &section[0]["itemSectionRenderer"]["contents"][100]["continuationItemViewModel"]
            ["continuationCommand"]["innertubeCommand"]["continuationCommand"]["token"];
        assert!(expected.as_str().is_some_and(|token| token.starts_with("4qmFsgKBARIk")));
        assert_eq!(found.next.as_deref(), expected.as_str());
    }

    /// A playlist that fits on one page still holds a token, after the list
    /// instead of inside it. Following it returns nothing, so it is not offered.
    #[test]
    fn a_one_page_playlist_has_no_next_page() {
        let page = fixture("playlist_one_page.json");
        assert!(continuation(&page).is_some());

        let found = parse_playlist(&page, "PLFs4vir_WsTwEd-nJgVJCZPNL3HALHHpF", NOW).expect("a playlist");
        assert_eq!(found.playlist.title, "The Universe and Space stuff");
        assert_eq!(found.playlist.channel_name, "Kurzgesagt – In a Nutshell");
        assert_eq!(found.playlist.channel_id, "UCsXVk37bltHxD1rDPwtNM8Q");
        assert_eq!(ids(&found.playlist.videos), ["4_aOIA-vyBo", "e-P5IFTqB98", "qPQQwqGWktE"]);
        assert_eq!(found.playlist.videos[0].title, "Three Ways to Destroy the Universe");
        assert_eq!(found.playlist.videos[0].duration, 6 * 60 + 17);
        assert_eq!(found.next, None);
    }

    #[test]
    fn a_podcast_page_says_it_is_one() {
        let page = fixture("playlist_podcast.json");
        let found = parse_playlist(&page, "PLhW2xUEb-B-Y92Q1wVWw6TyMNr4idD-yv", NOW).expect("a podcast");
        let playlist = &found.playlist;
        assert_eq!(playlist.title, "The Mel Robbins Podcast");
        assert_eq!(playlist.channel_name, "Mel Robbins");
        assert_eq!(playlist.channel_id, "UCk2U-Oqn7RXf-ydPqfSxG5g");
        assert_eq!(ids(&playlist.videos), ["M6KFJxYoot0", "N7rShowwYro", "Xc_mWstSM6U"]);
        // Each episode says how long ago it came out; nothing says which way
        // the list runs.
        let ages: Vec<&str> = playlist.videos.iter().map(|video| video.published.as_str()).collect();
        assert_eq!(ages, ["1 day ago", "5 days ago", "10 days ago"]);
        assert!(found.next.is_some());

        let podcast = playlist.podcast.as_ref().expect("a podcast");
        assert_eq!(podcast.episode_count, 459);
        assert!(podcast.cover.contains("/pl_c/PLhW2xUEb-B-Y92Q1wVWw6TyMNr4idD-yv/studio_square_thumbnail.jpg"));
        assert!(podcast.description.starts_with("You can change your life and Mel Robbins will show you how."));
    }

    #[test]
    fn an_ordinary_playlist_is_not_a_podcast() {
        let found = parse_playlist(&fixture("playlist_100.json"), "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI", NOW)
            .expect("a playlist");
        assert_eq!(found.playlist.podcast, None);
    }

    #[test]
    fn reads_the_last_page() {
        let page = next_page(&fixture("playlist_last_page.json"), NOW).expect("a page");
        assert_eq!(ids(&page.items), ["BfPiMLtCC9o", "sT1vd6g9zes", "acCEjUo-I74"]);
        assert_eq!(page.next, None);
    }

    #[test]
    fn a_playlist_that_cannot_be_opened_is_an_error() {
        let page = fixture("playlist_unavailable.json");
        assert!(page.to_string().contains("The playlist does not exist."));
        let found = parse_playlist(&page, "PLaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", NOW);
        assert_eq!(found.err().as_deref(), Some("Playlist unavailable"));
    }

    #[tokio::test]
    async fn refuses_a_malformed_playlist_id() {
        let youtube = YouTube::new();
        assert_eq!(youtube.playlist("PL/../../x").await.err().as_deref(), Some("Invalid playlist id"));
        assert_eq!(youtube.playlist("").await.err().as_deref(), Some("Invalid playlist id"));
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_playlist() {
        let youtube = YouTube::new();
        let found = youtube.playlist("PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI").await.expect("a playlist");
        assert!(!found.playlist.title.is_empty());
        assert_eq!(found.playlist.videos.len(), 100);
        let more = youtube.playlist_more(&found.next.expect("a token for more")).await.expect("more videos");
        assert!(!more.items.is_empty());
        println!(
            "playlist: {} by {}, {} videos, {} more",
            found.playlist.title,
            found.playlist.channel_name,
            found.playlist.videos.len(),
            more.items.len()
        );
    }
}
