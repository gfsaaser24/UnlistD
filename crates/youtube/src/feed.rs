// SPDX-License-Identifier: AGPL-3.0-or-later
//! A channel's newest videos and live streams, for the subscriptions feed.
//!
//! YouTube publishes them as two small Atom feeds per channel, one of videos
//! and one of live streams and their recordings, with exact upload times and
//! without Shorts. The channel's Videos tab is the fallback: it is thirty times
//! the size and only says "3 weeks ago".

use crate::channel::ChannelPage;
use crate::client::http_status;
use crate::parse::{CHANGED, unix_date};
use crate::{VideoCard, YouTube, is_channel_id, is_video_id, thumbnail};

pub(crate) const FEEDS: &str = "https://www.youtube.com/feeds/videos.xml";

/// Where a channel's newest videos were read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedSource {
    /// Upload times are exact; lengths and whether a stream is live are unknown.
    Rss,
    /// Upload times are approximate, and live streams are not listed.
    VideosTab,
}

/// A channel's newest videos, newest first. A channel with nothing to show has
/// none, which is an answer and not a failure.
#[derive(Clone, Debug)]
pub struct ChannelFeed {
    pub videos: Vec<VideoCard>,
    pub source: FeedSource,
    /// Only the Videos tab carries the channel's avatar; empty from RSS.
    pub avatar: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    /// YouTube is turning this client away: HTTP 429, which is also what its
    /// bot check answers with. Asking for more channels makes it last longer,
    /// so whoever is refreshing a list of them stops.
    Blocked,
    /// This channel could not be read. Shown to the user as it is.
    Failed(String),
}

impl YouTube {
    /// A channel's newest videos and live streams: the RSS feeds first, and
    /// the Videos tab when they fail.
    pub async fn channel_feed(&self, id: &str) -> Result<ChannelFeed, FeedError> {
        match self.channel_feed_rss(id).await {
            Err(FeedError::Failed(_)) => self.channel_feed_tab(id).await,
            answer => answer,
        }
    }

    /// The first half of [`YouTube::channel_feed`] alone. A refresh of many
    /// channels runs the halves separately, because the cheap one can run
    /// wider than the expensive one.
    pub async fn channel_feed_rss(&self, id: &str) -> Result<ChannelFeed, FeedError> {
        if !is_channel_id(id) {
            return Err(FeedError::Failed("Invalid channel id".into()));
        }
        let (videos, live) = (videos_feed_url(id), live_feed_url(id));
        let (videos, live) = tokio::join!(self.get(&videos), self.get(&live));
        match both_feeds(id, videos, live) {
            Feeds::Answered(videos) => Ok(from_rss(videos)),
            Feeds::Blocked => Err(FeedError::Blocked),
            Feeds::Failed(error) => Err(FeedError::Failed(error)),
            Feeds::BothMissing => plain_feed(self.get(&plain_feed_url(id)).await),
        }
    }

    /// The second half: the first page of the channel's Videos tab.
    pub async fn channel_feed_tab(&self, id: &str) -> Result<ChannelFeed, FeedError> {
        from_tab(self.channel(id).await)
    }
}

/// The feed of a channel's videos: its uploads without Shorts and streams.
fn videos_feed_url(channel: &str) -> String {
    format!("{FEEDS}?playlist_id=UULF{}", &channel[2..])
}

/// The feed of a channel's live streams and their recordings.
fn live_feed_url(channel: &str) -> String {
    format!("{FEEDS}?playlist_id=UULV{}", &channel[2..])
}

/// The feed of everything a channel uploads, Shorts included. It is only asked
/// whether the channel exists.
fn plain_feed_url(channel: &str) -> String {
    format!("{FEEDS}?channel_id={channel}")
}

/// What a channel's two feeds add up to.
#[derive(Debug)]
enum Feeds {
    Answered(Vec<VideoCard>),
    Blocked,
    Failed(String),
    /// Neither list exists. Either the channel has nothing in them or the
    /// channel is gone, and only the plain feed can tell which.
    BothMissing,
}

/// The rule for the two feeds of one channel. Each is the text of the feed or
/// the transport's error for it.
///
/// A list that is missing while the other one answered is an empty list. The
/// streams are also done without when their list fails some other way beside
/// videos that answered, because the Videos tab would not bring them back.
/// Videos that fail that way are a failure: the Videos tab has them.
fn both_feeds(channel: &str, videos: Result<String, String>, live: Result<String, String>) -> Feeds {
    let read = |answer: Result<String, String>| answer.and_then(|xml| parse_feed(&xml, channel));
    match (read(videos), read(live)) {
        (Err(error), _) | (_, Err(error)) if http_status(&error) == Some(429) => Feeds::Blocked,
        (Ok(mut videos), Ok(streams)) => {
            videos.extend(streams);
            videos.sort_by_key(|card| std::cmp::Reverse(card.published_unix));
            Feeds::Answered(videos)
        }
        (Ok(videos), Err(_)) => Feeds::Answered(videos),
        (Err(error), _) if http_status(&error) != Some(404) => Feeds::Failed(error),
        (Err(_), Ok(streams)) => Feeds::Answered(streams),
        (Err(_), Err(error)) if http_status(&error) == Some(404) => Feeds::BothMissing,
        (Err(_), Err(error)) => Feeds::Failed(error),
    }
}

/// The rule for the plain feed, asked after both lists were missing: when it
/// answers, the channel exists and has nothing to show.
fn plain_feed(answer: Result<String, String>) -> Result<ChannelFeed, FeedError> {
    match answer {
        Ok(_) => Ok(from_rss(Vec::new())),
        Err(error) => Err(failure(error)),
    }
}

fn from_rss(videos: Vec<VideoCard>) -> ChannelFeed {
    ChannelFeed { videos, source: FeedSource::Rss, avatar: String::new() }
}

fn from_tab(page: Result<ChannelPage, String>) -> Result<ChannelFeed, FeedError> {
    let channel = page.map_err(failure)?.channel;
    Ok(ChannelFeed { videos: channel.videos, source: FeedSource::VideosTab, avatar: channel.avatar })
}

fn failure(error: String) -> FeedError {
    if http_status(&error) == Some(429) { FeedError::Blocked } else { FeedError::Failed(error) }
}

/// The videos of one feed, in the feed's order, which is newest first.
///
/// A channel's list of streams can hold one that another channel broadcast.
/// Every card still carries the channel whose feed this is: the feed is shown
/// to someone who follows that channel, not the other one.
pub(crate) fn parse_feed(xml: &str, channel: &str) -> Result<Vec<VideoCard>, String> {
    if !xml.contains("<feed") {
        return Err("YouTube sent an unreadable answer".into());
    }
    let mut entries = xml.split("<entry>").peekable();
    let name = unescape(element(entries.next().unwrap_or_default(), "name").unwrap_or_default());
    let held = entries.peek().is_some();
    let cards: Vec<VideoCard> = entries.filter_map(|entry| entry_card(entry, channel, &name)).collect();
    // A channel without uploads has a feed without entries. Entries of which
    // none could be read are a feed YouTube changed, and the Videos tab may
    // still have them.
    if held && cards.is_empty() {
        return Err(CHANGED.into());
    }
    Ok(cards)
}

fn entry_card(entry: &str, channel: &str, name: &str) -> Option<VideoCard> {
    let id = element(entry, "yt:videoId").filter(|id| is_video_id(id))?;
    let views = entry.split_once("<media:statistics views=\"").and_then(|(_, rest)| rest.split_once('"'));
    Some(VideoCard {
        id: id.to_owned(),
        // The entry's own title comes before the `media:title` that repeats it.
        title: unescape(element(entry, "title")?),
        channel_id: channel.to_owned(),
        channel_name: name.to_owned(),
        channel_avatar: String::new(),
        duration: 0,
        views: views.and_then(|(count, _)| count.parse().ok()).unwrap_or(0),
        // Left to whoever shows the card: a feed is kept for days, and a
        // written age would be wrong by then.
        published: String::new(),
        published_unix: parse_time(element(entry, "published")?)?,
        thumbnail: thumbnail(id),
        live: false,
    })
}

/// The text between `<tag>` and `</tag>`, the first time the tag appears.
pub(crate) fn element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = xml.split_once(&format!("<{tag}>"))?;
    Some(rest.split_once(&format!("</{tag}>"))?.0)
}

/// Text as it was before XML escaped it. `&amp;` goes last, so that an
/// escaped `&lt;` in a title is not read as `<`.
fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// `2026-11-26T17:00:09+00:00` to unix seconds.
fn parse_time(stamp: &str) -> Option<i64> {
    let (date, time) = stamp.split_once('T')?;
    let mut date = date.split('-').map(|part| part.parse::<i64>().ok());
    let day = unix_date(date.next()??, date.next()??, date.next()??)?;
    let clock = time.get(..8)?;
    let mut parts = clock.split(':').map(|part| part.parse::<i64>().ok());
    let seconds = parts.next()?? * 3_600 + parts.next()?? * 60 + parts.next()??;
    let offset = match time.get(8..)? {
        "Z" => 0,
        zone => {
            let (hours, minutes) = zone.get(1..)?.split_once(':')?;
            let ahead = hours.parse::<i64>().ok()? * 3_600 + minutes.parse::<i64>().ok()? * 60;
            if zone.starts_with('-') { -ahead } else { ahead }
        }
    };
    Some(day + seconds - offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelSummary, fixture_text};

    const RICK: &str = "UCuAXFkgsw1L7xaCfnd5JJOw";

    fn refused(status: u16) -> Result<String, String> {
        crate::client::ensure_success(status).map(|()| String::new())
    }

    fn ids(cards: &[VideoCard]) -> Vec<&str> {
        cards.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn reads_a_feed_of_videos() {
        let videos = parse_feed(&fixture_text("feed_videos.xml"), RICK).expect("a feed");
        assert_eq!(ids(&videos), ["4uPCwfHYAlk", "PXC_PYeB6F8", "dE2TxYSDy4Y", "2v3XUO0l7eE"]);
        let times: Vec<i64> = videos.iter().map(|card| card.published_unix).collect();
        // `date -u -d 2026-11-26T17:00:09Z +%s`, and so on.
        assert_eq!(times, [1_795_712_409, 1_782_489_607, 1_781_884_806, 1_761_391_365]);
        let views: Vec<u64> = videos.iter().map(|card| card.views).collect();
        assert_eq!(views, [16_716, 126_923, 41_053, 57_943]);
        assert!(videos.iter().all(|card| card.channel_id == RICK && card.channel_name == "Rick Astley"));

        let first = &videos[0];
        assert_eq!(first.title, "Rick Astley - Hold Me In Your Arms (Lyric Video)");
        assert_eq!(first.thumbnail, "https://i.ytimg.com/vi/4uPCwfHYAlk/mqdefault.jpg");
        // A feed says neither how long a video is nor whether it is live now.
        assert_eq!(first.duration, 0);
        assert!(!first.live);
        assert_eq!(first.channel_avatar, "");
        assert_eq!(videos[2].title, "Rick Astley - '50' Track By Track (10 Years Later)");
        assert_eq!(videos[3].title, "Absolutely!!! Rick ❤️");
    }

    /// The second stream in this list was broadcast by another channel.
    #[test]
    fn puts_the_feeds_channel_on_every_stream() {
        let streams = parse_feed(&fixture_text("feed_live.xml"), RICK).expect("a feed");
        assert_eq!(ids(&streams), ["YDl88bMN64E", "7jIkNN_OK1E"]);
        assert_eq!(streams[0].published_unix, 1_697_487_299);
        assert_eq!(streams[1].published_unix, 1_512_386_993);
        assert_eq!(streams[1].views, 0);
        assert!(streams.iter().all(|card| card.channel_id == RICK && card.channel_name == "Rick Astley"));
    }

    #[test]
    fn reads_the_characters_a_feed_escapes() {
        let xml = "<feed><author><name>Tom &amp; Jerry</name></author>\
            <entry><yt:videoId>dQw4w9WgXcQ</yt:videoId><title>&quot;A&quot; &lt;B&gt; &amp;amp; C</title>\
            <published>2026-11-26T17:00:09+00:00</published></entry></feed>";
        let videos = parse_feed(xml, RICK).expect("a feed");
        assert_eq!(videos[0].title, "\"A\" <B> &amp; C");
        assert_eq!(videos[0].channel_name, "Tom & Jerry");
        assert_eq!(videos[0].views, 0);
    }

    #[test]
    fn refuses_what_is_not_a_feed() {
        let page = "<!DOCTYPE html><html><body>Before you continue</body></html>";
        assert_eq!(parse_feed(page, RICK).expect_err("an error"), "YouTube sent an unreadable answer");
        // A feed without entries is a feed.
        assert!(parse_feed("<feed><title>Videos</title></feed>", RICK).expect("a feed").is_empty());
    }

    /// Entries of which none can be read are a feed YouTube changed, not a
    /// channel without videos.
    #[test]
    fn a_feed_of_unreadable_entries_is_an_error() {
        let renamed = fixture_text("feed_videos.xml").replace("yt:videoId>", "yt:video>");
        assert_eq!(parse_feed(&renamed, RICK).expect_err("an error"), "YouTube changed this page");
        let fractional = fixture_text("feed_videos.xml").replace("+00:00</published>", ".5+00:00</published>");
        assert_eq!(parse_feed(&fractional, RICK).expect_err("an error"), "YouTube changed this page");

        // Videos that fail this way send the channel to its Videos tab.
        let answer = both_feeds(RICK, Ok(renamed.clone()), Ok(fixture_text("feed_live.xml")));
        assert!(matches!(&answer, Feeds::Failed(error) if error == "YouTube changed this page"), "{answer:?}");
        // Streams that fail this way are done without beside videos that answered.
        let streams = fixture_text("feed_live.xml").replace("yt:videoId>", "yt:video>");
        let answer = both_feeds(RICK, Ok(fixture_text("feed_videos.xml")), Ok(streams));
        assert!(matches!(&answer, Feeds::Answered(videos) if videos.len() == 4), "{answer:?}");
    }

    #[test]
    fn reads_a_time_with_its_offset() {
        assert_eq!(parse_time("2026-11-26T17:00:09+00:00"), Some(1_795_712_409));
        assert_eq!(parse_time("2026-11-26T17:00:09Z"), Some(1_795_712_409));
        // `date -u -d 2026-11-26T17:00:09+02:00 +%s`
        assert_eq!(parse_time("2026-11-26T17:00:09+02:00"), Some(1_795_705_209));
        assert_eq!(parse_time("2026-11-26T15:00:09-02:00"), Some(1_795_712_409));
        assert_eq!(parse_time("2026-11-26"), None);
        assert_eq!(parse_time("2026-13-26T17:00:09+00:00"), None);
        assert_eq!(parse_time("yesterday"), None);
    }

    #[test]
    fn asks_for_the_lists_without_shorts() {
        assert_eq!(
            videos_feed_url(RICK),
            "https://www.youtube.com/feeds/videos.xml?playlist_id=UULFuAXFkgsw1L7xaCfnd5JJOw"
        );
        assert_eq!(
            live_feed_url(RICK),
            "https://www.youtube.com/feeds/videos.xml?playlist_id=UULVuAXFkgsw1L7xaCfnd5JJOw"
        );
        assert_eq!(
            plain_feed_url(RICK),
            "https://www.youtube.com/feeds/videos.xml?channel_id=UCuAXFkgsw1L7xaCfnd5JJOw"
        );
    }

    #[test]
    fn a_missing_list_is_an_empty_one() {
        let Feeds::Answered(videos) = both_feeds(RICK, Ok(fixture_text("feed_videos.xml")), refused(404)) else {
            panic!("the videos");
        };
        assert_eq!(videos.len(), 4);
        let Feeds::Answered(streams) = both_feeds(RICK, refused(404), Ok(fixture_text("feed_live.xml"))) else {
            panic!("the streams");
        };
        assert_eq!(streams.len(), 2);
    }

    #[test]
    fn merges_both_lists_newest_first() {
        let answer = both_feeds(RICK, Ok(fixture_text("feed_videos.xml")), Ok(fixture_text("feed_live.xml")));
        let Feeds::Answered(videos) = answer else { panic!("both lists") };
        // The stream of 2023 is older than every video in the other list.
        assert_eq!(
            ids(&videos),
            ["4uPCwfHYAlk", "PXC_PYeB6F8", "dE2TxYSDy4Y", "2v3XUO0l7eE", "YDl88bMN64E", "7jIkNN_OK1E"]
        );
        let answer = both_feeds(RICK, Ok(fixture_text("feed_live.xml")), Ok(fixture_text("feed_videos.xml")));
        let Feeds::Answered(swapped) = answer else { panic!("both lists") };
        assert_eq!(ids(&swapped), ids(&videos));
    }

    #[test]
    fn two_missing_lists_ask_the_plain_feed() {
        assert!(matches!(both_feeds(RICK, refused(404), refused(404)), Feeds::BothMissing));

        // It answers: the channel is there and has nothing to show.
        let empty = plain_feed(Ok(fixture_text("feed_videos.xml"))).expect("an empty channel");
        assert!(empty.videos.is_empty());
        assert_eq!(empty.source, FeedSource::Rss);
        // It is missing too: a failure, which sends the channel to its Videos tab.
        assert_eq!(
            plain_feed(refused(404)).expect_err("an error"),
            FeedError::Failed("YouTube answered HTTP 404".into())
        );
        assert_eq!(
            plain_feed(refused(500)).expect_err("an error"),
            FeedError::Failed("YouTube answered HTTP 500".into())
        );
    }

    #[test]
    fn a_refused_feed_is_a_failure() {
        for status in [403, 500, 503] {
            let answer = both_feeds(RICK, refused(status), refused(status));
            assert!(
                matches!(&answer, Feeds::Failed(error) if *error == format!("YouTube answered HTTP {status}")),
                "{answer:?}"
            );
            assert!(matches!(both_feeds(RICK, refused(status), refused(404)), Feeds::Failed(_)));
            assert!(matches!(both_feeds(RICK, refused(404), refused(status)), Feeds::Failed(_)));
        }
        // Streams that answered do not make up for videos that failed. Videos
        // that answered are shown without the streams that failed.
        let (videos, streams) = (fixture_text("feed_videos.xml"), fixture_text("feed_live.xml"));
        assert!(
            matches!(both_feeds(RICK, refused(503), Ok(streams)), Feeds::Failed(error) if error == "YouTube answered HTTP 503")
        );
        assert!(matches!(both_feeds(RICK, Ok(videos), refused(503)), Feeds::Answered(videos) if videos.len() == 4));
        let down = || Err("Could not connect to YouTube".to_string());
        assert!(
            matches!(both_feeds(RICK, down(), down()), Feeds::Failed(error) if error == "Could not connect to YouTube")
        );
        // A page that is not a feed, such as a consent page.
        let page = || Ok("<html></html>".to_string());
        assert!(matches!(both_feeds(RICK, page(), page()), Feeds::Failed(_)));
    }

    #[test]
    fn a_429_stops_everything() {
        let videos = || Ok(fixture_text("feed_videos.xml"));
        assert!(matches!(both_feeds(RICK, refused(429), refused(429)), Feeds::Blocked));
        assert!(matches!(both_feeds(RICK, videos(), refused(429)), Feeds::Blocked));
        assert!(matches!(both_feeds(RICK, refused(429), refused(404)), Feeds::Blocked));
        assert_eq!(plain_feed(refused(429)).expect_err("an error"), FeedError::Blocked);
        assert_eq!(from_tab(refused(429).map(|_| unreachable!())).expect_err("an error"), FeedError::Blocked);
    }

    #[test]
    fn the_videos_tab_answers_with_its_videos_and_the_avatar() {
        let videos = parse_feed(&fixture_text("feed_videos.xml"), RICK).expect("a feed");
        let channel = ChannelSummary {
            id: RICK.into(),
            name: "Rick Astley".into(),
            avatar: "https://yt3.googleusercontent.com/a=s160".into(),
            banner: String::new(),
            subscribers: 0,
            description: String::new(),
            videos,
            has_podcasts: false,
        };
        let feed = from_tab(Ok(ChannelPage { channel, next: None })).expect("a feed");
        assert_eq!(feed.source, FeedSource::VideosTab);
        assert_eq!(feed.videos.len(), 4);
        assert_eq!(feed.avatar, "https://yt3.googleusercontent.com/a=s160");

        let gone = from_tab(Err("Channel unavailable".into())).expect_err("an error");
        assert_eq!(gone, FeedError::Failed("Channel unavailable".into()));
    }

    #[tokio::test]
    async fn refuses_a_malformed_channel_id() {
        let youtube = YouTube::new();
        let refused = FeedError::Failed("Invalid channel id".into());
        assert_eq!(youtube.channel_feed_rss("UC/../../../../../../etc").await.expect_err("an error"), refused);
        assert_eq!(youtube.channel_feed("@rick").await.expect_err("an error"), refused);
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_channel_feed() {
        let youtube = YouTube::new();
        let feed = youtube.channel_feed(RICK).await.expect("a feed");
        assert_eq!(feed.source, FeedSource::Rss);
        assert!(!feed.videos.is_empty());
        assert!(feed.videos.iter().all(|card| card.channel_id == RICK && card.published_unix > 0));
        assert!(feed.videos.windows(2).all(|pair| pair[0].published_unix >= pair[1].published_unix));

        // A channel id nobody has: both lists and the plain feed are missing,
        // and so is the Videos tab.
        let nobody = youtube.channel_feed("UCaaaaaaaaaaaaaaaaaaaaaa").await;
        assert!(matches!(nobody, Err(FeedError::Failed(_))), "{nobody:?}");
        println!("feed: {} videos from {:?}", feed.videos.len(), feed.source);
    }
}
