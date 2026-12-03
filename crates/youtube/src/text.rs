// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text the app reads for itself: chapters in descriptions, numbered parts in
//! titles, WebVTT captions, and the metadata the bundled yt-dlp prints.

use crate::parse::{unix_date, unix_now};
use crate::{Chapter, SeriesPoint, VideoCard, VideoDetail};
use serde_json::Value;

/// Pull chapters out of a description that lists leading timestamps, which is
/// how most long walkthroughs are organised. Two or more increasing stamps are
/// required so a stray "12:34" in prose is not mistaken for a chapter list.
pub fn parse_chapters(description: &str) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    for line in description.lines().take(400) {
        let line = line.trim();
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line);
        let Some((seconds, rest)) = leading_stamp(line) else {
            continue;
        };
        if !(0..=24 * 3600).contains(&seconds) {
            continue;
        }
        let title = rest
            .trim_start_matches(|ch: char| {
                ch.is_whitespace() || matches!(ch, '-' | '–' | '—' | ':' | '|' | '·')
            })
            .trim();
        if title.is_empty() || title.chars().count() > 120 {
            continue;
        }
        if chapters
            .last()
            .map(|chapter| seconds <= chapter.seconds)
            .unwrap_or(false)
        {
            continue;
        }
        chapters.push(Chapter {
            seconds,
            title: title.to_string(),
        });
        if chapters.len() >= 40 {
            break;
        }
    }
    if chapters.len() >= 2 {
        chapters
    } else {
        Vec::new()
    }
}

/// `0:00`, `12:34` or `1:02:03` at the start of a line, followed by a
/// separator or the chapter name.
fn leading_stamp(line: &str) -> Option<(i64, &str)> {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    // Up to three digits before the colon: walkthroughs often pass 99
    // minutes, which is written as `102:15`.
    if index == 0 || index > 3 {
        return None;
    }
    let mut cursor = index;
    let mut parts = 1;
    while cursor < bytes.len() && (bytes[cursor] == b':' || bytes[cursor].is_ascii_digit()) {
        if bytes[cursor] == b':' {
            parts += 1;
        }
        cursor += 1;
    }
    if !(2..=3).contains(&parts) {
        return None;
    }
    let stamp = &line[..cursor];
    let rest = &line[cursor..];
    if rest
        .chars()
        .next()
        .is_some_and(|ch| {
            !ch.is_whitespace() && !matches!(ch, '-' | '–' | '—' | ':' | '|' | '·')
        })
    {
        return None;
    }
    let mut seconds = 0i64;
    for piece in stamp.split(':') {
        seconds = seconds * 60 + piece.parse::<i64>().ok()?;
    }
    Some((seconds, rest))
}

/// Find a part/episode number and the stable text before it, so "Part 12" and
/// "Episode 12" can be matched against the next item from the same channel.
pub fn series_point(title: &str) -> Option<SeriesPoint> {
    let lower = title.to_lowercase();
    let markers = ["episode", "part", "ep.", "pt.", "ep", "pt"];
    let mut found: Option<(usize, u32)> = None;

    for marker in markers {
        let mut from = 0;
        while let Some(offset) = lower[from..].find(marker) {
            let start = from + offset;
            let end = start + marker.len();
            let before_ok = start == 0 || !lower.as_bytes()[start - 1].is_ascii_alphanumeric();
            let after = &lower[end..];
            let next = after.chars().next();
            let boundary_ok = next
                .map(|ch| {
                    ch.is_whitespace() || ch.is_ascii_digit() || matches!(ch, '#' | '.' | ':' | '-' | '–')
                })
                .unwrap_or(false);
            if before_ok && boundary_ok {
                let trimmed = after.trim_start_matches(|ch: char| {
                    ch.is_whitespace() || matches!(ch, '#' | '.' | ':' | '-' | '–')
                });
                let digits: String = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).collect();
                if let Ok(number) = digits.parse::<u32>() {
                    if (1..=9999).contains(&number) {
                        found = Some((start, number));
                        break;
                    }
                }
            }
            from = end;
        }
        if found.is_some() {
            break;
        }
    }

    // "Game #12" is common too.
    if found.is_none() {
        let mut from = 0;
        while let Some(offset) = lower[from..].find('#') {
            let start = from + offset;
            let digits: String = lower[start + 1..]
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if let Ok(number) = digits.parse::<u32>() {
                if (1..=9999).contains(&number) {
                    found = Some((start, number));
                    break;
                }
            }
            from = start + 1;
        }
    }

    let (start, number) = found?;
    let prefix = title[..start]
        .trim_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '-' | '–' | '—' | ':' | '|' | '·' | '.')
        })
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if prefix.chars().count() > 120 {
        return None;
    }
    Some(SeriesPoint { prefix, number })
}

/// The next part in the same channel's series, when the related list has it.
pub fn next_episode(
    current_title: &str,
    cards: &[VideoCard],
    channel_id: &str,
) -> Option<VideoCard> {
    let current = series_point(current_title)?;
    let target = current.number + 1;
    let mut best: Option<(u8, &VideoCard)> = None;
    for card in cards {
        if !channel_id.is_empty() && !card.channel_id.is_empty() && card.channel_id != channel_id {
            continue;
        }
        let Some(point) = series_point(&card.title) else {
            continue;
        };
        if point.number != target {
            continue;
        }
        let score = if point.prefix == current.prefix {
            3
        } else if point.prefix.is_empty() || current.prefix.is_empty() {
            2
        } else if point.prefix.contains(&current.prefix)
            || current.prefix.contains(&point.prefix)
        {
            1
        } else {
            0
        };
        if score > 0 && best.map(|(best, _)| score > best).unwrap_or(true) {
            best = Some((score, card));
            if score == 3 {
                break;
            }
        }
    }
    best.map(|(_, card)| card.clone())
}

/// Turn a WebVTT caption file into `[h:mm:ss] text` lines, dropping cue
/// numbers, styling tags and the rolling duplicates YouTube's automatic
/// captions repeat on every cue.
pub fn vtt_to_transcript(raw: &str) -> String {
    let mut out = String::new();
    let mut cue = String::new();
    let mut last = String::new();

    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty()
            || line == "WEBVTT"
            || line.starts_with("NOTE")
            || line.starts_with("Kind:")
            || line.starts_with("Language:")
        {
            continue;
        }
        if line.contains("-->") {
            cue = line
                .split("-->")
                .next()
                .map(|start| format_stamp(start.trim()))
                .unwrap_or_default();
            continue;
        }
        if line.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let text = strip_vtt_tags(line);
        if text.is_empty() || text == last {
            continue;
        }
        last = text.clone();
        if !cue.is_empty() {
            out.push('[');
            out.push_str(&cue);
            out.push_str("] ");
        }
        out.push_str(&text);
        out.push('\n');
    }
    out.trim().to_string()
}

fn strip_vtt_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_tag = false;
    for ch in line.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .trim()
        .to_string()
}

/// `00:01:23.450` or `01:23.450` to `1:23`.
fn format_stamp(raw: &str) -> String {
    let raw = raw.split_whitespace().next().unwrap_or(raw);
    let mut parts = raw.split(':');
    let first = parts.next().unwrap_or("0");
    let second = parts.next();
    let third = parts.next();
    let (hours, minutes, seconds) = match (second, third) {
        (Some(minutes), Some(seconds)) => (first, minutes, seconds),
        (Some(seconds), None) => ("0", first, seconds),
        _ => ("0", "0", first),
    };
    let hours: i64 = hours.trim().parse().unwrap_or(0);
    let minutes: i64 = minutes.trim().parse().unwrap_or(0);
    let seconds: i64 = seconds.split('.').next().unwrap_or("0").trim().parse().unwrap_or(0);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// yt-dlp descriptions are plain text (keep literal angle brackets and ampersands).
pub fn ytdlp_detail(value: &Value, id: &str) -> Result<VideoDetail, String> {
    let description = value.get("description").and_then(Value::as_str);
    let title = s(value, "title");
    if value.get("id").and_then(Value::as_str) != Some(id) || title.trim().is_empty() {
        return Err("Invalid video metadata".into());
    }
    let description = description.ok_or("The source did not return a description field")?;
    let published_unix = upload_date(&s(value, "upload_date")).unwrap_or(0);
    Ok(VideoDetail {
        card: VideoCard {
            id: id.to_string(),
            title,
            channel_name: s(value, "channel"),
            channel_id: s(value, "channel_id"),
            channel_avatar: String::new(),
            duration: value.get("duration").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as i64,
            views: value.get("view_count").and_then(Value::as_u64).unwrap_or(0),
            published: relative_date(published_unix),
            published_unix,
            thumbnail: crate::thumbnail(id),
            live: false,
        },
        description: description.trim().to_string(),
        likes: 0,
        related: Vec::new(),
    })
}

/// yt-dlp's `upload_date`, `20091025`, as midnight UTC of that day.
fn upload_date(raw: &str) -> Option<i64> {
    if raw.len() != 8 || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |range: std::ops::Range<usize>| raw[range].parse::<i64>().ok();
    unix_date(number(0..4)?, number(4..6)?, number(6..8)?)
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).map(|x| x.to_string()).unwrap_or_default()
}

fn relative_date(unix: i64) -> String {
    if unix <= 0 {
        return String::new();
    }
    let days = (unix_now() - unix) / 86_400;
    match days {
        0 => "today".into(),
        1 => "1 day ago".into(),
        2..=30 => format!("{days} days ago"),
        31..=364 => {
            let months = days / 30;
            if months <= 1 { "1 month ago".into() } else { format!("{months} months ago") }
        }
        _ => {
            let years = days / 365;
            if years <= 1 { "1 year ago".into() } else { format!("{years} years ago") }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_vtt_into_stamped_transcript() {
        let raw = "WEBVTT\n\n1\n00:00:01.000 --> 00:00:03.000\nHello <c>there</c>\n\n2\n00:01:05.500 --> 00:01:08.000\nHello there\n\n3\n00:01:05.500 --> 00:01:08.000\nSecond line &amp; more\n";
        let text = vtt_to_transcript(raw);
        assert_eq!(text, "[0:01] Hello there\n[1:05] Second line & more");
    }

    #[test]
    fn parses_chapters_only_from_leading_stamps() {
        let description = "Support the channel: https://example.com\n\n00:00 Intro\n02:15 First boss\n1:04:30 Ending\n\nThanks for watching!";
        let chapters = parse_chapters(description);
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[0].seconds, 0);
        assert_eq!(chapters[1].title, "First boss");
        assert_eq!(chapters[2].seconds, 3870);
    }

    #[test]
    fn chapters_need_two_increasing_entries() {
        assert!(parse_chapters("12:34 one line only").is_empty());
        assert!(parse_chapters("10:00 A\n05:00 B").is_empty());
    }

    #[test]
    fn detects_part_and_episode_numbers() {
        assert_eq!(
            series_point("Elden Ring Walkthrough - Part 12: Liurnia"),
            Some(SeriesPoint {
                prefix: "elden ring walkthrough".into(),
                number: 12
            })
        );
        assert_eq!(
            series_point("Hollow Knight Ep. 7 - Mantis Lords"),
            Some(SeriesPoint {
                prefix: "hollow knight".into(),
                number: 7
            })
        );
        assert!(series_point("An epic review, no numbers").is_none());
    }

    #[test]
    fn finds_the_next_part_on_the_same_channel() {
        let card = |id: &str, title: &str, channel: &str| VideoCard {
            id: id.into(),
            title: title.into(),
            channel_id: channel.into(),
            channel_name: String::new(),
            channel_avatar: String::new(),
            duration: 0,
            views: 0,
            published: String::new(),
            published_unix: 0,
            thumbnail: String::new(),
            live: false,
        };
        let cards = vec![
            card("aaaaaaaaaaa", "Elden Ring Walkthrough - Part 13", "UC1"),
            card("bbbbbbbbbbb", "Elden Ring Walkthrough - Part 12", "UC1"),
            card("ccccccccccc", "Other Game - Part 12", "UC2"),
        ];
        let next = next_episode("Elden Ring Walkthrough - Part 12", &cards, "UC1")
            .expect("next part");
        assert_eq!(next.id, "aaaaaaaaaaa");
    }

    /// What `yt-dlp --dump-json` prints, cut down to the fields that are read.
    #[test]
    fn reads_yt_dlp_metadata() {
        let raw = serde_json::json!({
            "id": "dQw4w9WgXcQ",
            "title": "Rick Astley - Never Gonna Give You Up (Official Video)",
            "description": "  The official video.\n<Never> & gonna  ",
            "channel": "Rick Astley",
            "channel_id": "UCuAXFkgsw1L7xaCfnd5JJOw",
            "duration": 213.0,
            "view_count": 1_600_000_000u64,
            "upload_date": "20091025"
        });
        let detail = ytdlp_detail(&raw, "dQw4w9WgXcQ").expect("detail");
        assert_eq!(detail.card.id, "dQw4w9WgXcQ");
        assert_eq!(detail.card.title, "Rick Astley - Never Gonna Give You Up (Official Video)");
        assert_eq!(detail.card.channel_name, "Rick Astley");
        assert_eq!(detail.card.channel_id, "UCuAXFkgsw1L7xaCfnd5JJOw");
        assert_eq!(detail.card.duration, 213);
        assert_eq!(detail.card.views, 1_600_000_000);
        // `date -u -d 2009-10-25 +%s`
        assert_eq!(detail.card.published_unix, 1_256_428_800);
        assert!(detail.card.published.ends_with("years ago"), "{}", detail.card.published);
        assert_eq!(detail.card.thumbnail, "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg");
        assert_eq!(detail.description, "The official video.\n<Never> & gonna");

        assert!(ytdlp_detail(&raw, "aaaaaaaaaaa").is_err(), "metadata of another video");
        let mut undated = raw.clone();
        undated["upload_date"] = "2009-10-25".into();
        let detail = ytdlp_detail(&undated, "dQw4w9WgXcQ").expect("detail");
        assert_eq!((detail.card.published_unix, detail.card.published.as_str()), (0, ""));
    }
}
