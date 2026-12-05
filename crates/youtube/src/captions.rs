// SPDX-License-Identifier: AGPL-3.0-or-later
//! Caption tracks, and a video's transcript made from one of them.
//!
//! The tracks come from a `player` call made as the visionOS app, the one
//! call in this crate that is not made as the web client. The web client's
//! caption addresses only answer with a token that YouTube's player script
//! computes; the visionOS ones are signed by YouTube and answer as they are.
//!
//! Observed on 2026-11-29, anonymously: the `baseUrl` of a track with
//! `&fmt=vtt` added returned WebVTT with HTTP 200 and no token, for an
//! uploaded track and for an automatic one. The address carries its own
//! signature and an expiry about seven hours ahead, so it is fetched right
//! away and never stored. If YouTube starts asking for a token here too, the
//! answer has no cues and [`YouTube::transcript`] returns "The caption track
//! could not be read.", which is the app's cue to get the transcript another
//! way.

use crate::parse::{find, text};
use crate::text::vtt_to_transcript;
use crate::{CaptionTrack, YouTube, is_video_id};
use serde_json::Value;

impl YouTube {
    pub async fn caption_tracks(&self, video_id: &str) -> Result<Vec<CaptionTrack>, String> {
        if !is_video_id(video_id) {
            return Err("Invalid video id".into());
        }
        parse_tracks(&self.player(video_id).await?)
    }

    /// Plain-text transcript with `[h:mm:ss]` stamps, ready for a summary.
    pub async fn transcript(&self, video_id: &str) -> Result<String, String> {
        self.transcript_with_track(video_id).await.map(|(_, text)| text)
    }

    /// Caption track label and timestamped transcript text.
    pub async fn transcript_with_track(&self, video_id: &str) -> Result<(String, String), String> {
        let tracks = self.caption_tracks(video_id).await?;
        let track = preferred(&tracks).ok_or("This video has no captions.")?;
        let text = read_vtt(&self.get(&format!("{}&fmt=vtt", track.url)).await?)?;
        let label = if track.label.is_empty() { &track.language } else { &track.label };
        Ok((label.clone(), text))
    }
}

fn parse_tracks(player: &Value) -> Result<Vec<CaptionTrack>, String> {
    // A video that cannot be played has no captions either; saying that it
    // has none would hide why.
    let status = &player["playabilityStatus"];
    if status["status"].as_str().is_some_and(|status| status != "OK") {
        return Err(status["reason"].as_str().unwrap_or("Video unavailable").to_owned());
    }
    let tracks = find(player, "captionTracks").and_then(Value::as_array).into_iter().flatten();
    Ok(tracks
        .filter_map(|track| {
            Some(CaptionTrack {
                label: text(&track["name"]).unwrap_or_default(),
                language: track["languageCode"].as_str().unwrap_or_default().to_owned(),
                url: track["baseUrl"].as_str()?.to_owned(),
            })
        })
        .collect())
}

/// The first English track, or the first of any language.
fn preferred(tracks: &[CaptionTrack]) -> Option<&CaptionTrack> {
    let english = |track: &&CaptionTrack| {
        track.language.to_lowercase().starts_with("en") || track.label.to_lowercase().contains("english")
    };
    tracks.iter().find(english).or_else(|| tracks.first())
}

fn read_vtt(raw: &str) -> Result<String, String> {
    if !raw.contains("-->") {
        return Err("The caption track could not be read.".into());
    }
    let transcript = vtt_to_transcript(raw);
    if transcript.is_empty() {
        return Err("The caption track was empty.".into());
    }
    Ok(transcript)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, fixture_text};

    #[test]
    fn lists_caption_tracks() {
        let tracks = parse_tracks(&fixture("player_captions.json")).expect("tracks");
        let labels: Vec<&str> = tracks.iter().map(|track| track.label.as_str()).collect();
        assert_eq!(labels, ["English", "English (auto-generated)", "German (Germany)", "Japanese"]);
        let languages: Vec<&str> = tracks.iter().map(|track| track.language.as_str()).collect();
        assert_eq!(languages, ["en", "en", "de-DE", "ja"]);
        assert_eq!(tracks[0].url, "https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ&lang=en");
        assert_eq!(tracks[1].url, "https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ&kind=asr&lang=en");
    }

    #[test]
    fn prefers_an_english_track() {
        let tracks = parse_tracks(&fixture("player_captions.json")).expect("tracks");
        assert_eq!(preferred(&tracks).map(|track| track.label.as_str()), Some("English"));
        // English wherever it stands in the list, and the first track without it.
        let reversed: Vec<CaptionTrack> = tracks.iter().rev().cloned().collect();
        assert_eq!(preferred(&reversed).map(|track| track.label.as_str()), Some("English (auto-generated)"));
        assert_eq!(preferred(&tracks[2..]).map(|track| track.label.as_str()), Some("German (Germany)"));
        assert!(preferred(&[]).is_none());
    }

    /// The first cues of the automatic English captions, which repeat every
    /// line on the cue after it.
    #[test]
    fn turns_captions_into_a_stamped_transcript() {
        let raw = fixture_text("captions.vtt");
        assert!(raw.contains("<c> strangers</c>") && raw.contains("align:start position:0%"));
        let transcript = read_vtt(&raw).expect("a transcript");
        assert_eq!(
            transcript,
            "[0:00] [Music]\n\
             [0:18] We're no strangers to\n\
             [0:21] love. You know the rules and so do\n\
             [0:25] I. I feel commitments from what I'm\n\
             [0:29] thinking\n\
             [0:30] of. You wouldn't get this from any other"
        );
    }

    #[test]
    fn an_answer_without_captions_is_an_error() {
        assert_eq!(read_vtt("").err().as_deref(), Some("The caption track could not be read."));
        let silent = "WEBVTT\nKind: captions\nLanguage: en\n\n00:00:00.320 --> 00:00:18.790\n \n";
        assert_eq!(read_vtt(silent).err().as_deref(), Some("The caption track was empty."));
    }

    #[test]
    fn a_video_that_cannot_be_played_is_an_error() {
        let found = parse_tracks(&fixture("player_unavailable.json"));
        assert_eq!(found.err().as_deref(), Some("This video is unavailable"));
    }

    #[tokio::test]
    async fn refuses_a_malformed_video_id() {
        let youtube = YouTube::new();
        assert_eq!(youtube.caption_tracks("dQw4w9WgXc/").await.err().as_deref(), Some("Invalid video id"));
        assert_eq!(youtube.transcript("dQw4w9WgXc/").await.err().as_deref(), Some("Invalid video id"));
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_transcript() {
        let youtube = YouTube::new();
        let tracks = youtube.caption_tracks("dQw4w9WgXcQ").await.expect("tracks");
        assert!(tracks.iter().any(|track| track.language == "en"));
        let transcript = youtube.transcript("dQw4w9WgXcQ").await.expect("a transcript");
        let first = transcript.lines().next().expect("a first line");
        assert!(first.starts_with("[0:"), "{first}");
        assert!(transcript.lines().count() > 20);
        println!("transcript: {} tracks, {} lines, first: {first}", tracks.len(), transcript.lines().count());
    }
}
