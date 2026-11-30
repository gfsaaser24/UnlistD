// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! The watch page of one video.
//!
//! It comes from the `next` endpoint, which describes the page around the
//! player: the video, its channel, what to watch next. It does not say how
//! long the video is; the list the video was opened from does.
//!
//! The comments under the video come from the same endpoint a page at a
//! time, each asked for with a token the page before it gave.

use crate::parse::{self, CHANGED, continuation, find, parse_age, parse_count, text, unix_date, unix_now, walk};
use crate::{Chapter, Page, VideoCard, VideoDetail, YouTube, is_video_id};
use serde_json::{Value, json};
use std::collections::HashMap;

/// What a watch page says about its video.
#[derive(Clone, Debug)]
pub struct Watch {
    pub detail: VideoDetail,
    /// YouTube's own chapter list; empty when the video has none.
    pub chapters: Vec<Chapter>,
    /// What the page says about the comments under the video.
    pub comments: CommentSection,
    /// A stream or premiere that has not started.
    pub upcoming: bool,
}

/// What a watch page says about the comments under its video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentSection {
    /// The token that loads the first page of them.
    Token(String),
    /// The page shows there are none to load: they are turned off, or the
    /// video is a stream or premiere that has not started.
    Off,
    /// The page has no comments section that can be read. It is not the same
    /// as comments that are turned off, so it is not shown as that.
    Changed,
}

/// One comment under a video, or one reply to a comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub id: String,
    pub author: String,
    /// With the line breaks its author wrote.
    pub text: String,
    /// How many people liked it, as YouTube shortens it: `"1.2K"`. Empty when
    /// nobody did.
    pub likes: String,
    /// `"2 years ago"`.
    pub published: String,
    /// The token that loads its replies, through [`YouTube::replies`]; `None`
    /// when it has none.
    pub replies: Option<String>,
    /// How many replies it has, as YouTube shows it: `"740"`. Empty when it
    /// has none or the page does not say.
    pub reply_count: String,
}

impl YouTube {
    pub async fn video(&self, id: &str) -> Result<Watch, String> {
        if !is_video_id(id) {
            return Err("Invalid video id".into());
        }
        let body = json!({ "videoId": id, "contentCheckOk": true, "racyCheckOk": true });
        parse_watch(&self.call("next", body).await?, id, unix_now())
    }

    /// One page of the comments under a video, the top ones first. `token` is
    /// the one in [`CommentSection::Token`] for the first page and
    /// [`Page::next`] of a page for the one after it. `None` when YouTube answers that comments are turned
    /// off for the video.
    pub async fn comments(&self, token: &str) -> Result<Option<Page<Comment>>, String> {
        video_comments(&self.call("next", json!({ "continuation": token })).await?)
    }

    /// One page of the replies to a comment. `token` is [`Comment::replies`]
    /// for the first ones and [`Page::next`] for the ones after them.
    pub async fn replies(&self, token: &str) -> Result<Page<Comment>, String> {
        parse_comments(&self.call("next", json!({ "continuation": token })).await?)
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
        comments: comments_section(page, upcoming),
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
///
/// When comments are turned off, the section holds YouTube's note that says
/// so instead of a token. A stream or premiere that has not started has no
/// section at all. Any other page without a token is a page YouTube changed.
fn comments_section(page: &Value, upcoming: bool) -> CommentSection {
    let mut token = None;
    let mut noted = false;
    walk(page, &mut |object| {
        if token.is_none() && object.get("sectionIdentifier").and_then(Value::as_str) == Some("comment-item-section") {
            let contents = object.get("contents").unwrap_or(&Value::Null);
            token = continuation(contents);
            noted |= find(contents, "messageRenderer").is_some();
        }
    });
    match token {
        Some(token) => CommentSection::Token(token),
        None if noted || upcoming => CommentSection::Off,
        None => CommentSection::Changed,
    }
}

/// What YouTube writes where the comments would be when they are turned off.
const TURNED_OFF: &str = "Comments are turned off";

/// A page of comments, or `None` when it says that they are turned off.
fn video_comments(page: &Value) -> Result<Option<Page<Comment>>, String> {
    let comments = parse_comments(page)?;
    let message = find(page, "messageRenderer").and_then(|message| text(&message["text"]));
    let off = comments.items.is_empty() && message.is_some_and(|message| message.starts_with(TURNED_OFF));
    Ok((!off).then_some(comments))
}

/// The comments of one answer, in order: a page of the comments under a
/// video, or of the replies to one of them.
///
/// The list itself holds little more than a key per comment. Author, text
/// and counts arrive beside it, as one entity per key. A comment that cannot
/// be read is skipped; a list of which none can be read is an error, as in
/// [`parse::videos`].
fn parse_comments(page: &Value) -> Result<Page<Comment>, String> {
    const NOT_COMMENTS: [&str; 4] =
        ["continuationItemRenderer", "commentsHeaderRenderer", "commentFilterContextViewModel", "messageRenderer"];
    let mut bodies = HashMap::new();
    walk(page, &mut |object| {
        if let Some(body) = object.get("commentEntityPayload")
            && let Some(key) = body["key"].as_str()
        {
            bodies.insert(key, body);
        }
    });
    let mut comments = Page { items: Vec::new(), next: None };
    let mut unread = false;
    walk(page, &mut |object| {
        let entries = object.get("continuationItems").and_then(Value::as_array);
        for entry in entries.into_iter().flatten() {
            if entry.get("continuationItemRenderer").is_some() {
                comments.next = more_comments(entry);
            } else if let Some(comment) = comment(entry, &bodies) {
                comments.items.push(comment);
            } else if !NOT_COMMENTS.iter().any(|key| entry.get(*key).is_some()) {
                unread = true;
            }
        }
    });
    // Texts that arrived for a list that was not found are a changed page too.
    if comments.items.is_empty() && (unread || !bodies.is_empty()) {
        return Err(CHANGED.into());
    }
    Ok(comments)
}

/// The comment of one entry of a list. Under a video an entry is a thread: a
/// comment and the token that loads its replies. A reply is the comment alone.
fn comment(entry: &Value, bodies: &HashMap<&str, &Value>) -> Option<Comment> {
    let thread = &entry["commentThreadRenderer"];
    let mut comment = entity_comment(&thread["commentViewModel"]["commentViewModel"], bodies)
        .or_else(|| entity_comment(&entry["commentViewModel"], bodies))
        .or_else(|| renderer_comment(&thread["comment"]["commentRenderer"]))
        .or_else(|| renderer_comment(&entry["commentRenderer"]))?;
    comment.replies = continuation(&thread["replies"]);
    Some(comment)
}

/// A comment as YouTube sends it today: `view` is its place in the list and
/// names the entity that describes it.
fn entity_comment(view: &Value, bodies: &HashMap<&str, &Value>) -> Option<Comment> {
    let body = bodies.get(view["commentKey"].as_str()?)?;
    let (properties, toolbar) = (&body["properties"], &body["toolbar"]);
    let field = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    Some(Comment {
        id: properties["commentId"].as_str()?.to_owned(),
        author: field(&body["author"]["displayName"]),
        text: properties["content"]["content"].as_str().filter(|text| !text.is_empty())?.to_owned(),
        likes: likes(field(&toolbar["likeCountNotliked"])),
        published: field(&properties["publishedTime"]),
        replies: None,
        reply_count: field(&toolbar["replyCount"]),
    })
}

/// A comment as YouTube sent it before the entities, whole in its place in
/// the list.
fn renderer_comment(renderer: &Value) -> Option<Comment> {
    Some(Comment {
        id: renderer["commentId"].as_str()?.to_owned(),
        author: text(&renderer["authorText"]).unwrap_or_default(),
        text: text(&renderer["contentText"]).filter(|text| !text.is_empty())?,
        likes: likes(text(&renderer["voteCount"]).unwrap_or_default()),
        published: text(&renderer["publishedTimeText"]).unwrap_or_default(),
        replies: None,
        reply_count: String::new(),
    })
}

/// A like count to show: a comment nobody liked has none.
fn likes(count: String) -> String {
    if count == "0" { String::new() } else { count }
}

/// The token of the entry that ends a list of comments. Under replies it sits
/// in a "Show more replies" button.
fn more_comments(entry: &Value) -> Option<String> {
    continuation(entry).or_else(|| {
        let button = &entry["continuationItemRenderer"]["button"]["buttonRenderer"];
        button["command"]["continuationCommand"]["token"].as_str().map(str::to_owned)
    })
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
            watch.comments,
            CommentSection::Token("Eg0SC2RRdzR3OVdnWGNRGAYyJSIRIgtkUXc0dzlXZ1hjUTAAeAJCEGNvbW1lbnRzLXNlY3Rpb24%3D".into())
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
            watch.comments,
            CommentSection::Token("Eg0SC3JRX0o5V0g2Q0drGAYyJSIRIgtyUV9KOVdINkNHazAAeAJCEGNvbW1lbnRzLXNlY3Rpb24%3D".into())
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
        assert_eq!(watch.comments, CommentSection::Off);

        let watch = parse_watch(&fixture("watch_upcoming.json"), "W_SDUJKscv8", NOW).expect("a watch page");
        assert!(watch.upcoming);
        assert!(!watch.detail.card.live);
        // Seven people waiting are not seven views.
        assert_eq!(watch.detail.card.views, 0);
        assert_eq!(watch.detail.card.published, "Scheduled for Nov 30, 2026");
        // `date -u -d 2026-11-30 +%s`
        assert_eq!(watch.detail.card.published_unix, 1_795_996_800);
        assert_eq!(watch.comments, CommentSection::Off);
        assert_eq!(watch.detail.related.len(), 2);
    }

    /// Without a section of comments that can be read, the page says nothing
    /// about them, and that is not that they are turned off.
    #[test]
    fn a_page_without_a_comments_section_is_a_changed_page() {
        let renamed = |name: &str| -> Value {
            let text = crate::fixture_text(name).replace("\"comment-item-section\"", "\"comments-section-v2\"");
            serde_json::from_str(&text).expect("json")
        };
        let watch = parse_watch(&renamed("watch.json"), "dQw4w9WgXcQ", NOW).expect("a watch page");
        assert_eq!(watch.comments, CommentSection::Changed);
        // Also where the section said that comments are turned off.
        let watch = parse_watch(&renamed("watch_live.json"), "KQhNZQ_Uag8", NOW).expect("a watch page");
        assert_eq!(watch.comments, CommentSection::Changed);
        // The rest of the page is read as before.
        assert!(watch.detail.card.live);
        assert_eq!(watch.detail.likes, 5_032);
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

    /// The comments of the video in `watch_chapters.json`, cut down to four.
    #[test]
    fn reads_the_video_comments() {
        let fixture = fixture("comments.json");
        let page = video_comments(&fixture).expect("a page").expect("comments that are on");
        let authors: Vec<&str> = page.items.iter().map(|comment| comment.author.as_str()).collect();
        assert_eq!(authors, ["@jztr404", "@RajendraYadav-uq4jf", "@cwbxu", "@averangesoulsgamesenjoyer"]);

        let first = &page.items[0];
        assert_eq!(first.id, "UgxU74a8xZuGNJpZikJ4AaABAg");
        // Three paragraphs: the text keeps its line breaks.
        assert!(first.text.starts_with("I don’t often leave YouTube comments but had to on this one."));
        assert!(first.text.contains("better understanding.\nYou were clear, concise, and speak so calmly."));
        let end = "topic.\nHighly underrated video and I would recommend to anyone getting started in Rust!";
        assert!(first.text.ends_with(end));
        assert_eq!(first.text.chars().count(), 462);
        assert_eq!(first.likes, "161");
        assert_eq!(first.published, "2 years ago");
        assert_eq!(first.reply_count, "6");

        // Each thread carries the token of its own replies.
        let threads = &fixture["onResponseReceivedEndpoints"][1]["reloadContinuationItemsCommand"]["continuationItems"];
        let reply_token = |thread: usize| {
            threads[thread]["commentThreadRenderer"]["replies"]["commentRepliesRenderer"]["contents"][0]
                ["continuationItemRenderer"]["continuationEndpoint"]["continuationCommand"]["token"]
                .as_str()
        };
        // It ends in the id of the comment it belongs to, encoded.
        assert!(reply_token(0).is_some_and(|token| token.ends_with("VZ3hVNzRhOHhadUdOSnBaaWtKNEFhQUJBZw%3D%3D")));
        assert_eq!(first.replies.as_deref(), reply_token(0));
        assert_eq!(page.items[1].text, "This deserves way more views.");
        assert_eq!(page.items[1].likes, "2");
        assert_eq!(page.items[1].published, "13 days ago");
        assert_eq!(page.items[1].reply_count, "1");
        assert!(reply_token(1).is_some_and(|token| token.ends_with("VZ3pnV05adi0zUXdMWS1hbzF4NEFhQUJBZw%3D%3D")));
        assert_eq!(page.items[1].replies.as_deref(), reply_token(1));

        // Nobody answered the other two.
        assert_eq!(page.items[2].replies, None);
        assert_eq!(page.items[2].reply_count, "");
        assert_eq!(page.items[2].likes, "1");
        assert_eq!(page.items[2].published, "1 month ago");
        assert_eq!(page.items[3].replies, None);
        assert_eq!(page.items[3].likes, "8");

        // The token of the next comments ends the list. It is not the first
        // token of the page: that one loads the replies to the first comment.
        let expected = &threads[4]["continuationItemRenderer"]["continuationEndpoint"]["continuationCommand"]["token"];
        assert!(expected.as_str().is_some_and(|token| token.starts_with("Eg0SC3JRX0o5V0g2Q0drGAYy9QIK")));
        assert_eq!(page.next.as_deref(), expected.as_str());
    }

    /// The page the token of `comments.json` loaded.
    #[test]
    fn the_next_page_repeats_no_comment() {
        let first = parse_comments(&fixture("comments.json")).expect("a page");
        let second = parse_comments(&fixture("comments_more.json")).expect("a page");
        let ids: Vec<&str> = first.items.iter().chain(&second.items).map(|comment| comment.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "UgxU74a8xZuGNJpZikJ4AaABAg",
                "UgzgWNZv-3QwLY-ao1x4AaABAg",
                "Ugxi8U7BNDtijqvWN9R4AaABAg",
                "UgznYXuGNt-T12CufGN4AaABAg",
                "Ugy_kEXdAnhMt0MRX4F4AaABAg",
                "UgwzeVonR4VAbokZbOJ4AaABAg",
                "UgwSLNCm8C2HNEW-Qjh4AaABAg",
                "Ugy0rYftGppecJB1aK14AaABAg"
            ]
        );
        // And it has a token of its own for the page after it.
        assert!(second.next.as_deref().is_some_and(|token| token.starts_with("Eg0SC3JRX0o5V0g2Q0drGAYykAQK")));
        assert_ne!(second.next, first.next);

        let edited = &second.items[1];
        assert_eq!(edited.author, "@Qyuuraa");
        assert!(edited.text.starts_with("After 25 days, \n\nWatching this course,"));
        assert_eq!(edited.published, "6 months ago (edited)");
        assert_eq!(edited.reply_count, "2");
        assert_eq!(second.items[0].reply_count, "19");
        assert_eq!(second.items[2].text, "Thanks!");
        assert_eq!(second.items[2].likes, "94");
    }

    /// YouTube sends a like count of one space for a comment nobody liked.
    #[test]
    fn a_comment_nobody_liked_has_no_like_count() {
        let fixture = fixture("comments_more.json");
        let unliked = &fixture["frameworkUpdates"]["entityBatchUpdate"]["mutations"][3]["payload"];
        assert_eq!(unliked["commentEntityPayload"]["author"]["displayName"], "@_.hi.jake.");
        assert_eq!(unliked["commentEntityPayload"]["toolbar"]["likeCountNotliked"], " ");

        let page = parse_comments(&fixture).expect("a page");
        assert_eq!(page.items[3].author, "@_.hi.jake.");
        assert_eq!(page.items[3].likes, "");

        // A zero written out, which YouTube has also sent, is no count either.
        let mut fixture = fixture;
        fixture["frameworkUpdates"]["entityBatchUpdate"]["mutations"][3]["payload"]["commentEntityPayload"]["toolbar"]
            ["likeCountNotliked"] = json!("0");
        assert_eq!(parse_comments(&fixture).expect("a page").items[3].likes, "");
    }

    /// A video with one comment: its first page is its last.
    #[test]
    fn the_last_page_has_no_token() {
        let fixture = fixture("comments_last_page.json");
        // The note under the list is neither a comment nor a changed page.
        assert!(fixture.to_string().contains("commentFilterContextViewModel"));

        let page = video_comments(&fixture).expect("a page").expect("comments that are on");
        assert_eq!(page.next, None);
        assert_eq!(page.items.len(), 1);
        let only = &page.items[0];
        assert_eq!(only.author, "@CodeCraftEngineering");
        assert!(only.text.starts_with("🦀 Congratulations on writing your first Rust program!\n\nDid you"));
        assert_eq!(only.text.matches('\n').count(), 22);
        assert_eq!(only.likes, "");
        assert_eq!(only.published, "19 hours ago");
        assert_eq!(only.replies, None);
    }

    /// The replies the first comment of `comments.json` gave a token for.
    #[test]
    fn reads_the_replies_to_one_comment() {
        let comments = parse_comments(&fixture("comments.json")).expect("a page");
        let replies = parse_comments(&fixture("comments_replies.json")).expect("replies");
        let authors: Vec<&str> = replies.items.iter().map(|reply| reply.author.as_str()).collect();
        assert_eq!(authors, ["@BekBrace", "@tcpbox", "@BekBrace"]);
        // The id of a reply starts with the id of the comment it answers.
        let answered = format!("{}.", comments.items[0].id);
        assert_eq!(answered, "UgxU74a8xZuGNJpZikJ4AaABAg.");
        assert!(replies.items.iter().all(|reply| reply.id.starts_with(&answered)));
        assert_eq!(replies.items[0].id, "UgxU74a8xZuGNJpZikJ4AaABAg.AAESSceNxyAAAEWl0J9o7N");
        assert!(replies.items[0].text.starts_with("Wow! Thank you so much for your kind words"));
        assert_eq!(replies.items[0].likes, "11");
        assert_eq!(replies.items[0].published, "2 years ago");
        assert_eq!(
            replies.items[1].text,
            "The course is really fantastic, the content and explanation is all amazing!!!"
        );
        assert_eq!(replies.items[2].text, "Thank you very much 😊");
        // A reply has no replies of its own, and these are all of them.
        assert!(replies.items.iter().all(|reply| reply.replies.is_none() && reply.reply_count.is_empty()));
        assert_eq!(replies.next, None);
    }

    /// A comment with nineteen replies shows some, and a button for the rest.
    #[test]
    fn the_token_for_more_replies_sits_in_a_button() {
        let fixture = fixture("comments_replies_more.json");
        let replies = parse_comments(&fixture).expect("replies");
        assert_eq!(replies.items.len(), 2);
        assert_eq!(replies.items[0].author, "@BekBrace");
        assert_eq!(replies.items[1].author, "@Muslim.mode.");
        assert_eq!(replies.items[1].published, "1 year ago (edited)");
        assert!(replies.items.iter().all(|reply| reply.id.starts_with("Ugy_kEXdAnhMt0MRX4F4AaABAg.")));

        let entries = &fixture["onResponseReceivedEndpoints"][0]["appendContinuationItemsAction"]["continuationItems"];
        let button = &entries[2]["continuationItemRenderer"]["button"]["buttonRenderer"];
        assert_eq!(button["text"]["runs"][0]["text"], "Show more replies");
        let expected = &button["command"]["continuationCommand"]["token"];
        assert!(expected.as_str().is_some_and(|token| token.starts_with("Eg0SC3JRX0o5V0g2Q0drGAYy3AEK")));
        assert_eq!(replies.next.as_deref(), expected.as_str());
    }

    /// A video nobody has commented on answers with the heading "0 Comments"
    /// and no list.
    #[test]
    fn a_video_without_comments_is_an_empty_page() {
        let fixture = fixture("comments_none.json");
        assert!(fixture.to_string().contains(r#"[{"text":"0"},{"text":" Comments"}]"#));
        let page = video_comments(&fixture).expect("a page").expect("comments that are on");
        assert!(page.items.is_empty());
        assert_eq!(page.next, None);
    }

    /// Today the watch page itself says that comments are turned off, and
    /// gives no token (`marks_live_and_upcoming_videos`). Should the answer to
    /// a token say it instead, it is read the same way. That answer is made up
    /// here around the message of the watch page.
    #[test]
    fn comments_that_are_turned_off_are_not_an_empty_page() {
        let watch = fixture("watch_live.json");
        let message = find(&watch, "messageRenderer").expect("the message");
        assert_eq!(text(&message["text"]).as_deref(), Some("Comments are turned off. Learn more"));
        let page = json!({ "onResponseReceivedEndpoints": [{ "reloadContinuationItemsCommand": {
            "targetId": "comments-section",
            "continuationItems": [{ "messageRenderer": message }],
            "slot": "RELOAD_CONTINUATION_SLOT_BODY"
        } }] });
        assert!(video_comments(&page).expect("a page").is_none());
    }

    /// The format YouTube used before the entities, which it may still serve
    /// somewhere. Written by hand: none could be captured.
    #[test]
    fn reads_comments_in_the_older_format() {
        let page = json!({ "onResponseReceivedEndpoints": [{ "reloadContinuationItemsCommand": { "continuationItems": [
            { "commentThreadRenderer": {
                "comment": { "commentRenderer": {
                    "commentId": "Ugold1",
                    "authorText": { "simpleText": "@old" },
                    "contentText": { "runs": [{ "text": "first\n" }, { "text": "comment" }] },
                    "publishedTimeText": { "runs": [{ "text": "1 year ago" }] },
                    "voteCount": { "simpleText": "1.2K" }
                } },
                "replies": { "commentRepliesRenderer": { "contents": [{ "continuationItemRenderer": {
                    "continuationEndpoint": { "continuationCommand": { "token": "replies-to-old1" } }
                } }] } }
            } },
            { "commentThreadRenderer": { "comment": { "commentRenderer": {
                "commentId": "Ugold2",
                "authorText": { "simpleText": "@quiet" },
                "contentText": { "simpleText": "second" },
                "publishedTimeText": { "runs": [{ "text": "1 year ago" }] }
            } } } },
            { "continuationItemRenderer": {
                "continuationEndpoint": { "continuationCommand": { "token": "next-page" } }
            } }
        ] } }] });
        let comment = |id: &str, author: &str, text: &str, likes: &str, replies: Option<&str>| Comment {
            id: id.into(),
            author: author.into(),
            text: text.into(),
            likes: likes.into(),
            published: "1 year ago".into(),
            replies: replies.map(str::to_owned),
            reply_count: String::new(),
        };
        let found = parse_comments(&page).expect("a page");
        assert_eq!(
            found.items,
            [
                comment("Ugold1", "@old", "first\ncomment", "1.2K", Some("replies-to-old1")),
                comment("Ugold2", "@quiet", "second", "", None),
            ]
        );
        assert_eq!(found.next.as_deref(), Some("next-page"));

        // Replies were the same entry without the thread around it.
        let replies = json!({ "onResponseReceivedEndpoints": [{ "appendContinuationItemsAction": {
            "continuationItems": [{ "commentRenderer": {
                "commentId": "Ugold1.r1",
                "authorText": { "simpleText": "@answer" },
                "contentText": { "simpleText": "a reply" },
                "publishedTimeText": { "runs": [{ "text": "1 year ago" }] },
                "voteCount": { "simpleText": "3" }
            } }]
        } }] });
        let found = parse_comments(&replies).expect("replies");
        assert_eq!(found.items, [comment("Ugold1.r1", "@answer", "a reply", "3", None)]);
        assert_eq!(found.next, None);
    }

    /// One comment whose text is missing costs that comment, not the page.
    #[test]
    fn skips_a_comment_it_cannot_read() {
        let mut page = fixture("comments.json");
        let texts = page["frameworkUpdates"]["entityBatchUpdate"]["mutations"].as_array_mut().expect("the texts");
        assert_eq!(texts[1]["payload"]["commentEntityPayload"]["author"]["displayName"], "@RajendraYadav-uq4jf");
        texts.remove(1);
        let found = parse_comments(&page).expect("a page");
        let authors: Vec<&str> = found.items.iter().map(|comment| comment.author.as_str()).collect();
        assert_eq!(authors, ["@jztr404", "@cwbxu", "@averangesoulsgamesenjoyer"]);
        assert!(found.next.is_some());
    }

    /// The same page with its comments under a name this crate does not know.
    #[test]
    fn a_comment_list_it_cannot_read_is_an_error() {
        let renamed = crate::fixture_text("comments.json").replace("commentThreadRenderer", "commentThreadViewModel");
        let page: Value = serde_json::from_str(&renamed).expect("json");
        assert_eq!(parse_comments(&page).err().as_deref(), Some("YouTube changed this page"));
        assert_eq!(video_comments(&page).err().as_deref(), Some("YouTube changed this page"));

        // And with the list itself under one: the texts arrived, their places did not.
        let renamed = crate::fixture_text("comments.json").replace("continuationItems", "items");
        let page: Value = serde_json::from_str(&renamed).expect("json");
        assert_eq!(parse_comments(&page).err().as_deref(), Some("YouTube changed this page"));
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
        assert!(matches!(watch.comments, CommentSection::Token(_)));
        println!(
            "video: {} by {}, {} views, {} likes, {} related",
            watch.detail.card.title,
            watch.detail.card.channel_name,
            watch.detail.card.views,
            watch.detail.likes,
            watch.detail.related.len()
        );
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_comments() {
        let youtube = YouTube::new();
        let watch = youtube.video("dQw4w9WgXcQ").await.expect("a watch page");
        let CommentSection::Token(token) = watch.comments else { panic!("a token for the comments") };
        let page = youtube.comments(&token).await.expect("an answer").expect("comments that are on");
        assert!(!page.items.is_empty());
        assert!(page.items.iter().all(|comment| !comment.author.is_empty() && !comment.text.is_empty()));
        let next = page.next.as_deref().expect("a token for more");
        let more = youtube.comments(next).await.expect("an answer").expect("comments that are on");
        assert!(!more.items.is_empty());
        assert!(more.items.iter().all(|comment| page.items.iter().all(|shown| shown.id != comment.id)));
        let answered = page.items.iter().find(|comment| comment.replies.is_some()).expect("a comment with replies");
        let replies = youtube.replies(answered.replies.as_deref().unwrap_or_default()).await.expect("replies");
        assert!(!replies.items.is_empty());
        assert!(replies.items.iter().all(|reply| reply.id.starts_with(&format!("{}.", answered.id))));
        println!(
            "comments: {} then {} more; the first by {} with {} likes, {}; {} of its {} replies",
            page.items.len(),
            more.items.len(),
            page.items[0].author,
            page.items[0].likes,
            page.items[0].published,
            replies.items.len(),
            answered.reply_count
        );
    }
}
