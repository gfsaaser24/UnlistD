// SPDX-License-Identifier: AGPL-3.0-or-later
//! The signed-in user's own pages and actions: the one module that asks
//! `client.rs` for a signed request.
//!
//! The typed calls of the account (feeds, history, playlists, actions) are
//! built once a run of `examples/probe.rs` against a real account has shown
//! what YouTube answers. Until then this file holds only what that probe
//! needs, behind the `probe` feature, which the app never enables: nothing in
//! an ordinary build hands a signed answer to code outside the crate.

/// What `examples/probe.rs` needs for its one sitting with a real account:
/// signed answers as YouTube sent them, and the few decisions the probe makes
/// that are worth testing without an account.
#[cfg(feature = "probe")]
pub mod probe {
    use crate::parse::{continuation, find, walk};
    use crate::{YouTube, is_channel_id, session};
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::hash::{BuildHasher, Hasher};
    use std::path::{Path, PathBuf};

    /// One InnerTube call as the signed-in user, answered as YouTube sent it.
    pub async fn signed_call(youtube: &YouTube, endpoint: &str, body: Value) -> Result<Value, String> {
        youtube.signed_call(endpoint, body).await.map(|(answer, _)| answer)
    }

    /// One of the addresses that report what was watched, fetched with the
    /// session's cookies. The core refuses every other address.
    pub async fn signed_get(youtube: &YouTube, url: &str) -> Result<String, String> {
        youtube.signed_get(url).await
    }

    /// Whether `answer` is the page YouTube shows someone who is not signed
    /// in, given how many `items` were read from it.
    ///
    /// Unlike [`YouTube::session_ended`] this does not end the session. The
    /// probe is run to learn whether the test is right, and a wrong "signed
    /// out" must not cost the rest of the sitting.
    pub fn looks_signed_out(answer: &Value, items: usize) -> bool {
        session::is_signed_out_page(answer, items)
    }

    /// The changes the probe makes to an account, each with the one that
    /// takes it back.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Action {
        Like,
        RemoveLike,
        Subscribe,
        Unsubscribe,
        AddToWatchLater,
        RemoveFromWatchLater,
    }

    impl Action {
        /// The path after `youtubei/v1/`. It comes from this list and never
        /// from an answer of YouTube's.
        pub fn endpoint(self) -> &'static str {
            match self {
                Action::Like => "like/like",
                Action::RemoveLike => "like/removelike",
                Action::Subscribe => "subscription/subscribe",
                Action::Unsubscribe => "subscription/unsubscribe",
                Action::AddToWatchLater | Action::RemoveFromWatchLater => "browse/edit_playlist",
            }
        }

        /// The request without its `context`, for the video or channel `id`.
        /// It carries no `params`: whether YouTube accepts the bare body is
        /// one of the things the probe is run to find out.
        pub fn body(self, id: &str) -> Value {
            match self {
                Action::Like | Action::RemoveLike => json!({ "target": { "videoId": id } }),
                Action::Subscribe | Action::Unsubscribe => json!({ "channelIds": [id] }),
                Action::AddToWatchLater => json!({
                    "playlistId": "WL",
                    "actions": [{ "action": "ACTION_ADD_VIDEO", "addedVideoId": id }]
                }),
                Action::RemoveFromWatchLater => json!({
                    "playlistId": "WL",
                    "actions": [{ "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID", "removedVideoId": id }]
                }),
            }
        }

        /// Whether `reply` says the change was made, or `None` when the reply
        /// is not in a shape that says. No shape is known for a rating.
        pub fn confirmed(self, reply: &Value) -> Option<bool> {
            match self {
                Action::Like | Action::RemoveLike => None,
                Action::Subscribe | Action::Unsubscribe => {
                    let subscribed = find(reply, "updateSubscribeButtonAction")?["subscribed"].as_bool()?;
                    Some(subscribed == (self == Action::Subscribe))
                }
                Action::AddToWatchLater | Action::RemoveFromWatchLater => {
                    Some(reply["status"].as_str()? == "STATUS_SUCCEEDED")
                }
            }
        }
    }

    /// Whether `id` is a text anywhere in `answer`, under any name. An account
    /// page names a video or channel only when it lists it, and the probe
    /// holds back a change whenever it does, so this looks as widely as it
    /// can and follows no layout.
    pub fn mentions(answer: &Value, id: &str) -> bool {
        match answer {
            Value::String(text) => text == id,
            Value::Array(items) => items.iter().any(|item| mentions(item, id)),
            Value::Object(map) => map.values().any(|item| mentions(item, id)),
            _ => false,
        }
    }

    /// Whether the account is subscribed to `channel_id`, as far as the
    /// signed watch page (`viewer_state`) and the list of subscribed
    /// `channels` say. `None` when neither says: only a subscribe button for
    /// this very channel can say no, and the watch page has one only for the
    /// channel of the video.
    pub fn subscribed(viewer_state: Option<&Value>, channels: Option<&Value>, channel_id: &str) -> Option<bool> {
        let mut button = None;
        if let Some(viewer_state) = viewer_state {
            walk(viewer_state, &mut |object| {
                if object.get("channelId").and_then(Value::as_str) == Some(channel_id)
                    && let Some(subscribed) = object.get("subscribed").and_then(Value::as_bool)
                {
                    button = Some(button == Some(true) || subscribed);
                }
            });
        }
        if channels.is_some_and(|channels| mentions(channels, channel_id)) {
            return Some(true);
        }
        button
    }

    /// Whether the account has liked or disliked `video_id`, as far as the
    /// signed watch page (`viewer_state`) and the Liked videos list say.
    /// `None` when the watch page names no rating and the list does not hold
    /// the video: the list shows its first page only, and never a dislike.
    pub fn rated(viewer_state: Option<&Value>, liked: Option<&Value>, video_id: &str) -> Option<bool> {
        if liked.is_some_and(|liked| mentions(liked, video_id)) {
            return Some(true);
        }
        let mut statuses = Vec::new();
        walk(viewer_state?, &mut |object| {
            if let Some(status) = object.get("likeStatus").and_then(Value::as_str) {
                statuses.push(status);
            }
        });
        if statuses.is_empty() { None } else { Some(statuses.iter().any(|status| *status != "INDIFFERENT")) }
    }

    /// Whether `video_id` is in a list of the account's, such as Watch later,
    /// going by the first page of it. `None` when the page was not read, or
    /// does not hold the video and has more pages after it.
    pub fn listed(list: Option<&Value>, video_id: &str) -> Option<bool> {
        let list = list?;
        if mentions(list, video_id) {
            return Some(true);
        }
        continuation(list).is_none().then_some(false)
    }

    /// The channels `answer` names, each once. This is a count for the person
    /// reading the probe's output, taken without following any layout: a
    /// page can name channels other than the ones it lists.
    pub fn channel_ids(answer: &Value) -> BTreeSet<String> {
        fn collect(value: &Value, found: &mut BTreeSet<String>) {
            match value {
                Value::String(text) if is_channel_id(text) => {
                    found.insert(text.clone());
                }
                Value::Array(items) => items.iter().for_each(|item| collect(item, found)),
                Value::Object(map) => map.values().for_each(|item| collect(item, found)),
                _ => {}
            }
        }
        let mut found = BTreeSet::new();
        collect(answer, &mut found);
        found
    }

    /// The address that tells YouTube a playback started, built from the
    /// `videostatsPlaybackUrl` of a signed `player` answer. `position` is in
    /// seconds.
    pub fn playback_ping(base: &str, nonce: &str, position: u32) -> Result<reqwest::Url, String> {
        ping(base, nonce, position, false)
    }

    /// The address that tells YouTube the video was watched from its start
    /// to `position` and then closed, built from the `videostatsWatchtimeUrl`
    /// of the same answer.
    pub fn watch_time_ping(base: &str, nonce: &str, position: u32) -> Result<reqwest::Url, String> {
        ping(base, nonce, position, true)
    }

    /// The parameters YouTube's own player adds to a tracking address, as
    /// yt-dlp sends them. Whatever else the address holds stays. A parameter
    /// it already has under one of these names is replaced, so that none is
    /// sent twice.
    fn ping(base: &str, nonce: &str, position: u32, watch_time: bool) -> Result<reqwest::Url, String> {
        let mut url = reqwest::Url::parse(base).map_err(|_| "The tracking address is not an address".to_string())?;
        let position = position.to_string();
        let mut added = vec![("ver", "2"), ("cpn", nonce), ("el", "detailpage"), ("cmt", position.as_str())];
        if watch_time {
            added.extend([("st", "0"), ("et", position.as_str()), ("final", "1")]);
        }
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(name, _)| !added.iter().any(|(added, _)| added == name))
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        url.query_pairs_mut().clear().extend_pairs(kept).extend_pairs(added);
        Ok(url)
    }

    /// The name of one playback in the pings about it: 16 characters, new
    /// every time. YouTube asks nothing more of it, so the standard library's
    /// own source of randomness, the keys of a new hasher, is enough.
    pub fn nonce() -> String {
        const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        (0..16).map(|_| char::from(ALPHABET[(random() % 64) as usize])).collect()
    }

    /// The git repository `folder` is in, if any. Raw account answers must
    /// never be written where a commit could pick them up. The folder need
    /// not exist yet; a worktree, whose `.git` is a file, counts.
    pub fn git_repository_holding(folder: &Path) -> Option<PathBuf> {
        let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
        folder.ancestors().find(|ancestor| ancestor.join(".git").exists()).map(Path::to_path_buf)
    }

    /// Unix seconds as a date and time in UTC, for the lines of the probe's
    /// `results.txt`.
    pub fn utc(unix: i64) -> String {
        let (days, seconds) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
        // `parse::unix_date` backwards: 400-year cycles of a year that starts
        // in March, so the leap day falls at its end.
        let day_of_cycle = (days + 719_468).rem_euclid(146_097);
        let cycle = (days + 719_468).div_euclid(146_097);
        let year_of_cycle =
            (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524 - day_of_cycle / 146_096) / 365;
        let day_of_year = day_of_cycle - (year_of_cycle * 365 + year_of_cycle / 4 - year_of_cycle / 100);
        let month_from_march = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
        let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
        let year = cycle * 400 + year_of_cycle + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", seconds / 3_600, seconds % 3_600 / 60)
    }

    // Every answer of YouTube's in these tests is written by hand with made-up
    // ids, from what public descriptions of the web client say. None was seen
    // with a real account: the run of the probe is what shows whether the
    // shapes are right, and its captures replace these.
    #[cfg(test)]
    mod tests {
        use super::*;

        const VIDEO: &str = "aaaaaaaaaaa";
        const CHANNEL: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";
        const OTHER_CHANNEL: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";

        fn json(text: &str) -> Value {
            serde_json::from_str(text).expect("the test's own JSON")
        }

        /// Each action goes to its own path with the body YouTube expects.
        #[test]
        fn sends_the_documented_body_to_the_documented_path() {
            let documented = [
                (Action::Like, "like/like", r#"{"target":{"videoId":"aaaaaaaaaaa"}}"#),
                (Action::RemoveLike, "like/removelike", r#"{"target":{"videoId":"aaaaaaaaaaa"}}"#),
                (Action::Subscribe, "subscription/subscribe", r#"{"channelIds":["aaaaaaaaaaa"]}"#),
                (Action::Unsubscribe, "subscription/unsubscribe", r#"{"channelIds":["aaaaaaaaaaa"]}"#),
                (
                    Action::AddToWatchLater,
                    "browse/edit_playlist",
                    r#"{"playlistId":"WL","actions":[{"action":"ACTION_ADD_VIDEO","addedVideoId":"aaaaaaaaaaa"}]}"#,
                ),
                (
                    Action::RemoveFromWatchLater,
                    "browse/edit_playlist",
                    r#"{"playlistId":"WL","actions":[
                        {"action":"ACTION_REMOVE_VIDEO_BY_VIDEO_ID","removedVideoId":"aaaaaaaaaaa"}
                    ]}"#,
                ),
            ];
            for (action, endpoint, body) in documented {
                assert_eq!(action.endpoint(), endpoint, "{action:?}");
                assert_eq!(action.body(VIDEO), json(body), "{action:?}");
            }
        }

        #[test]
        fn a_ping_gets_the_documented_parameters_and_keeps_its_own() {
            // `el` is there already with another value, and `of` holds a
            // character that has to stay encoded.
            let base = "https://s.youtube.com/api/stats/playback?cl=123&docid=aaaaaaaaaaa&el=embedded&len=213&of=a%2Bb";
            let playback = playback_ping(base, "AbCdEfGh-_012345", 30).expect("an address");
            assert_eq!(
                playback.as_str(),
                "https://s.youtube.com/api/stats/playback?cl=123&docid=aaaaaaaaaaa&len=213&of=a%2Bb\
                 &ver=2&cpn=AbCdEfGh-_012345&el=detailpage&cmt=30"
            );

            let base = "https://s.youtube.com/api/stats/watchtime?cl=123&docid=aaaaaaaaaaa";
            let watch_time = watch_time_ping(base, "AbCdEfGh-_012345", 30).expect("an address");
            assert_eq!(
                watch_time.as_str(),
                "https://s.youtube.com/api/stats/watchtime?cl=123&docid=aaaaaaaaaaa\
                 &ver=2&cpn=AbCdEfGh-_012345&el=detailpage&cmt=30&st=0&et=30&final=1"
            );

            assert!(playback_ping("not an address", "AbCdEfGh-_012345", 30).is_err());
        }

        #[test]
        fn a_nonce_is_sixteen_characters_of_the_id_alphabet() {
            let nonces: Vec<String> = (0..50).map(|_| nonce()).collect();
            for nonce in &nonces {
                assert_eq!(nonce.len(), 16, "{nonce}");
                assert!(nonce.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'), "{nonce}");
            }
            let different: BTreeSet<&String> = nonces.iter().collect();
            assert_eq!(different.len(), nonces.len());
        }

        #[test]
        fn finds_the_repository_a_folder_is_in() {
            let root = std::env::temp_dir().join(format!("rusttube-account-{}-git", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let (repository, worktree, plain) = (root.join("repository"), root.join("worktree"), root.join("plain"));
            std::fs::create_dir_all(repository.join(".git")).expect("a folder");
            std::fs::create_dir_all(repository.join("docs")).expect("a folder");
            std::fs::create_dir_all(&worktree).expect("a folder");
            std::fs::write(worktree.join(".git"), "gitdir: elsewhere\n").expect("a file");
            std::fs::create_dir_all(&plain).expect("a folder");

            let found = [
                git_repository_holding(&repository),
                git_repository_holding(&repository.join("docs")),
                // A folder that does not exist yet, two levels down.
                git_repository_holding(&repository.join("docs/captures/today")),
                git_repository_holding(&worktree.join("captures")),
                git_repository_holding(&plain),
                git_repository_holding(&plain.join("captures")),
            ];
            let _ = std::fs::remove_dir_all(&root);

            let (repository, worktree) = (Some(repository), Some(worktree));
            assert_eq!(found, [repository.clone(), repository.clone(), repository, worktree, None, None]);
        }

        #[test]
        fn reads_from_the_watch_page_and_the_channel_list_whether_the_account_is_subscribed() {
            let button = |channel: &str, subscribed: bool| {
                json(&format!(
                    r#"{{"contents":{{"twoColumnWatchNextResults":{{"results":{{"results":{{"contents":[
                        {{"videoSecondaryInfoRenderer":{{"subscribeButton":{{"subscribeButtonRenderer":
                            {{"channelId":"{channel}","subscribed":{subscribed},"enabled":true}}}}}}}}
                    ]}}}}}}}}}}"#
                ))
            };
            let channels = |channel: &str| {
                json(&format!(
                    r#"{{"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":
                        {{"sectionListRenderer":{{"contents":[{{"itemSectionRenderer":{{"contents":[
                            {{"shelfRenderer":{{"content":{{"expandedShelfContentsRenderer":{{"items":[
                                {{"channelRenderer":{{"channelId":"{channel}","title":{{"simpleText":"A channel"}}}}}}
                            ]}}}}}}}}
                        ]}}}}]}}}}
                    }}}}]}}}}}}"#
                ))
            };
            let (yes, no, other) = (button(CHANNEL, true), button(CHANNEL, false), button(OTHER_CHANNEL, true));
            let (listed, not_listed) = (channels(CHANNEL), channels(OTHER_CHANNEL));

            assert_eq!(subscribed(Some(&yes), None, CHANNEL), Some(true));
            assert_eq!(subscribed(Some(&no), None, CHANNEL), Some(false));
            assert_eq!(subscribed(Some(&no), Some(&not_listed), CHANNEL), Some(false));
            assert_eq!(subscribed(None, Some(&listed), CHANNEL), Some(true));
            // The two disagree: a change is held back when either says yes.
            assert_eq!(subscribed(Some(&no), Some(&listed), CHANNEL), Some(true));
            // A button for another channel says nothing about this one, and
            // neither does a list this one is not on: it may have more pages.
            assert_eq!(subscribed(Some(&other), None, CHANNEL), None);
            assert_eq!(subscribed(Some(&other), Some(&not_listed), CHANNEL), None);
            assert_eq!(subscribed(None, None, CHANNEL), None);
        }

        #[test]
        fn reads_from_the_first_page_of_a_list_whether_a_video_is_on_it() {
            let entry = |video: &str| format!(r#"{{"lockupViewModel":{{"contentId":"{video}"}}}}"#);
            let page = |entries: &str| {
                json(&format!(
                    r#"{{"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":
                        {{"sectionListRenderer":{{"contents":[{{"itemSectionRenderer":{{"contents":[{entries}]}}}}]}}}}
                    }}}}]}}}}}}"#
                ))
            };
            let more = r#"{"continuationItemViewModel":{"continuationCommand":{"innertubeCommand":
                {"continuationCommand":{"token":"made-up-token"}}}}}"#;
            let other = entry("bbbbbbbbbbb");

            assert_eq!(listed(Some(&page(&format!("{other},{}", entry(VIDEO)))), VIDEO), Some(true));
            assert_eq!(listed(Some(&page(&format!("{},{more}", entry(VIDEO)))), VIDEO), Some(true));
            assert_eq!(listed(Some(&page(&other)), VIDEO), Some(false));
            assert_eq!(listed(Some(&page("")), VIDEO), Some(false));
            // The list goes on, and the video may be further down.
            assert_eq!(listed(Some(&page(&format!("{other},{more}"))), VIDEO), None);
            assert_eq!(listed(None, VIDEO), None);
        }

        #[test]
        fn reads_from_the_watch_page_and_the_liked_list_whether_a_video_is_rated() {
            let watch = |status: &str| {
                json(&format!(
                    r#"{{"frameworkUpdates":{{"entityBatchUpdate":{{"mutations":[
                        {{"payload":{{"likeStatusEntity":{{"key":"made-up-key","likeStatus":"{status}"}}}}}}
                    ]}}}}}}"#
                ))
            };
            let liked =
                |video: &str| json(&format!(r#"{{"contents":[{{"lockupViewModel":{{"contentId":"{video}"}}}}]}}"#));
            let no_rating = json(r#"{"contents":{"twoColumnWatchNextResults":{}}}"#);

            assert_eq!(rated(Some(&watch("LIKE")), None, VIDEO), Some(true));
            assert_eq!(rated(Some(&watch("DISLIKE")), None, VIDEO), Some(true));
            assert_eq!(rated(Some(&watch("INDIFFERENT")), None, VIDEO), Some(false));
            assert_eq!(rated(Some(&watch("INDIFFERENT")), Some(&liked("bbbbbbbbbbb")), VIDEO), Some(false));
            assert_eq!(rated(Some(&watch("INDIFFERENT")), Some(&liked(VIDEO)), VIDEO), Some(true));
            assert_eq!(rated(None, Some(&liked(VIDEO)), VIDEO), Some(true));
            assert_eq!(rated(Some(&no_rating), Some(&liked("bbbbbbbbbbb")), VIDEO), None);
            assert_eq!(rated(None, None, VIDEO), None);
        }

        #[test]
        fn reads_what_a_reply_says_about_the_change() {
            let subscribe_reply = |subscribed: bool| {
                json(&format!(
                    r#"{{"actions":[
                        {{"updateSubscribeButtonAction":{{"subscribed":{subscribed},"channelId":"{CHANNEL}"}}}}
                    ]}}"#
                ))
            };
            assert_eq!(Action::Subscribe.confirmed(&subscribe_reply(true)), Some(true));
            assert_eq!(Action::Subscribe.confirmed(&subscribe_reply(false)), Some(false));
            assert_eq!(Action::Unsubscribe.confirmed(&subscribe_reply(false)), Some(true));
            assert_eq!(Action::Unsubscribe.confirmed(&subscribe_reply(true)), Some(false));

            let edited = json(r#"{"status":"STATUS_SUCCEEDED","playlistEditResults":[{}]}"#);
            let refused = json(r#"{"status":"STATUS_FAILED"}"#);
            assert_eq!(Action::AddToWatchLater.confirmed(&edited), Some(true));
            assert_eq!(Action::RemoveFromWatchLater.confirmed(&edited), Some(true));
            assert_eq!(Action::AddToWatchLater.confirmed(&refused), Some(false));

            // A reply in another shape is not a failure, only not understood.
            let unknown = json(r#"{"responseContext":{},"actions":[{"openPopupAction":{}}]}"#);
            for action in [
                Action::Like,
                Action::RemoveLike,
                Action::Subscribe,
                Action::Unsubscribe,
                Action::AddToWatchLater,
                Action::RemoveFromWatchLater,
            ] {
                assert_eq!(action.confirmed(&unknown), None, "{action:?}");
            }
        }

        #[test]
        fn counts_each_channel_an_answer_names_once() {
            let answer = json(&format!(
                r#"{{"items":[
                    {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"{CHANNEL}"}}}}}}}},
                    {{"channelRenderer":{{"channelId":"{CHANNEL}","unsubscribe":{{"channelIds":["{CHANNEL}"]}}}}}},
                    {{"channelRenderer":{{"channelId":"{OTHER_CHANNEL}"}}}},
                    {{"guideEntryRenderer":{{"navigationEndpoint":{{"browseEndpoint":{{"browseId":"FEhistory"}}}}}}}}
                ]}}"#
            ));
            let expected: Vec<&str> = vec![CHANNEL, OTHER_CHANNEL];
            assert_eq!(channel_ids(&answer).iter().map(String::as_str).collect::<Vec<_>>(), expected);
            assert!(mentions(&answer, OTHER_CHANNEL));
            assert!(!mentions(&answer, "UCcccccccccccccccccccccc"));
            // Part of a longer text is not a mention.
            assert!(!mentions(&json(&format!(r#"{{"url":"/channel/{CHANNEL}/videos"}}"#)), CHANNEL));
        }

        /// The expected texts are what `date -u -d @<seconds>` prints.
        #[test]
        fn writes_unix_seconds_as_a_utc_date() {
            assert_eq!(utc(0), "1970-01-01 00:00 UTC");
            assert_eq!(utc(951_782_399), "2000-02-28 23:59 UTC");
            assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
            assert_eq!(utc(1_795_968_180), "2026-11-29 16:03 UTC");
            assert_eq!(utc(1_798_761_599), "2026-12-31 23:59 UTC");
            assert_eq!(utc(1_798_761_600), "2027-01-01 00:00 UTC");
            assert_eq!(utc(1_835_395_200), "2028-02-29 00:00 UTC");
        }
    }
}
