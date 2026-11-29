// SPDX-License-Identifier: AGPL-3.0-or-later
//! A playlist someone else made: its name, its owner and its videos.

use crate::parse::{cards, continuation, find, owner, unix_now};
use crate::{Page, RemotePlaylist, VideoCard, YouTube, is_playlist_id};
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

fn parse_playlist(page: &Value, id: &str, now: i64) -> Result<PlaylistPage, String> {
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
    };
    // The token for the next videos ends the section that lists them. The
    // page can hold another one after that section, even when the playlist
    // fits on one page, and following that one returns nothing.
    let next = find(page, "itemSectionRenderer").and_then(continuation);
    Ok(PlaylistPage { playlist, next })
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
