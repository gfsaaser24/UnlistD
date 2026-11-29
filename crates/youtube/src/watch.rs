// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! The watch page of one video.
//!
//! It comes from the `next` endpoint, which describes the page around the
//! player: the video, its channel, what to watch next. It does not say how
//! long the video is; the list the video was opened from does.

use crate::parse::{self, continuation, find, parse_age, parse_count, text, unix_date, unix_now, walk};
use crate::{Chapter, VideoCard, VideoDetail, YouTube, is_video_id};
use serde_json::{Value, json};

/// What a watch page says about its video.
#[derive(Clone, Debug)]
pub struct Watch {
    pub detail: VideoDetail,
    /// YouTube's own chapter list; empty when the video has none.
    pub chapters: Vec<Chapter>,
    /// The token that loads the comments; `None` when the video has none to
    /// load.
    pub comments: Option<String>,
    /// A stream or premiere that has not started.
    pub upcoming: bool,
}

impl YouTube {
    pub async fn video(&self, id: &str) -> Result<Watch, String> {
        if !is_video_id(id) {
            return Err("Invalid video id".into());
        }
        let body = json!({ "videoId": id, "contentCheckOk": true, "racyCheckOk": true });
        parse_watch(&self.call("next", body).await?, id, unix_now())
    }
}

fn parse_watch(page: &Value, id: &str, now: i64) -> Result<Watch, String> {
    // A video that is gone, private or never existed has a page without one.
    let primary = find(page, "videoPrimaryInfoRenderer").ok_or("Video unavailable")?;
    let count = &primary["viewCount"]["videoViewCountRenderer"];
    let viewers = text(&count["viewCount"]).unwrap_or_default();
    // "7 waiting" before a stream starts, "520 watching now" during it.
    let upcoming = viewers.ends_with("waiting");
    let date = text(&primary["dateText"]).unwrap_or_default();
    let age = text(&primary["relativeDateText"]).unwrap_or_default();
    let mut likes = None;
    walk(primary, &mut |object| {
        // The like button reads "like this video along with 733 other people".
        if let Some(label) = object.get("accessibilityText").and_then(Value::as_str)
            && label.contains("along with")
        {
            likes = likes.or_else(|| parse_count(&label[label.find(|c: char| c.is_ascii_digit())?..]));
        }
    });
    let owner = parse::owner(page);
    // Related videos are an extra: when they cannot be read the video still shows.
    let mut related = find(page, "secondaryResults").and_then(|list| parse::cards(list, now).ok()).unwrap_or_default();
    related.retain(|card| card.id != id);

    Ok(Watch {
        detail: VideoDetail {
            card: VideoCard {
                id: id.to_owned(),
                title: text(&primary["title"]).unwrap_or_default(),
                channel_id: owner.id,
                channel_name: owner.name,
                channel_avatar: owner.avatar,
                duration: 0,
                views: if upcoming { 0 } else { parse_count(&viewers).unwrap_or(0) },
                // The exact day when the page gives one, else the rounded age.
                published_unix: parse_date(&date).or_else(|| parse_age(&age, now)).unwrap_or(0),
                published: if age.is_empty() { date } else { age },
                thumbnail: crate::thumbnail(id),
                live: count["isLive"] == true && !upcoming,
            },
            description: find(page, "attributedDescription")
                .and_then(|description| description["content"].as_str())
                .unwrap_or_default()
                .to_owned(),
            likes: likes.unwrap_or(0),
            related,
        },
        chapters: chapters(page),
        comments: comments_token(page),
        upcoming,
    })
}

/// The chapters of the chapter panel, which YouTube fills from the uploader's
/// own list or from the timestamps in the description.
fn chapters(page: &Value) -> Vec<Chapter> {
    let Some(panel) = find(page, "macroMarkersListRenderer") else { return Vec::new() };
    let entries = panel["contents"].as_array().into_iter().flatten();
    entries
        .filter_map(|entry| {
            let chapter = &entry["macroMarkersListItemRenderer"];
            Some(Chapter {
                seconds: chapter["onTap"]["watchEndpoint"]["startTimeSeconds"].as_i64()?,
                title: text(&chapter["title"])?,
            })
        })
        .collect()
}

/// The comments section starts empty, holding the token that fills it. The
/// page has a second one for the comments side panel, further down.
fn comments_token(page: &Value) -> Option<String> {
    let mut token = None;
    walk(page, &mut |object| {
        if token.is_none() && object.get("sectionIdentifier").and_then(Value::as_str) == Some("comment-item-section") {
            token = object.get("contents").and_then(continuation);
        }
    });
    token
}

/// The day at the end of "Oct 25, 2009" or "Premiered May 21, 2024", as
/// midnight UTC in unix seconds.
fn parse_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut words = text.split_whitespace().rev();
    let (year, day, month) = (words.next()?, words.next()?, words.next()?);
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    unix_date(year.parse().ok()?, month, day.trim_end_matches(',').parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    /// Shortly after the fixtures were captured, on 2026-11-29.
    const NOW: i64 = 1_795_990_000;

    fn ids(cards: &[VideoCard]) -> Vec<&str> {
        cards.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn reads_a_watch_page() {
        let watch = parse_watch(&fixture("watch.json"), "dQw4w9WgXcQ", NOW).expect("a watch page");
        let card = &watch.detail.card;
        assert_eq!(card.id, "dQw4w9WgXcQ");
        assert_eq!(card.title, "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)");
        assert_eq!(card.channel_id, "UCuAXFkgsw1L7xaCfnd5JJOw");
        assert_eq!(card.channel_name, "Rick Astley");
        assert_eq!(
            card.channel_avatar,
            "https://yt3.ggpht.com/_ShEGOdg-t5YGJse14Ooq6FYBZqX_QSlhaTNjG06miYusm5lWm1UroLyVxnYtahADfRTVLtuVQ=s176-c-k-c0x00ffffff-no-rj"
        );
        assert_eq!(card.views, 1_842_358_168);
        assert_eq!(card.published, "17 years ago");
        // `date -u -d 2009-10-25 +%s`: the page says "Oct 25, 2009".
        assert_eq!(card.published_unix, 1_256_428_800);
        assert_eq!(card.thumbnail, "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg");
        assert!(!card.live && !watch.upcoming);
        assert_eq!(watch.detail.likes, 19_524_125);

        // The description keeps its line breaks.
        let description = &watch.detail.description;
        assert!(description.starts_with(
            "The official video for “Never Gonna Give You Up” by Rick Astley. \n\nNever: The Autobiography 📚 OUT NOW! \nFollow this link"
        ));
        assert_eq!(description.matches('\n').count(), 56);

        // Eleven videos; the playlist "Dance" between them is not one.
        assert_eq!(
            ids(&watch.detail.related),
            [
                "yPYZpwSpKmA",
                "Hy8kmNEo1i8",
                "lyuFLU2Zqz0",
                "btPJPFnesV4",
                "wPB4p_JpscI",
                "yURRmWtbTbo",
                "6M6samPEMpM",
                "k85mRPqvMbE",
                "NWItxGY5NNk",
                "lDK9QqIzhwk",
                "uq-gYOrU8bA"
            ]
        );
        let related = &watch.detail.related[0];
        assert_eq!(related.title, "Rick Astley - Together Forever (Official Video) [4K Remaster]");
        assert_eq!(related.channel_name, "Rick Astley");
        assert_eq!(related.views, 209_000_000);

        // The page holds two comment tokens. This is the one of the comments
        // under the video; the other fills a side panel.
        assert_eq!(
            watch.comments.as_deref(),
            Some("Eg0SC2RRdzR3OVdnWGNRGAYyJSIRIgtkUXc0dzlXZ1hjUTAAeAJCEGNvbW1lbnRzLXNlY3Rpb24%3D")
        );
        // This video has no chapters.
        assert!(watch.chapters.is_empty());
    }

    #[test]
    fn reads_chapters_from_the_chapter_panel() {
        let watch = parse_watch(&fixture("watch_chapters.json"), "rQ_J9WH6CGk", NOW).expect("a watch page");
        let chapter = |seconds, title: &str| Chapter { seconds, title: title.to_owned() };
        assert_eq!(
            watch.chapters,
            [
                chapter(0, "Chapter 0 Introduction to Rust"),
                chapter(485, "Chapter 0 Install Rust"),
                chapter(566, "Chapter 0 Write first Rust program"),
                chapter(756, "Chapter 0 Cargo package manager"),
            ]
        );
        // A title made of several runs: the hashtags are links.
        assert_eq!(
            watch.detail.card.title,
            "Rust Programming Full Course  | Learn ⚙️ in 2024 | #rustprogramming #rust"
        );
        assert_eq!(watch.detail.card.channel_name, "BekBrace");
        assert_eq!(watch.detail.card.views, 710_877);
        assert_eq!(watch.detail.likes, 14_281);
        assert_eq!(watch.detail.card.published, "2 years ago");
        // `date -u -d 2024-05-21 +%s`: the page says "Premiered May 21, 2024".
        assert_eq!(watch.detail.card.published_unix, 1_716_249_600);
        assert_eq!(
            watch.comments.as_deref(),
            Some("Eg0SC3JRX0o5V0g2Q0drGAYyJSIRIgtyUV9KOVdINkNHazAAeAJCEGNvbW1lbnRzLXNlY3Rpb24%3D")
        );
    }

    /// The same page, read as if it were the page of its first suggestion.
    #[test]
    fn never_lists_the_video_itself_as_related() {
        let watch = parse_watch(&fixture("watch.json"), "yPYZpwSpKmA", NOW).expect("a watch page");
        assert_eq!(watch.detail.related.len(), 10);
        assert!(!ids(&watch.detail.related).contains(&"yPYZpwSpKmA"));
    }

    #[test]
    fn marks_live_and_upcoming_videos() {
        let watch = parse_watch(&fixture("watch_live.json"), "KQhNZQ_Uag8", NOW).expect("a watch page");
        assert!(watch.detail.card.live);
        assert!(!watch.upcoming);
        // "520 watching now"
        assert_eq!(watch.detail.card.views, 520);
        assert_eq!(watch.detail.card.published, "Started streaming on Oct 24, 2026");
        // `date -u -d 2026-10-24 +%s`
        assert_eq!(watch.detail.card.published_unix, 1_792_800_000);
        assert_eq!(watch.detail.likes, 5_032);
        // Its comments are turned off.
        assert_eq!(watch.comments, None);

        let watch = parse_watch(&fixture("watch_upcoming.json"), "W_SDUJKscv8", NOW).expect("a watch page");
        assert!(watch.upcoming);
        assert!(!watch.detail.card.live);
        // Seven people waiting are not seven views.
        assert_eq!(watch.detail.card.views, 0);
        assert_eq!(watch.detail.card.published, "Scheduled for Nov 30, 2026");
        // `date -u -d 2026-11-30 +%s`
        assert_eq!(watch.detail.card.published_unix, 1_795_996_800);
        assert_eq!(watch.comments, None);
        assert_eq!(watch.detail.related.len(), 2);
    }

    #[test]
    fn an_unavailable_video_is_an_error() {
        let page = fixture("watch_unavailable.json");
        assert!(page.to_string().contains("This video isn't available anymore"));
        assert_eq!(parse_watch(&page, "aaaaaaaaaaa", NOW).err().as_deref(), Some("Video unavailable"));
    }

    /// Expected values are what `date -u -d <date> +%s` prints.
    #[test]
    fn parses_dates() {
        assert_eq!(parse_date("Oct 25, 2009"), Some(1_256_428_800));
        assert_eq!(parse_date("Premiered May 21, 2024"), Some(1_716_249_600));
        assert_eq!(parse_date("Streamed live on Jul 12, 2022"), Some(1_657_584_000));
        assert_eq!(parse_date("17 years ago"), None);
        assert_eq!(parse_date(""), None);
    }

    #[tokio::test]
    async fn refuses_a_malformed_video_id() {
        let youtube = YouTube::new();
        assert_eq!(youtube.video("../../etc/x").await.err().as_deref(), Some("Invalid video id"));
        assert_eq!(youtube.video("").await.err().as_deref(), Some("Invalid video id"));
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_video() {
        let watch = YouTube::new().video("dQw4w9WgXcQ").await.expect("a watch page");
        assert!(watch.detail.card.title.contains("Never Gonna Give You Up"));
        assert_eq!(watch.detail.card.channel_id, "UCuAXFkgsw1L7xaCfnd5JJOw");
        assert!(watch.detail.card.views > 1_000_000_000);
        assert!(watch.detail.likes > 1_000_000);
        assert!(!watch.detail.description.is_empty());
        assert!(!watch.detail.related.is_empty());
        assert!(watch.comments.is_some());
        println!(
            "video: {} by {}, {} views, {} likes, {} related",
            watch.detail.card.title,
            watch.detail.card.channel_name,
            watch.detail.card.views,
            watch.detail.likes,
            watch.detail.related.len()
        );
    }
}
