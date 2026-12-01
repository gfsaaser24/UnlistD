// SPDX-License-Identifier: AGPL-3.0-or-later
//! Podcasts: a search that finds only them, and a podcast's newest episodes
//! for the app's own feed of the podcasts someone follows.
//!
//! A podcast on YouTube is a playlist its owner marked as one, so its id is a
//! playlist id and its episodes are the playlist's videos. What the anonymous
//! pages give, as checked on 2026-12-01 against a dozen real podcasts (weekly
//! interview shows, a daily news show, shows with hundreds of episodes and one
//! ordered by topic):
//!
//! - A search with the playlists filter returns podcasts beside ordinary
//!   playlists; a podcast's entry says `LOCKUP_CONTENT_TYPE_PODCAST`, has a
//!   square cover and an "N episodes" badge. There is no anonymous podcasts
//!   home page (`FEpodcasts_destination` answers 400).
//! - The playlist's RSS feed exists for podcasts. It holds the first 15
//!   entries of the playlist, in the playlist's order, each with its exact
//!   publish time. That order is the owner's: nearly always newest first, but
//!   not strictly (an episode published on Monday can sit below Wednesday's),
//!   and a few podcasts are ordered by topic. So the episodes are sorted by
//!   their times rather than trusted in place.
//! - The playlist page lists the same order a hundred at a time, with an age
//!   such as "5 days ago" under each episode and no word on which way the list
//!   runs. Its header says "Podcast • 459 episodes", and it has the cover, the
//!   description and the owning channel.
//!
//! The feed reads the RSS first, and the page when the RSS fails, as the
//! subscriptions feed does for a channel. A podcast its owner keeps oldest
//! first, with more than 15 episodes, shows its oldest ones from either
//! source; none of the podcasts checked was ordered that way.

use crate::client::http_status;
use crate::feed::{FEEDS, element, parse_feed};
use crate::parse::{CHANGED, continuation, holds_entries, walk};
use crate::search::{PLAYLISTS, playlist_card};
use crate::{FeedError, Page, PodcastCard, VideoCard, YouTube, is_playlist_id};
use serde_json::{Value, json};
use std::future::Future;

/// How many pages of results one search reads at most while every result on
/// them is an ordinary playlist.
pub const PODCAST_SEARCH_PAGES: usize = 3;

/// How many episodes of the playlist page the feed keeps, when it has to read
/// the page: as many as it would ever show of one podcast.
const PAGE_EPISODES: usize = 30;

/// A podcast's newest episodes, newest first.
#[derive(Clone, Debug)]
pub struct PodcastFeed {
    pub episodes: Vec<VideoCard>,
    /// True when the times came from the RSS feed. From the playlist page they
    /// were worked out from ages such as "5 days ago", and an episode without
    /// one has a time of 0 and keeps its place in the playlist.
    pub exact: bool,
}

impl YouTube {
    /// Podcasts only. A page of results that are all ordinary playlists is
    /// not the end of the search, so the next one is read, up to
    /// [`PODCAST_SEARCH_PAGES`] pages in all.
    pub async fn search_podcasts(&self, query: &str) -> Result<Page<PodcastCard>, String> {
        let first = self.call("search", json!({ "query": query, "params": PLAYLISTS })).await?;
        gather(&first, |token| self.call("search", json!({ "continuation": token }))).await
    }

    /// More of a podcast search, from the token the last page returned.
    pub async fn search_podcasts_more(&self, token: &str) -> Result<Page<PodcastCard>, String> {
        let first = self.call("search", json!({ "continuation": token })).await?;
        gather(&first, |token| self.call("search", json!({ "continuation": token }))).await
    }

    /// A podcast's newest episodes: the RSS feed, then the playlist page when
    /// the feed fails. HTTP 429 from either is [`FeedError::Blocked`].
    pub async fn podcast_feed(&self, id: &str) -> Result<PodcastFeed, FeedError> {
        if !is_playlist_id(id) {
            return Err(FeedError::Failed("Invalid playlist id".into()));
        }
        match self.get(&format!("{FEEDS}?playlist_id={id}")).await.and_then(|xml| podcast_rss(&xml)) {
            Ok(episodes) => return Ok(PodcastFeed { episodes, exact: true }),
            Err(error) if http_status(&error) == Some(429) => return Err(FeedError::Blocked),
            Err(_) => {}
        }
        match self.playlist(id).await {
            Ok(page) => Ok(from_page(page.playlist.videos)),
            Err(error) if http_status(&error) == Some(429) => Err(FeedError::Blocked),
            Err(error) => Err(FeedError::Failed(error)),
        }
    }
}

/// The first page that has podcasts on it, reading on while a page has none
/// and says where more are, up to [`PODCAST_SEARCH_PAGES`] pages counting
/// `first`. The token returned continues after the last page read.
async fn gather<F, Fut>(first: &Value, mut more: F) -> Result<Page<PodcastCard>, String>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let mut page = podcasts(first)?;
    let mut read = 1;
    while page.items.is_empty() && read < PODCAST_SEARCH_PAGES {
        let Some(token) = page.next.take() else { break };
        page = podcasts(&more(token).await?)?;
        read += 1;
    }
    Ok(page)
}

/// The podcasts among the results of a playlist search. Ordinary playlists
/// are read and left out; results none of which could be read are a page
/// YouTube changed, not a search that found nothing.
fn podcasts(page: &Value) -> Result<Page<PodcastCard>, String> {
    let mut items = Vec::new();
    let mut readable = false;
    walk(page, &mut |object| {
        let Some(lockup) = object.get("lockupViewModel") else { return };
        let Some(card) = playlist_card(lockup) else { return };
        readable = true;
        if lockup["contentType"] == "LOCKUP_CONTENT_TYPE_PODCAST" {
            items.push(PodcastCard {
                id: card.id,
                title: card.title,
                channel_id: card.channel_id,
                channel_name: card.channel_name,
                cover: card.thumbnail,
                episode_count: card.video_count,
            });
        }
    });
    if !readable && holds_entries(page) {
        return Err(CHANGED.into());
    }
    Ok(Page { items, next: continuation(page) })
}

/// The episodes of a podcast's RSS feed, newest first by their publish times.
/// Every episode carries the channel the feed names, as the channel feed's do.
fn podcast_rss(xml: &str) -> Result<Vec<VideoCard>, String> {
    // The channel is named before the first entry; each entry repeats it.
    let head = xml.split("<entry>").next().unwrap_or_default();
    let channel = element(head, "yt:channelId").unwrap_or_default();
    let mut episodes = parse_feed(xml, channel)?;
    episodes.sort_by_key(|card| std::cmp::Reverse(card.published_unix));
    Ok(episodes)
}

/// The first episodes of the playlist page, newest first by their ages. The
/// sort is stable, so episodes of the same age, and those without one, keep
/// the playlist's order.
fn from_page(mut episodes: Vec<VideoCard>) -> PodcastFeed {
    episodes.truncate(PAGE_EPISODES);
    episodes.sort_by_key(|card| std::cmp::Reverse(card.published_unix));
    PodcastFeed { episodes, exact: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, fixture_text};
    use std::cell::Cell;

    /// Shortly after the fixtures were captured, on 2026-12-01.
    const NOW: i64 = 1_796_140_000;

    fn ids(page: &Page<PodcastCard>) -> Vec<&str> {
        page.items.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn a_podcast_search_keeps_podcasts_and_drops_ordinary_playlists() {
        // Five results: three podcasts and two playlists that only have
        // "podcast" in their names.
        let page = podcasts(&fixture("search_podcasts.json")).expect("podcasts");
        assert_eq!(
            ids(&page),
            [
                "PLhW2xUEb-B-Y92Q1wVWw6TyMNr4idD-yv",
                "PLhKmHfWT5YmIlx6cUNKD_llMUmZCila_E",
                "PLflZOuX0bvC-YrLTNm1iWJFz0tNXAqFln"
            ]
        );
        let first = &page.items[0];
        assert_eq!(first.title, "The Mel Robbins Podcast");
        assert_eq!(first.channel_name, "Mel Robbins");
        assert_eq!(first.channel_id, "UCk2U-Oqn7RXf-ydPqfSxG5g");
        assert_eq!(first.episode_count, 459);
        // The square cover the owner chose, not an episode's thumbnail.
        assert!(first.cover.starts_with("https://i.ytimg.com/pl_c/PLhW2xUEb-B-Y92Q1wVWw6TyMNr4idD-yv/studio_square"));
        assert_eq!(page.items[1].title, "The Joe Budden Podcast");
        assert_eq!(page.items[1].channel_name, "Joe Budden TV");
        assert!(page.items[1].episode_count > 900);
        assert!(page.next.is_some_and(|token| token.starts_with("Ev4HEgdwb2RjYXN0")));
    }

    #[test]
    fn a_next_page_of_podcasts_reads_like_the_first() {
        let page = podcasts(&fixture("search_podcasts_more.json")).expect("podcasts");
        // The middle result is an ordinary playlist.
        assert_eq!(ids(&page), ["PLO79iP69FaZPKaMDoSPAtGdoa3wd3lp9n", "PLmhKTejvqnoOrQOcTY-pxN00BOZTGSWc3"]);
        assert_eq!(page.items[0].title, "The Chernobyl Podcast | HBO");
        assert_eq!(page.items[0].channel_name, "HBO");
        assert!(page.next.is_some());
    }

    #[tokio::test]
    async fn a_page_of_ordinary_playlists_asks_for_the_next_one() {
        let only_playlists = fixture("search_podcasts_playlists_only.json");
        let first = podcasts(&only_playlists).expect("a page");
        assert!(first.items.is_empty());
        let token = first.next.clone().expect("a token");

        let asked = Cell::new(Vec::new());
        let found = gather(&only_playlists, |token| {
            let mut tokens = asked.take();
            tokens.push(token);
            asked.set(tokens);
            async { Ok(fixture("search_podcasts_more.json")) }
        })
        .await
        .expect("podcasts");
        assert_eq!(asked.take(), [token]);
        assert_eq!(found.items.len(), 2);
        // The token continues after the page that had the podcasts.
        let more = podcasts(&fixture("search_podcasts_more.json")).expect("a page").next;
        assert_eq!(found.next, more);
    }

    #[tokio::test]
    async fn a_search_without_podcasts_stops_after_three_pages() {
        let only_playlists = fixture("search_podcasts_playlists_only.json");
        let asked = Cell::new(0);
        let found = gather(&only_playlists, |_| {
            asked.set(asked.get() + 1);
            async { Ok(fixture("search_podcasts_playlists_only.json")) }
        })
        .await
        .expect("an answer");
        // The first page and two more.
        assert_eq!(asked.get(), PODCAST_SEARCH_PAGES - 1);
        assert!(found.items.is_empty());
        // Where to go on from, rather than an end that is not one.
        assert!(found.next.is_some());
    }

    #[tokio::test]
    async fn a_page_with_podcasts_asks_for_nothing_more() {
        let asked = Cell::new(0);
        let found = gather(&fixture("search_podcasts.json"), |_| {
            asked.set(asked.get() + 1);
            async { Err("not asked".to_string()) }
        })
        .await
        .expect("podcasts");
        assert_eq!(asked.get(), 0);
        assert_eq!(found.items.len(), 3);
    }

    #[tokio::test]
    async fn a_search_that_found_nothing_is_empty_and_ends() {
        let asked = Cell::new(0);
        let found = gather(&fixture("search_empty.json"), |_| {
            asked.set(asked.get() + 1);
            async { Err("not asked".to_string()) }
        })
        .await
        .expect("an empty page");
        assert_eq!(asked.get(), 0);
        assert!(found.items.is_empty() && found.next.is_none());
    }

    #[test]
    fn a_page_of_results_that_cannot_be_read_is_changed() {
        let text = fixture_text("search_podcasts.json").replace("\"lockupViewModel\"", "\"lockupCardViewModel\"");
        let page: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(podcasts(&page).err().as_deref(), Some(CHANGED));
        // Results whose titles all went missing are the same.
        let text = fixture_text("search_podcasts.json").replace("\"title\":{\"content\"", "\"title\":{\"words\"");
        let page: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(podcasts(&page).err().as_deref(), Some(CHANGED));
    }

    /// The feed lists episode 984 above 985, as the playlist does.
    #[test]
    fn the_rss_feed_gives_episodes_newest_first_with_their_times() {
        let episodes = podcast_rss(&fixture_text("feed_podcast.xml")).expect("episodes");
        let ids: Vec<&str> = episodes.iter().map(|card| card.id.as_str()).collect();
        assert_eq!(ids, ["24S_jeAcmng", "87eWquU1jPg", "IKXLi4EuTzE", "Vn2sCA-_miM"]);
        let times: Vec<i64> = episodes.iter().map(|card| card.published_unix).collect();
        // `date -u -d 2026-11-29T13:00:39Z +%s`, and so on.
        assert_eq!(times, [1_795_957_239, 1_795_698_030, 1_795_352_418, 1_795_093_234]);
        assert_eq!(episodes[0].title, "The Joe Budden Podcast Episode 985 | Nothing With A Nation");
        assert!(episodes.iter().all(|card| card.channel_id == "UC23_r1bpkTWaBltbXsQxysA"));
        assert!(episodes.iter().all(|card| card.channel_name == "Joe Budden TV"));
    }

    #[test]
    fn an_rss_feed_that_is_not_one_is_an_error() {
        assert!(podcast_rss("<html>Before you continue</html>").is_err());
        let renamed = fixture_text("feed_podcast.xml").replace("yt:videoId>", "yt:video>");
        assert_eq!(podcast_rss(&renamed).err().as_deref(), Some(CHANGED));
    }

    /// The page's ages are approximate; an episode without one keeps its place.
    #[test]
    fn the_playlist_page_orders_episodes_by_their_ages() {
        let page = crate::playlist::parse_playlist(&fixture("playlist_podcast.json"), "PLhW2xUEb-B-Y92Q1wVWw6TyMNr4idD-yv", NOW)
            .expect("a podcast");
        let mut videos = page.playlist.videos;
        videos.swap(0, 2);
        let mut undated = videos[1].clone();
        undated.id = "undatedEpis".into();
        undated.published_unix = 0;
        videos.insert(0, undated);
        let feed = from_page(videos);
        assert!(!feed.exact);
        let ids: Vec<&str> = feed.episodes.iter().map(|card| card.id.as_str()).collect();
        assert_eq!(ids, ["M6KFJxYoot0", "N7rShowwYro", "Xc_mWstSM6U", "undatedEpis"]);
        assert_eq!(feed.episodes[0].published_unix, NOW - 86_400);
    }

    #[tokio::test]
    async fn refuses_a_malformed_podcast_id() {
        let youtube = YouTube::new();
        let answer = youtube.podcast_feed("PL/../x").await;
        assert!(matches!(answer, Err(FeedError::Failed(error)) if error == "Invalid playlist id"));
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_podcasts() {
        let youtube = YouTube::new();
        let found = youtube.search_podcasts("technology podcast").await.expect("a search");
        assert!(!found.items.is_empty());
        let feed = youtube.podcast_feed(&found.items[0].id).await.expect("episodes");
        assert!(!feed.episodes.is_empty());
        println!(
            "podcasts: {} found, the first is {} with {} episodes in its feed (exact times: {})",
            found.items.len(),
            found.items[0].title,
            feed.episodes.len(),
            feed.exact
        );
    }
}
