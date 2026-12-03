//! SponsorBlock skipping, on by default.
//!
//! SponsorBlock is a community database of intro/outro/sponsor ranges. Asking
//! it about a video is a request to a third party, so the lookup never names
//! the video: it sends the first four characters of the id's SHA-256 and picks
//! its own video out of everything that shares them. The user chooses which
//! categories are skipped, and can turn the whole feature off.

use rusqlite::Connection;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::Duration;

/// The service's own host. A mirror would see the same lookups, run by someone
/// nobody here has checked.
const HOST: &str = "https://sponsor.ajay.app";

#[derive(Clone, Debug)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub category: String,
}

/// Everything the service knows about one of the videos sharing a prefix.
#[derive(Deserialize)]
struct RawVideo {
    #[serde(rename = "videoID", default)]
    video_id: String,
    #[serde(default)]
    segments: Vec<RawEntry>,
}

#[derive(Deserialize)]
struct RawEntry {
    #[serde(default)]
    category: String,
    #[serde(rename = "actionType", default)]
    action_type: String,
    segment: Vec<f64>,
}

impl RawEntry {
    fn into_segment(self) -> Option<Segment> {
        if self.segment.len() < 2 {
            return None;
        }
        let start = self.segment[0];
        let end = self.segment[1];
        if !start.is_finite() || !end.is_finite() || end <= start {
            return None;
        }
        // `mute` and `poi` are not skip actions; treating them as skips would
        // jump over content the user asked to hear or see.
        if !self.action_type.is_empty() && self.action_type != "skip" {
            return None;
        }
        Some(Segment {
            start,
            end,
            category: self.category,
        })
    }
}

/// Where to ask about `video_id` without saying which video it is.
fn lookup_url(video_id: &str) -> String {
    let digest = Sha256::digest(video_id.as_bytes());
    format!("{HOST}/api/skipSegments/{:02x}{:02x}", digest[0], digest[1])
}

/// The ranges for `video_id` out of an answer covering every video that shares
/// its prefix.
fn segments_for(video_id: &str, body: &str) -> Result<Vec<Segment>, String> {
    let videos: Vec<RawVideo> = serde_json::from_str(body)
        .map_err(|_| "SponsorBlock returned an unexpected response".to_string())?;
    Ok(videos
        .into_iter()
        .filter(|video| video.video_id == video_id)
        .flat_map(|video| video.segments)
        .filter_map(RawEntry::into_segment)
        .collect())
}

/// Fetch skippable ranges for one video. An empty database answer (404) is a
/// normal result, not an error.
pub async fn segments(video_id: &str, categories: &[String]) -> Result<Vec<Segment>, String> {
    if categories.is_empty() {
        return Ok(Vec::new());
    }
    let categories = serde_json::to_string(categories).map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(6))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(lookup_url(video_id))
        .query(&[("categories", categories.as_str())])
        .send()
        .await
        .map_err(|e| format!("SponsorBlock: {}", e.without_url()))?;

    if response.status().as_u16() == 404 {
        return Ok(Vec::new());
    }
    if !response.status().is_success() {
        return Err(format!(
            "SponsorBlock returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let body = response
        .text()
        .await
        .map_err(|_| "SponsorBlock returned an unexpected response".to_string())?;
    segments_for(video_id, &body)
}

/// Whether skipping is on. It is unless the user turned it off.
///
/// Earlier versions kept it off and wrote that "off" on every "Save settings",
/// chosen or not, so the first launch of this version turns it on once and
/// remembers having done so. A later "off" is then the user's own.
pub fn enabled(conn: &Connection) -> bool {
    if crate::db::get_setting(conn, "sponsor_default_on").is_none() {
        let _ = crate::db::set_setting(conn, "sponsor_enabled", "1");
        let _ = crate::db::set_setting(conn, "sponsor_default_on", "1");
    }
    crate::db::get_setting(conn, "sponsor_enabled")
        .map(|value| value != "0")
        .unwrap_or(true)
}

/// Where playback should jump when it is inside a skippable range.
pub fn skip_target(segments: &[Segment], position: f64) -> Option<f64> {
    segments
        .iter()
        .find(|segment| position >= segment.start - 0.25 && position < segment.end - 0.75)
        .map(|segment| segment.end)
}

pub fn parse_categories(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|category| category.trim().to_lowercase())
        .filter(|category| !category.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(start: f64, end: f64) -> Segment {
        Segment {
            start,
            end,
            category: "sponsor".into(),
        }
    }

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        crate::db::init(&conn).expect("init");
        conn
    }

    #[test]
    fn is_on_until_the_user_turns_it_off() {
        let fresh = memory_db();
        assert!(enabled(&fresh));

        // "0" left behind by an earlier version's Save button is not a choice.
        let upgraded = memory_db();
        crate::db::set_setting(&upgraded, "sponsor_enabled", "0").unwrap();
        assert!(enabled(&upgraded));

        // Turned off after that, it stays off.
        crate::db::set_setting(&upgraded, "sponsor_enabled", "0").unwrap();
        assert!(!enabled(&upgraded));
        assert!(!enabled(&upgraded));
    }

    #[test]
    fn the_lookup_never_names_the_video() {
        // sha256("dQw4w9WgXcQ") starts with 5f6b, per `printf dQw4w9WgXcQ | sha256sum`.
        let url = lookup_url("dQw4w9WgXcQ");
        assert_eq!(url, "https://sponsor.ajay.app/api/skipSegments/5f6b");
        assert!(!url.contains("dQw4w9WgXcQ"));
    }

    #[test]
    fn keeps_only_the_segments_of_the_video_asked_about() {
        let body = r#"[
            {"videoID": "aaaaaaaaaaa", "segments": [{"category": "sponsor", "actionType": "skip", "segment": [1.0, 2.0]}]},
            {"videoID": "dQw4w9WgXcQ", "segments": [
                {"category": "sponsor", "actionType": "skip", "segment": [10.0, 20.0]},
                {"category": "intro", "actionType": "mute", "segment": [30.0, 40.0]}
            ]},
            {"videoID": "bbbbbbbbbbb", "segments": [{"category": "outro", "actionType": "skip", "segment": [5.0, 6.0]}]}
        ]"#;
        let segments = segments_for("dQw4w9WgXcQ", body).unwrap();
        assert_eq!(segments.len(), 1);
        assert_eq!((segments[0].start, segments[0].end), (10.0, 20.0));
        assert!(segments_for("ccccccccccc", body).unwrap().is_empty());
        assert!(segments_for("dQw4w9WgXcQ", "not json").is_err());
    }

    #[test]
    fn skips_only_inside_a_range() {
        let segments = vec![segment(10.0, 20.0)];
        assert_eq!(skip_target(&segments, 9.0), None);
        assert_eq!(skip_target(&segments, 12.0), Some(20.0));
        // Standing at the end must not bounce the player backwards.
        assert_eq!(skip_target(&segments, 20.0), None);
        assert_eq!(skip_target(&segments, 19.5), None);
    }

    #[test]
    fn parses_and_ignores_duplicate_categories() {
        assert_eq!(
            parse_categories("sponsor, intro , ,outro"),
            vec!["sponsor", "intro", "outro"]
        );
    }

    #[test]
    fn raw_entries_ignore_mute_and_poi() {
        let skip = RawEntry {
            category: "intro".into(),
            action_type: "skip".into(),
            segment: vec![0.0, 5.0],
        }
        .into_segment()
        .expect("skip");
        assert_eq!(skip.end, 5.0);

        assert!(RawEntry {
            category: "sponsor".into(),
            action_type: "mute".into(),
            segment: vec![0.0, 5.0],
        }
        .into_segment()
        .is_none());
        assert!(RawEntry {
            category: "sponsor".into(),
            action_type: String::new(),
            segment: vec![0.0],
        }
        .into_segment()
        .is_none());
    }
}
