// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! Reading InnerTube responses.
//!
//! YouTube moves lists between layouts without notice, so nothing here follows
//! a fixed path to a list. The response is walked for the entries that are
//! known, wherever they sit: search results are `videoRenderer`s, while
//! related videos, channel uploads and playlists are `lockupViewModel`s.

use crate::VideoCard;
use serde_json::Value;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// What a page says when it holds entries and none of them could be read.
pub const CHANGED: &str = "YouTube changed this page";

/// The same video entry under the names YouTube has used for it.
const VIDEO_RENDERERS: [&str; 4] =
    ["videoRenderer", "gridVideoRenderer", "compactVideoRenderer", "playlistVideoRenderer"];

/// A video as one entry of a list describes it.
#[derive(Clone, Debug)]
pub struct Item {
    pub card: VideoCard,
    /// A stream or premiere that has not started.
    pub upcoming: bool,
    /// Its scheduled start in unix seconds; 0 when the entry does not say.
    pub starts_at: i64,
}

/// The videos of a list, in order and without repeats.
///
/// An entry that cannot be read is skipped, so one changed entry never costs
/// the page. Shorts and playlists are understood and left out. A list that
/// holds entries of which none was understood is an error rather than an empty
/// result, because an empty page and a page YouTube changed must not look the
/// same to the person reading it.
pub fn videos(list: &Value, now: i64) -> Result<Vec<Item>, String> {
    let mut items: Vec<Item> = Vec::new();
    let mut seen = HashSet::new();
    let mut understood = false;
    // An entry in the shape of a video that could not be read. Shorts and
    // playlists beside it do not make up for it.
    let mut unreadable = false;
    walk(list, &mut |object| {
        let renderer = VIDEO_RENDERERS.iter().find_map(|key| object.get(*key));
        let mut video = renderer.is_some();
        let mut item = renderer.and_then(|renderer| video_renderer(renderer, now));
        if let Some(lockup) = object.get("lockupViewModel") {
            if lockup["contentType"] == "LOCKUP_CONTENT_TYPE_VIDEO" {
                video = true;
                item = lockup_video(lockup, now);
            } else {
                understood = true; // playlists, mixes, courses
            }
        }
        if object.contains_key("shortsLockupViewModel") {
            understood = true;
        }
        unreadable |= video && item.is_none();
        if let Some(item) = item
            && seen.insert(item.card.id.clone())
        {
            items.push(item);
        }
    });
    if items.is_empty() && (unreadable || (!understood && holds_entries(list))) {
        return Err(CHANGED.into());
    }
    Ok(items)
}

/// The cards of [`videos`], for the lists that show nothing else of an entry.
pub(crate) fn cards(list: &Value, now: i64) -> Result<Vec<VideoCard>, String> {
    Ok(videos(list, now)?.into_iter().map(|item| item.card).collect())
}

/// The token that loads the next page of a list, in either of its two shapes.
///
/// It is the first one in `list`. A whole response holds several, for comments
/// and side panels as well, so hand in the part that holds the list.
pub fn continuation(list: &Value) -> Option<String> {
    let mut token = None;
    walk(list, &mut |object| {
        if token.is_some() {
            return;
        }
        let renderer = object
            .get("continuationItemRenderer")
            .map(|item| &item["continuationEndpoint"]["continuationCommand"]["token"]);
        let view_model = object
            .get("continuationItemViewModel")
            .map(|item| &item["continuationCommand"]["innertubeCommand"]["continuationCommand"]["token"]);
        token = renderer.or(view_model).and_then(Value::as_str).map(str::to_owned);
    });
    token
}

/// Whether a list in `page` holds an entry that should have been a result.
///
/// Lists are the arrays results arrive in: a section's or a grid's `contents`,
/// the related videos of a watch page, and the `continuationItems` of a next
/// page. The entry that loads more, YouTube's own "nothing here" notes and a
/// section nested in a next page are not results.
pub(crate) fn holds_entries(page: &Value) -> bool {
    const NOT_RESULTS: [&str; 5] = [
        "continuationItemRenderer",
        "continuationItemViewModel",
        "messageRenderer",
        "backgroundPromoRenderer",
        "itemSectionRenderer",
    ];
    let mut found = false;
    walk(page, &mut |object| {
        let lists = [
            object.get("itemSectionRenderer").map(|section| &section["contents"]),
            object.get("richGridRenderer").map(|grid| &grid["contents"]),
            object.get("secondaryResults").map(|related| &related["results"]),
            object.get("continuationItems"),
        ];
        for entry in lists.into_iter().flatten().filter_map(Value::as_array).flatten() {
            if !NOT_RESULTS.iter().any(|key| entry.get(*key).is_some()) {
                found = true;
            }
        }
    });
    found
}

/// A video in the format search results use, and older pages used everywhere.
fn video_renderer(r: &Value, now: i64) -> Option<Item> {
    let id = r["videoId"].as_str()?;
    let title = text(&r["title"]).filter(|title| !title.is_empty())?;
    // Search results name the channel in `ownerText`; the older shapes only in
    // a byline.
    let owner = ["ownerText", "shortBylineText", "longBylineText"]
        .iter()
        .map(|key| &r[*key]["runs"][0])
        .find(|run| run.is_object())
        .unwrap_or(&Value::Null);
    let live = r["badges"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|badge| badge["metadataBadgeRenderer"]["style"] == "BADGE_STYLE_TYPE_LIVE_NOW");
    let upcoming = r.get("upcomingEventData");
    let published = text(&r["publishedTimeText"]).unwrap_or_default();
    Some(Item {
        card: VideoCard {
            id: id.to_owned(),
            title,
            channel_id: owner["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str().unwrap_or_default().to_owned(),
            channel_name: owner["text"].as_str().unwrap_or_default().to_owned(),
            channel_avatar: r["channelThumbnailSupportedRenderers"]["channelThumbnailWithLinkRenderer"]["thumbnail"]
                ["thumbnails"][0]["url"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            duration: text(&r["lengthText"]).and_then(|length| parse_clock(&length)).unwrap_or(0),
            views: text(&r["viewCountText"]).and_then(|views| parse_count(&views)).unwrap_or(0),
            published_unix: parse_age(&published, now).unwrap_or(0),
            published,
            thumbnail: crate::thumbnail(id),
            live,
        },
        upcoming: upcoming.is_some(),
        starts_at: upcoming
            .and_then(|event| event["startTime"].as_str())
            .and_then(|start| start.parse().ok())
            .unwrap_or(0),
    })
}

/// A video in YouTube's newer "lockup" format.
fn lockup_video(lockup: &Value, now: i64) -> Option<Item> {
    let id = lockup["contentId"].as_str()?;
    let metadata = &lockup["metadata"]["lockupMetadataViewModel"];
    let title = metadata["title"]["content"].as_str().filter(|title| !title.is_empty())?;
    let rows: Vec<Vec<&str>> = metadata["metadata"]["contentMetadataViewModel"]["metadataRows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            row["metadataParts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"]["content"].as_str())
                .collect()
        })
        .collect();
    // The channel has a row of its own above the numbers, except on that
    // channel's own page, where the numbers are the only row.
    let (channel_name, numbers) = match rows.as_slice() {
        [name, numbers @ ..] if !numbers.is_empty() => (name.first().copied().unwrap_or_default(), numbers),
        numbers => ("", numbers),
    };
    let numbers: Vec<&str> = numbers.iter().flatten().copied().collect();
    let avatar = &metadata["image"]["decoratedAvatarViewModel"];
    let channel = &avatar["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"]["browseEndpoint"];

    let mut badges = Vec::new();
    walk(&lockup["contentImage"], &mut |object| {
        if let Some(text) = object.get("thumbnailBadgeViewModel").and_then(|badge| badge["text"].as_str()) {
            badges.push(text);
        }
    });
    let upcoming = badges.iter().any(|badge| badge.eq_ignore_ascii_case("upcoming"));
    let published = numbers.iter().copied().find(|part| parse_age(part, now).is_some());
    // "209M" on a watch page, "16K views" elsewhere, "55 watching" when live.
    // "10 waiting" before a stream starts is not a view count.
    let views = numbers
        .iter()
        .filter(|part| Some(**part) != published && !part.ends_with("waiting"))
        .find_map(|part| parse_count(part));
    Some(Item {
        card: VideoCard {
            id: id.to_owned(),
            title: title.to_owned(),
            channel_id: channel["browseId"].as_str().unwrap_or_default().to_owned(),
            channel_name: channel_name.to_owned(),
            channel_avatar: avatar["avatar"]["avatarViewModel"]["image"]["sources"][0]["url"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            duration: badges.iter().find_map(|badge| parse_clock(badge)).unwrap_or(0),
            views: views.unwrap_or(0),
            published_unix: published.and_then(|part| parse_age(part, now)).unwrap_or(0),
            published: published.unwrap_or_default().to_owned(),
            thumbnail: crate::thumbnail(id),
            live: badges.iter().any(|badge| badge.eq_ignore_ascii_case("live")),
        },
        upcoming,
        starts_at: if upcoming { numbers.iter().find_map(|part| parse_start(part)).unwrap_or(0) } else { 0 },
    })
}

/// `"1:52:00"` to 6720 seconds.
pub fn parse_clock(text: &str) -> Option<i64> {
    text.split(':').try_fold(0i64, |total, part| {
        let part = i64::from(part.trim().parse::<u32>().ok()?);
        total.checked_mul(60)?.checked_add(part)
    })
}

/// `"3 weeks ago"`, `"Streamed 1 year ago"`, and the short form of suggested
/// videos, `"3h ago"`, `"2mo ago"`, to an approximate unix time.
pub fn parse_age(text: &str, now: i64) -> Option<i64> {
    let text = &text[text.find(|c: char| c.is_ascii_digit())?..];
    let digits = text.find(|c: char| !c.is_ascii_digit())?;
    let n: i64 = text[..digits].parse().ok()?;
    let rest = text[digits..].trim_start();
    if !rest.ends_with(" ago") {
        return None;
    }
    let unit: i64 = match rest.split_whitespace().next()?.trim_end_matches('s') {
        "second" => 1,
        "minute" | "m" | "min" => 60,
        "hour" | "h" => 3_600,
        "day" | "d" => 86_400,
        "week" | "w" | "wk" => 7 * 86_400,
        "month" | "mo" => 30 * 86_400,
        "year" | "y" | "yr" => 365 * 86_400,
        _ => return None,
    };
    now.checked_sub(n.checked_mul(unit)?)
}

/// `"6,984 views"` to 6984, `"1.2M subscribers"` to 1,200,000, `"No views"` to 0.
pub fn parse_count(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.starts_with("No ") {
        return Some(0);
    }
    let end = text.find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.')).unwrap_or(text.len());
    let number: f64 = text[..end].replace(',', "").parse().ok()?;
    let scale = match text[end..].chars().next() {
        Some('K') => 1e3,
        Some('M') => 1e6,
        Some('B') => 1e9,
        _ => 1.0,
    };
    Some((number * scale).round() as u64)
}

/// `"Scheduled for 11/30/26, 5:00 PM"` to unix seconds. The date is in the
/// time zone the request asked for, and every request asks for UTC. The space
/// before `PM` is a narrow no-break space, not a plain one.
fn parse_start(text: &str) -> Option<i64> {
    let text = &text[text.find(|c: char| c.is_ascii_digit())?..];
    let (date, time) = text.split_once(',')?;
    let mut date = date.split('/').map(|part| part.parse::<i64>().ok());
    let (month, day, year) = (date.next()??, date.next()??, date.next()??);
    let (clock, half) = time.trim().split_once(char::is_whitespace)?;
    let (hour, minute) = clock.split_once(':')?;
    let (hour, minute) = (hour.parse::<i64>().ok()?, minute.parse::<i64>().ok()?);
    if !(1..=12).contains(&hour) || !(0..60).contains(&minute) {
        return None;
    }
    let hour = match half {
        "AM" => hour % 12,
        "PM" => hour % 12 + 12,
        _ => return None,
    };
    Some(unix_date(2000 + year, month, day)? + hour * 3_600 + minute * 60)
}

/// Midnight UTC of a calendar date in unix seconds, or `None` for a date that
/// does not exist.
pub(crate) fn unix_date(year: i64, month: i64, day: i64) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=days_in_month).contains(&day) {
        return None;
    }
    // Days since 1970-01-01, counted in 400-year cycles of a year that starts
    // in March, so the leap day falls at its end.
    let year = if month <= 2 { year - 1 } else { year };
    let cycle = year.div_euclid(400);
    let year_of_cycle = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_cycle = year_of_cycle * 365 + year_of_cycle / 4 - year_of_cycle / 100 + day_of_year;
    Some((cycle * 146_097 + day_of_cycle - 719_468) * 86_400)
}

/// The clock the age parsers count back from.
pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Calls `visit` on every object in a JSON tree.
pub(crate) fn walk<'a>(value: &'a Value, visit: &mut impl FnMut(&'a serde_json::Map<String, Value>)) {
    match value {
        Value::Object(map) => {
            visit(map);
            map.values().for_each(|v| walk(v, visit));
        }
        Value::Array(items) => items.iter().for_each(|v| walk(v, visit)),
        _ => {}
    }
}

/// The first value stored under `key`, wherever it sits in `value`.
pub(crate) fn find<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key).or_else(|| map.values().find_map(|v| find(v, key))),
        Value::Array(items) => items.iter().find_map(|v| find(v, key)),
        _ => None,
    }
}

/// The channel a watch page or a playlist page says it belongs to.
#[derive(Default)]
pub(crate) struct Owner {
    pub id: String,
    pub name: String,
    pub avatar: String,
}

pub(crate) fn owner(page: &Value) -> Owner {
    let Some(owner) = find(page, "videoOwnerRenderer") else { return Owner::default() };
    let name = &owner["title"]["runs"][0];
    Owner {
        id: name["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str().unwrap_or_default().to_owned(),
        name: name["text"].as_str().unwrap_or_default().to_owned(),
        avatar: largest_image(&owner["thumbnail"]["thumbnails"]),
    }
}

/// The address of the last image in a list, which YouTube sorts by size.
pub(crate) fn largest_image(images: &Value) -> String {
    let largest = images.as_array().and_then(|images| images.last());
    largest.and_then(|image| image["url"].as_str()).unwrap_or_default().to_owned()
}

/// The text of a `simpleText` or `runs` value.
pub(crate) fn text(value: &Value) -> Option<String> {
    value["simpleText"].as_str().map(str::to_owned).or_else(|| {
        let runs = value["runs"].as_array()?;
        Some(runs.iter().filter_map(|r| r["text"].as_str()).collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, fixture_text};

    /// Shortly after the fixtures were captured, on 2026-11-29.
    const NOW: i64 = 1_795_990_000;
    const DAY: i64 = 86_400;

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.card.id.as_str()).collect()
    }

    /// The fixture with one renderer key renamed, as if YouTube had done it.
    fn renamed(name: &str, from: &str, to: &str) -> Value {
        let text = fixture_text(name).replace(&format!("\"{from}\""), &format!("\"{to}\""));
        serde_json::from_str(&text).expect("json")
    }

    #[test]
    fn reads_video_renderers() {
        let items = videos(&fixture("search_videos.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["5C_HPTJg5ek", "0y6RKiIk6cs", "rQ_J9WH6CGk"]);
        let card = &items[0].card;
        assert_eq!(card.title, "Rust in 100 Seconds");
        assert_eq!(card.channel_id, "UCsBjURrPoezykLs9EqgamOA");
        assert_eq!(card.channel_name, "Fireship");
        assert_eq!(
            card.channel_avatar,
            "https://yt3.ggpht.com/3fPNbkf_xPyCleq77ZhcxyeorY97NtMHVNUbaAON_RBDH9ydL4hJkjxC8x_4mpuopkB8oI7Ct6Y=s68-c-k-c0x00ffffff-no-rj"
        );
        assert_eq!(card.duration, 149);
        assert_eq!(card.views, 2_708_689);
        assert_eq!(card.published, "5 years ago");
        assert_eq!(card.published_unix, NOW - 5 * 365 * DAY);
        assert_eq!(card.thumbnail, "https://i.ytimg.com/vi/5C_HPTJg5ek/mqdefault.jpg");
        assert!(!card.live);
        assert!(!items[0].upcoming);
        assert_eq!(items[2].card.duration, 3 * 3600 + 5 * 60 + 4);
    }

    #[test]
    fn reads_video_lockups_from_a_watch_page() {
        let items = videos(&fixture("watch_related.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["yPYZpwSpKmA", "Hy8kmNEo1i8", "9OdHivIj2gM"]);
        let card = &items[0].card;
        assert_eq!(card.title, "Rick Astley - Together Forever (Official Video) [4K Remaster]");
        assert_eq!(card.channel_id, "UCuAXFkgsw1L7xaCfnd5JJOw");
        assert_eq!(card.channel_name, "Rick Astley");
        assert_eq!(
            card.channel_avatar,
            "https://yt3.ggpht.com/_ShEGOdg-t5YGJse14Ooq6FYBZqX_QSlhaTNjG06miYusm5lWm1UroLyVxnYtahADfRTVLtuVQ=s88-c-k-c0x00ffffff-no-rj"
        );
        assert_eq!(card.duration, 3 * 60 + 24);
        assert_eq!(card.views, 209_000_000);
        assert_eq!(card.published, "17y ago");
        assert_eq!(card.published_unix, NOW - 17 * 365 * DAY);
        assert_eq!(card.thumbnail, "https://i.ytimg.com/vi/yPYZpwSpKmA/mqdefault.jpg");
        assert!(!card.live);
        assert_eq!(items[2].card.views, 7_200_000);
        assert_eq!(items[2].card.published_unix, NOW - 21 * DAY);
    }

    /// A channel's own page does not repeat the channel on each video.
    #[test]
    fn reads_video_lockups_from_a_channel_page() {
        let items = videos(&fixture("channel_videos.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["4uPCwfHYAlk", "PXC_PYeB6F8", "LaOUkDBDjW8"]);
        let card = &items[0].card;
        assert_eq!(card.title, "Rick Astley - Hold Me In Your Arms (Lyric Video)");
        assert_eq!((card.channel_id.as_str(), card.channel_name.as_str()), ("", ""));
        assert_eq!(card.duration, 4 * 60 + 37);
        assert_eq!(card.views, 16_000);
        assert_eq!(card.published, "3 days ago");
        assert_eq!(card.published_unix, NOW - 3 * DAY);
        assert_eq!(items[1].card.published_unix, NOW - 5 * 30 * DAY);
    }

    #[test]
    fn reads_video_lockups_from_a_playlist() {
        let items = videos(&fixture("playlist.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["fOT0BUpITw8", "NFvDHYMzj9U", "8c7KOGxeY3w"]);
        let card = &items[1].card;
        assert_eq!(card.title, "Arcángel - FN8 ( Video Lyric )");
        assert_eq!(card.channel_id, "UCu4bj03KW4CwAsYtHSwMEsQ");
        assert_eq!(card.channel_name, "Arcangel");
        assert_eq!(card.duration, 10 * 60 + 50);
        assert_eq!(card.views, 32_000_000);
        assert_eq!(card.published_unix, NOW - 2 * 365 * DAY);
    }

    /// The Mix in this page is a lockup of type playlist, and its shelf of
    /// Shorts holds `shortsLockupViewModel`s. Neither is a video for a list.
    #[test]
    fn leaves_playlists_and_shorts_out_of_video_lists() {
        let page = fixture("search_mixed.json");
        let text = page.to_string();
        assert!(text.contains("LOCKUP_CONTENT_TYPE_PLAYLIST") && text.contains("shortsLockupViewModel"));
        let items = videos(&page, NOW).expect("videos");
        assert_eq!(ids(&items), ["rFZHOHl-L8A"]);

        // With the one video gone the page is still understood: it is a page
        // without videos, not a page YouTube changed.
        let without_video = renamed("search_mixed.json", "videoRenderer", "somethingElse");
        assert_eq!(videos(&without_video, NOW).map(|items| items.len()), Ok(0));
    }

    /// A video that can no longer be read is a changed page even beside the
    /// Shorts and the playlist that are left out on purpose.
    #[test]
    fn an_unreadable_video_beside_shorts_is_an_error() {
        let mut page = fixture("search_mixed.json");
        let list = &mut page["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]
            ["contents"][0]["itemSectionRenderer"]["contents"];
        assert!(list[1].get("lockupViewModel").is_some() && list[2].get("gridShelfViewModel").is_some());
        let video = list[0]["videoRenderer"].as_object_mut().expect("the video");
        assert!(video.remove("videoId").is_some());
        assert_eq!(videos(&page, NOW).err().as_deref(), Some("YouTube changed this page"));

        // A list of Shorts alone is a list without videos.
        let list = &mut page["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]
            ["contents"][0]["itemSectionRenderer"]["contents"];
        let shorts = list[2].clone();
        *list = serde_json::json!([shorts]);
        assert_eq!(videos(&page, NOW).map(|items| items.len()), Ok(0));
    }

    #[test]
    fn marks_live_videos() {
        let items = videos(&fixture("search_live.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["0vNukUbpBbU", "FI9PcxaD8dU"]);
        for item in &items {
            assert!(item.card.live);
            assert_eq!(item.card.duration, 0);
            assert!(!item.upcoming);
        }
        assert_eq!(items[0].card.views, 752);

        // The same on a channel's Live tab, where entries are lockups.
        let items = videos(&fixture("channel_live.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["W_SDUJKscv8", "yD2DZt0lq24", "IID5vGKUwn8"]);
        assert!(items[1].card.live);
        assert_eq!((items[1].card.duration, items[1].card.views), (0, 55));
        let recording = &items[2];
        assert!(!recording.card.live && !recording.upcoming);
        assert_eq!(recording.card.duration, 20 * 60 + 21);
        assert_eq!(recording.card.views, 51_000);
        assert_eq!(recording.card.published, "Streamed 5 days ago");
        assert_eq!(recording.card.published_unix, NOW - 5 * DAY);
    }

    /// The two fixtures show the same scheduled stream. The search result
    /// carries its start as a number; the channel page only as the text
    /// "Scheduled for 11/30/26, 5:00 PM", which is UTC because the request
    /// asks for that.
    #[test]
    fn marks_upcoming_videos_with_their_start() {
        let items = videos(&fixture("search_upcoming.json"), NOW).expect("videos");
        assert_eq!(ids(&items), ["W_SDUJKscv8", "CuW7EQzaUKo"]);
        assert!(items[0].upcoming);
        assert_eq!(items[0].starts_at, 1_796_058_000);
        assert!(!items[0].card.live);
        assert_eq!(items[0].card.duration, 0);
        assert!(!items[1].upcoming);
        assert_eq!(items[1].starts_at, 0);

        let items = videos(&fixture("channel_live.json"), NOW).expect("videos");
        assert_eq!(items[0].card.id, "W_SDUJKscv8");
        assert!(items[0].upcoming);
        assert_eq!(items[0].starts_at, 1_796_058_000);
        assert!(!items[0].card.live);
        assert_eq!(items[0].card.duration, 0);
        // Ten people waiting are not ten views.
        assert_eq!(items[0].card.views, 0);
    }

    #[test]
    fn skips_an_item_without_a_title_and_keeps_the_rest() {
        let mut page = fixture("search_videos.json");
        let list = &mut page["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]
            ["contents"][0]["itemSectionRenderer"]["contents"];
        let first = list[0]["videoRenderer"].as_object_mut().expect("the first video");
        assert!(first.remove("title").is_some());
        let items = videos(&page, NOW).expect("videos");
        assert_eq!(ids(&items), ["0y6RKiIk6cs", "rQ_J9WH6CGk"]);
    }

    #[test]
    fn a_page_of_unknown_entries_is_an_error_and_an_empty_page_is_not() {
        // Every entry is there, under a name this code has never seen.
        for name in ["search_videos.json", "watch_related.json", "channel_videos.json", "playlist_last_page.json"] {
            let page = renamed(name, "videoRenderer", "videoCardRenderer");
            let page: Value =
                serde_json::from_str(&page.to_string().replace("\"lockupViewModel\"", "\"lockupCardViewModel\""))
                    .expect("json");
            assert_eq!(videos(&page, NOW).err().as_deref(), Some("YouTube changed this page"), "{name}");
        }

        // A search that found nothing, on YouTube and inside one channel: the
        // list holds only YouTube's own note that nothing is there.
        for name in ["search_empty.json", "channel_empty.json"] {
            assert_eq!(videos(&fixture(name), NOW).map(|items| items.len()), Ok(0), "{name}");
        }

        // And a list with nothing in it at all.
        let mut page = fixture("search_videos.json");
        page["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]["contents"][0]
            ["itemSectionRenderer"]["contents"] = serde_json::json!([]);
        assert_eq!(videos(&page, NOW).map(|items| items.len()), Ok(0));
    }

    /// YouTube did not serve these three older shapes to an anonymous WEB
    /// client when the fixtures were captured, so there is no capture of them.
    /// They differ from `videoRenderer` in having no `ownerText`: the channel
    /// is in the byline.
    #[test]
    fn accepts_the_older_renderer_names() {
        for key in ["gridVideoRenderer", "compactVideoRenderer", "playlistVideoRenderer"] {
            let mut page = renamed("search_videos.json", "videoRenderer", key);
            let list = &mut page["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]
                ["sectionListRenderer"]["contents"][0]["itemSectionRenderer"]["contents"];
            assert!(list[0][key].as_object_mut().expect("the first video").remove("ownerText").is_some());
            let items = videos(&page, NOW).expect("videos");
            assert_eq!(ids(&items), ["5C_HPTJg5ek", "0y6RKiIk6cs", "rQ_J9WH6CGk"], "{key}");
            assert_eq!(items[0].card.channel_name, "Fireship", "{key}");
            assert_eq!(items[0].card.channel_id, "UCsBjURrPoezykLs9EqgamOA", "{key}");
        }
    }

    #[test]
    fn finds_the_continuation_in_both_shapes() {
        let search = fixture("search_videos.json");
        let expected = &search["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]
            ["contents"][1]["continuationItemRenderer"]["continuationEndpoint"]["continuationCommand"]["token"];
        assert!(expected.as_str().is_some_and(|token| token.starts_with("Eq4DEhlydXN0")));
        assert_eq!(continuation(&search).as_deref(), expected.as_str());

        // A playlist page holds two view-model tokens. The one beside the
        // videos comes first and is the next page of the playlist.
        let playlist = fixture("playlist.json");
        let expected = &playlist["contents"]["twoColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]["content"]
            ["sectionListRenderer"]["contents"][0]["itemSectionRenderer"]["contents"][3]["continuationItemViewModel"]
            ["continuationCommand"]["innertubeCommand"]["continuationCommand"]["token"];
        assert!(expected.as_str().is_some_and(|token| token.starts_with("4qmFsgKBARIk")));
        assert_eq!(continuation(&playlist).as_deref(), expected.as_str());

        assert_eq!(continuation(&fixture("playlist_last_page.json")), None);
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_clock("1:52:00"), Some(6720));
        assert_eq!(parse_clock("0:25"), Some(25));
        assert_eq!(parse_clock("LIVE"), None);
        assert_eq!(parse_clock("Upcoming"), None);
    }

    #[test]
    fn parses_relative_ages() {
        assert_eq!(parse_age("3 weeks ago", NOW), Some(NOW - 21 * DAY));
        assert_eq!(parse_age("2mo ago", NOW), Some(NOW - 60 * DAY));
        assert_eq!(parse_age("Streamed 1 year ago", NOW), Some(NOW - 365 * DAY));
        assert_eq!(parse_age("1 hour ago", NOW), Some(NOW - 3_600));
        assert_eq!(parse_age("3h ago", NOW), Some(NOW - 3 * 3_600));
        assert_eq!(parse_age("17y ago", NOW), Some(NOW - 17 * 365 * DAY));
        assert_eq!(parse_age("8.2K", NOW), None, "a view count is not an age");
        assert_eq!(parse_age("Scheduled for 11/30/26, 5:00 PM", NOW), None);
    }

    #[test]
    fn parses_counts() {
        assert_eq!(parse_count("1.2M subscribers"), Some(1_200_000));
        assert_eq!(parse_count("6,984 views"), Some(6984));
        assert_eq!(parse_count("No views"), Some(0));
        assert_eq!(parse_count("209M"), Some(209_000_000));
        assert_eq!(parse_count("16K views"), Some(16_000));
        assert_eq!(parse_count("1 view"), Some(1));
        assert_eq!(parse_count("1.1K watching"), Some(1_100));
        assert_eq!(parse_count("Rick Astley"), None);
    }

    /// Expected values are what `date -u -d <date> +%s` prints.
    #[test]
    fn parses_scheduled_starts() {
        assert_eq!(parse_start("Scheduled for 11/30/26, 5:00\u{202f}PM"), Some(1_796_058_000));
        assert_eq!(parse_start("Premieres 12/1/26, 12:00\u{202f}AM"), Some(1_796_083_200));
        assert_eq!(parse_start("Scheduled for 1/5/27, 12:30\u{202f}PM"), Some(1_799_152_200));
        assert_eq!(parse_start("10 waiting"), None);
    }

    /// Expected values are what `date -u -d <date> +%s` prints.
    #[test]
    fn turns_calendar_dates_into_unix_time() {
        assert_eq!(unix_date(1970, 1, 1), Some(0));
        assert_eq!(unix_date(2009, 10, 25), Some(1_256_428_800));
        assert_eq!(unix_date(2024, 2, 29), Some(1_709_164_800));
        assert_eq!(unix_date(2026, 11, 30), Some(1_795_996_800));
        assert_eq!(unix_date(2026, 2, 29), None);
        assert_eq!(unix_date(2026, 13, 1), None);
        assert_eq!(unix_date(2026, 4, 0), None);
    }
}
