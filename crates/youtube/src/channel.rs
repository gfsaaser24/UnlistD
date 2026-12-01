// SPDX-License-Identifier: AGPL-3.0-or-later
//! A channel's page: who it is, its uploads, newest first, and its podcasts.
//!
//! A channel that has podcasts has a Podcasts tab, as checked anonymously on
//! 2026-12-01 against channels with one podcast, with two, and with none. The
//! tab lists the channel's podcasts as search lists them, each a playlist
//! marked `LOCKUP_CONTENT_TYPE_PODCAST` with its cover and "N episodes", but
//! without the channel on each entry. Asked for on a channel without the tab,
//! YouTube answers with the channel's Home tab.

use crate::parse::{CHANGED, cards, continuation, find, holds_entries, largest_image, parse_count, text, unix_now, walk};
use crate::search::playlist_card;
use crate::{ChannelCard, ChannelSummary, Page, PodcastCard, VideoCard, YouTube, is_channel_id};
use serde_json::{Value, json};

/// What selects the "Videos" tab of a channel, which lists its uploads.
const UPLOADS: &str = "EgZ2aWRlb3PyBgQKAjoA";

/// What selects the "Podcasts" tab of a channel.
const PODCASTS: &str = "Eghwb2RjYXN0c_IGBQoDugEA";

/// A channel and the first page of its uploads.
#[derive(Clone, Debug)]
pub struct ChannelPage {
    pub channel: ChannelSummary,
    /// Loads older uploads, through [`YouTube::channel_more`].
    pub next: Option<String>,
}

impl YouTube {
    pub async fn channel(&self, id: &str) -> Result<ChannelPage, String> {
        if !is_channel_id(id) {
            return Err("Invalid channel id".into());
        }
        let page = self.call("browse", json!({ "browseId": id, "params": UPLOADS })).await?;
        parse_channel(&page, id, unix_now())
    }

    /// The podcasts on a channel's Podcasts tab, in the channel's order; none
    /// for a channel without the tab. Only the tab's first page is read: no
    /// channel checked had more podcasts than it holds.
    pub async fn channel_podcasts(&self, id: &str) -> Result<Vec<PodcastCard>, String> {
        if !is_channel_id(id) {
            return Err("Invalid channel id".into());
        }
        let page = self.call("browse", json!({ "browseId": id, "params": PODCASTS })).await?;
        parse_podcasts(&page, id)
    }

    /// The uploads after a page of them. `channel` is whose they are: a
    /// channel's own page does not repeat its id, name and avatar on each
    /// video, so they are put on the cards from here.
    pub async fn channel_more(&self, channel: &ChannelCard, token: &str) -> Result<Page<VideoCard>, String> {
        if !is_channel_id(&channel.id) {
            return Err("Invalid channel id".into());
        }
        older_uploads(&self.call("browse", json!({ "continuation": token })).await?, channel, unix_now())
    }
}

fn parse_channel(page: &Value, id: &str, now: i64) -> Result<ChannelPage, String> {
    // Every kind of channel page describes the channel here, whatever its
    // header looks like. The page of a channel that is gone does not.
    let about = find(page, "channelMetadataRenderer").unwrap_or(&Value::Null);
    let name = about["title"].as_str().unwrap_or_default();
    if name.is_empty() {
        return Err("Channel unavailable".into());
    }
    let (avatar, banner, subscribers) = header(page);
    let (mut videos, next) = uploads(page, now)?;
    sign(&mut videos, id, name, &avatar);
    let mut has_podcasts = false;
    walk(page, &mut |object| {
        has_podcasts |= object.get("tabRenderer").is_some_and(|tab| tab["endpoint"]["browseEndpoint"]["params"] == PODCASTS);
    });
    let channel = ChannelSummary {
        id: id.to_owned(),
        name: name.to_owned(),
        avatar,
        banner,
        subscribers,
        description: about["description"].as_str().unwrap_or_default().to_owned(),
        videos,
        has_podcasts,
    };
    Ok(ChannelPage { channel, next })
}

/// The podcasts of the Podcasts tab, each with the channel put on it, since
/// a channel's own page leaves it off. Entries none of which can be read are
/// a page YouTube changed, not a channel without podcasts.
fn parse_podcasts(page: &Value, id: &str) -> Result<Vec<PodcastCard>, String> {
    let Some(tab) = shown_tab(page, PODCASTS)? else { return Ok(Vec::new()) };
    let name = find(page, "channelMetadataRenderer").and_then(|about| about["title"].as_str()).unwrap_or_default();
    let mut podcasts = Vec::new();
    let mut readable = false;
    walk(&tab["content"], &mut |object| {
        let Some(lockup) = object.get("lockupViewModel") else { return };
        let Some(card) = playlist_card(lockup) else { return };
        readable = true;
        if lockup["contentType"] == "LOCKUP_CONTENT_TYPE_PODCAST" {
            podcasts.push(PodcastCard { channel_id: id.to_owned(), channel_name: name.to_owned(), ..card.into() });
        }
    });
    if !readable && holds_entries(&tab["content"]) {
        return Err(CHANGED.into());
    }
    Ok(podcasts)
}

fn older_uploads(page: &Value, channel: &ChannelCard, now: i64) -> Result<Page<VideoCard>, String> {
    let mut items = cards(page, now)?;
    sign(&mut items, &channel.id, &channel.name, &channel.avatar);
    Ok(Page { items, next: continuation(page) })
}

/// Avatar, banner and subscriber count, from the page header or from the
/// header it replaced.
fn header(page: &Value) -> (String, String, u64) {
    let Some(model) = find(page, "pageHeaderViewModel") else {
        let old = find(page, "c4TabbedHeaderRenderer").unwrap_or(&Value::Null);
        return (
            largest_image(&old["avatar"]["thumbnails"]),
            old["banner"]["thumbnails"][0]["url"].as_str().unwrap_or_default().to_owned(),
            text(&old["subscriberCountText"]).and_then(|count| parse_count(&count)).unwrap_or(0),
        );
    };
    // The lines under the name: "@RickAstleyYT", then "4.56M subscribers • 443 videos".
    let mut subscribers = None;
    walk(&model["metadata"], &mut |object| {
        let part = object.get("content").and_then(Value::as_str).filter(|part| part.contains("subscriber"));
        subscribers = subscribers.or(part.and_then(parse_count));
    });
    (
        largest_image(&model["image"]["decoratedAvatarViewModel"]["avatar"]["avatarViewModel"]["image"]["sources"]),
        // The narrowest banner is already wider than the page shows it.
        model["banner"]["imageBannerViewModel"]["image"]["sources"][0]["url"].as_str().unwrap_or_default().to_owned(),
        subscribers.unwrap_or(0),
    )
}

/// The videos of the uploads tab, and the token for older ones.
///
/// A channel without uploads has no such tab, and YouTube answers with the
/// channel's Home tab instead. That one shows other channels' videos, so only
/// the tab that was asked for is read.
fn uploads(page: &Value, now: i64) -> Result<(Vec<VideoCard>, Option<String>), String> {
    let Some(tab) = shown_tab(page, UPLOADS)? else { return Ok((Vec::new(), None)) };
    Ok((cards(&tab["content"], now)?, continuation(&tab["content"])))
}

/// The tab the page shows, when it is the one `params` selects; `None` when
/// YouTube shows another one because the channel has no such tab.
fn shown_tab<'a>(page: &'a Value, params: &str) -> Result<Option<&'a Value>, String> {
    let mut wanted = None;
    let mut any_shown = false;
    walk(page, &mut |object| {
        let shown = object.get("tabRenderer").filter(|tab| tab["selected"] == true);
        any_shown |= shown.is_some();
        wanted = wanted.or(shown.filter(|tab| tab["endpoint"]["browseEndpoint"]["params"] == params));
    });
    // Some tab is always shown. A page without one is a page YouTube changed,
    // not a channel without the tab.
    if !any_shown {
        return Err(CHANGED.into());
    }
    Ok(wanted)
}

/// Puts the channel on its own uploads.
fn sign(cards: &mut [VideoCard], id: &str, name: &str, avatar: &str) {
    for card in cards {
        card.channel_id = id.to_owned();
        card.channel_name = name.to_owned();
        card.channel_avatar = avatar.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use serde_json::json;

    /// Shortly after the fixtures were captured, on 2026-11-29.
    const NOW: i64 = 1_795_990_000;
    const RICK: &str = "UCuAXFkgsw1L7xaCfnd5JJOw";
    const AVATAR: &str =
        "https://yt3.googleusercontent.com/_ShEGOdg-t5YGJse14Ooq6FYBZqX_QSlhaTNjG06miYusm5lWm1UroLyVxnYtahADfRTVLtuVQ=s160-c-k-c0x00ffffff-no-rj";
    const BANNER: &str = "https://yt3.googleusercontent.com/pi1YBgcetxpQG-xtEKHBLwe3nUxoo-cT1AKYfqLxh8krCgnkpZZM5zOtP2VlFfSFnRFi8EyA=w1060-fcrop64=1,00005a57ffffa5a8-k-c0xffffffff-no-nd-rj";

    fn ids(cards: &[VideoCard]) -> Vec<&str> {
        cards.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn reads_a_channel_page() {
        let page = fixture("channel.json");
        let found = parse_channel(&page, RICK, NOW).expect("a channel");
        let channel = &found.channel;
        assert_eq!(channel.id, RICK);
        assert_eq!(channel.name, "Rick Astley");
        assert_eq!(channel.avatar, AVATAR);
        assert_eq!(channel.banner, BANNER);
        assert_eq!(channel.subscribers, 4_560_000);
        assert_eq!(
            channel.description,
            "Rick Astley’s Swinging Christmas 2026 🎄 Dec 9th, Royal Albert Hall. SOLD OUT ❤️\n"
        );

        assert_eq!(channel.videos.len(), 30);
        let first = &channel.videos[0];
        assert_eq!(first.id, "4uPCwfHYAlk");
        assert_eq!(first.title, "Rick Astley - Hold Me In Your Arms (Lyric Video)");
        assert_eq!(first.duration, 4 * 60 + 37);
        assert_eq!(first.views, 16_000);
        assert_eq!(first.published, "3 days ago");
        assert_eq!(channel.videos[29].id, "DSIaExtrG9k");
        // The page does not repeat the channel on each of its own videos.
        for card in &channel.videos {
            assert_eq!((card.channel_id.as_str(), card.channel_name.as_str()), (RICK, "Rick Astley"), "{}", card.id);
            assert_eq!(card.channel_avatar, AVATAR, "{}", card.id);
        }

        // The token after the thirty videos.
        let expected = &page["contents"]["twoColumnBrowseResultsRenderer"]["tabs"][1]["tabRenderer"]["content"]
            ["richGridRenderer"]["contents"][30]["continuationItemRenderer"]["continuationEndpoint"]
            ["continuationCommand"]["token"];
        assert!(expected.as_str().is_some_and(|token| token.starts_with("4qmFsgK5CxIY")));
        assert_eq!(found.next.as_deref(), expected.as_str());
    }

    /// `channel_more.json` is what the token in `channel.json` loaded.
    #[test]
    fn reads_older_uploads() {
        let first = parse_channel(&fixture("channel.json"), RICK, NOW).expect("a channel");
        let owner =
            ChannelCard { id: RICK.into(), name: "Rick Astley".into(), avatar: AVATAR.into(), ..Default::default() };
        let more = older_uploads(&fixture("channel_more.json"), &owner, NOW).expect("older uploads");
        assert_eq!(ids(&more.items), ["7l5xyRDXOZg", "7dyMnwKPTAg", "-2BFZsiVejU"]);
        assert!(ids(&more.items).iter().all(|id| !ids(&first.channel.videos).contains(id)));
        let card = &more.items[0];
        assert_eq!(card.title, "Rick Astley - Blue Sky (Official Audio)");
        assert_eq!(card.duration, 3 * 60 + 18);
        assert_eq!(card.views, 48_000);
        assert_eq!((card.channel_id.as_str(), card.channel_name.as_str()), (RICK, "Rick Astley"));
        assert_eq!(card.channel_avatar, AVATAR);
        assert!(more.next.as_deref().is_some_and(|token| token.starts_with("4qmFsgLzHBIY")));
        assert_ne!(more.next, first.next);
    }

    /// YouTube's own "Music" channel uploads nothing. Asked for its uploads,
    /// YouTube answers with its Home tab, which shows other channels' videos.
    #[test]
    fn a_channel_without_uploads_has_none() {
        let page = fixture("channel_no_uploads.json");
        let shown = crate::parse::videos(&page, NOW).expect("the videos on the page");
        assert_eq!(shown.len(), 2);

        let found = parse_channel(&page, "UC-9-kyTW8ZkZNDHQJ6FgpwQ", NOW).expect("a channel");
        assert_eq!(found.channel.name, "Music");
        assert!(found.channel.description.starts_with("Visit the YouTube Music Channel"));
        assert!(found.channel.videos.is_empty());
        assert_eq!(found.next, None);
    }

    /// A page without a selected tab is not a channel without uploads.
    #[test]
    fn a_page_without_tabs_is_an_error() {
        let text = crate::fixture_text("channel.json").replace("\"tabRenderer\"", "\"tabViewModel\"");
        let page: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(parse_channel(&page, RICK, NOW).err().as_deref(), Some("YouTube changed this page"));
    }

    #[test]
    fn a_terminated_channel_is_an_error() {
        let page = fixture("channel_terminated.json");
        assert!(page.to_string().contains("This account has been terminated"));
        assert_eq!(parse_channel(&page, "UCvsye7V9psc-APX6wV1twLg", NOW).err().as_deref(), Some("Channel unavailable"));
    }

    /// The header YouTube used before the current one. It no longer sends it
    /// for a channel that exists (a terminated channel still gets a bare one,
    /// see `channel_terminated.json`), so this one is written out by hand in
    /// the form it had.
    #[test]
    fn reads_the_older_header() {
        let mut page = fixture("channel.json");
        page["header"] = json!({ "c4TabbedHeaderRenderer": {
            "channelId": RICK,
            "title": "Rick Astley",
            "avatar": { "thumbnails": [
                { "url": "https://yt3.googleusercontent.com/a=s48", "width": 48, "height": 48 },
                { "url": "https://yt3.googleusercontent.com/a=s176", "width": 176, "height": 176 }
            ] },
            "banner": { "thumbnails": [
                { "url": "https://yt3.googleusercontent.com/b=w1060", "width": 1060, "height": 175 },
                { "url": "https://yt3.googleusercontent.com/b=w2120", "width": 2120, "height": 351 }
            ] },
            "subscriberCountText": { "simpleText": "4.56M subscribers" }
        } });
        let channel = parse_channel(&page, RICK, NOW).expect("a channel").channel;
        assert_eq!(channel.name, "Rick Astley");
        assert_eq!(channel.avatar, "https://yt3.googleusercontent.com/a=s176");
        assert_eq!(channel.banner, "https://yt3.googleusercontent.com/b=w1060");
        assert_eq!(channel.subscribers, 4_560_000);
        assert_eq!(channel.videos.len(), 30);
    }

    const ROGAN: &str = "UCzQUP1qoWDoEbmsQxvdjxgQ";

    #[test]
    fn the_podcasts_tab_lists_the_channels_podcasts_with_the_channel_on_each() {
        let podcasts = parse_podcasts(&fixture("channel_podcasts.json"), ROGAN).expect("podcasts");
        let ids: Vec<&str> = podcasts.iter().map(|podcast| podcast.id.as_str()).collect();
        assert_eq!(ids, ["PLk1Sqn_f33KuWf3tW9BBe_4TP7x8l0m3T", "PLk1Sqn_f33KuU_aJDvMPPAy_SoxXTt_ub"]);
        let first = &podcasts[0];
        assert_eq!(first.title, "The Joe Rogan Experience");
        assert_eq!(first.episode_count, 2607);
        assert!(first.cover.starts_with("https://i.ytimg.com/pl_c/PLk1Sqn_f33KuWf3tW9BBe_4TP7x8l0m3T/studio_square"));
        // The tab's entries do not name the channel; the page does.
        assert!(podcasts.iter().all(|podcast| podcast.channel_id == ROGAN && podcast.channel_name == "PowerfulJRE"));
    }

    /// Asked for the Podcasts tab, YouTube shows this channel's Home tab.
    #[test]
    fn a_channel_without_a_podcasts_tab_has_no_podcasts() {
        let podcasts = parse_podcasts(&fixture("channel_podcasts_none.json"), RICK).expect("an answer");
        assert!(podcasts.is_empty());
    }

    #[test]
    fn a_podcasts_tab_whose_entries_cannot_be_read_is_changed() {
        let text = crate::fixture_text("channel_podcasts.json").replace("\"lockupViewModel\"", "\"lockupCardViewModel\"");
        let page: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(parse_podcasts(&page, ROGAN).err().as_deref(), Some(CHANGED));
    }

    #[test]
    fn a_podcasts_page_without_tabs_is_an_error() {
        assert_eq!(parse_podcasts(&json!({ "contents": {} }), ROGAN).err().as_deref(), Some(CHANGED));
    }

    #[test]
    fn a_channel_page_says_whether_the_channel_has_a_podcasts_tab() {
        let with = parse_channel(&fixture("channel_podcasts.json"), ROGAN, NOW).expect("a channel");
        assert!(with.channel.has_podcasts);
        let without = parse_channel(&fixture("channel_podcasts_none.json"), RICK, NOW).expect("a channel");
        assert!(!without.channel.has_podcasts);
    }

    #[tokio::test]
    async fn refuses_a_malformed_podcasts_channel_id() {
        let youtube = YouTube::new();
        assert_eq!(youtube.channel_podcasts("UC/../x").await.err().as_deref(), Some("Invalid channel id"));
    }

    #[tokio::test]
    async fn refuses_a_malformed_channel_id() {
        let youtube = YouTube::new();
        assert_eq!(youtube.channel("UC/../../../../../../etc").await.err().as_deref(), Some("Invalid channel id"));
        let owner = ChannelCard { id: "@rick".into(), ..Default::default() };
        assert_eq!(youtube.channel_more(&owner, "token").await.err().as_deref(), Some("Invalid channel id"));
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_channel() {
        let youtube = YouTube::new();
        let found = youtube.channel(RICK).await.expect("a channel");
        let channel = &found.channel;
        assert_eq!(channel.name, "Rick Astley");
        assert!(channel.subscribers > 1_000_000);
        assert!(!channel.avatar.is_empty() && !channel.banner.is_empty());
        assert!(!channel.videos.is_empty());
        assert!(channel.videos.iter().all(|card| card.channel_id == RICK));
        let owner = ChannelCard {
            id: channel.id.clone(),
            name: channel.name.clone(),
            avatar: channel.avatar.clone(),
            ..Default::default()
        };
        let token = found.next.expect("a token for older uploads");
        let more = youtube.channel_more(&owner, &token).await.expect("older uploads");
        assert!(!more.items.is_empty());
        println!(
            "channel: {}, {} subscribers, {} uploads, {} older",
            channel.name,
            channel.subscribers,
            channel.videos.len(),
            more.items.len()
        );
    }
}
