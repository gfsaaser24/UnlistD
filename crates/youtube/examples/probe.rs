// SPDX-License-Identifier: AGPL-3.0-or-later
//! Asks YouTube one thing through the core, anonymously, and prints what the
//! core made of the answer.
//!
//! ```text
//! cargo run -p rusttube-youtube --example probe -- search "rust programming"
//! cargo run -p rusttube-youtube --example probe -- video dQw4w9WgXcQ
//! ```
//!
//! Built with `--features probe` it also has a signed mode, for one sitting
//! with a person's own account before any account screen is built. It saves
//! what YouTube answers that account, makes three changes and takes each one
//! back, and reports one playback. It asks before every change.
//!
//! ```text
//! cargo run -p rusttube-youtube --example probe --features probe -- account <cookies.txt> <session folder> <output folder> <video id> <channel id>
//! cargo run -p rusttube-youtube --example probe --features probe -- account session <session folder> <output folder> <video id> <channel id>
//! cargo run -p rusttube-youtube --example probe --features probe -- account-again <session folder> <output folder>
//! cargo run -p rusttube-youtube --example probe --features probe -- sign-out <session folder>
//! cargo run -p rusttube-youtube --example probe --features probe -- browser-sign-in <session folder> [edge|chrome]
//! ```
//!
//! `account session ...` runs the same checks from the session already stored
//! in the session folder, with no cookies file.
//!
//! `browser-sign-in` (Windows only) is the sign-in without a cookies file: it
//! starts Chrome, or Edge when there is no Chrome, with a fresh profile inside
//! the session folder, on YouTube's sign-in page, and reads YouTube's cookies
//! from that window once
//! the person has signed in there. Then it signs in with them as `account`
//! does with a file, closes the browser and deletes the profile. It stops when
//! the window is closed, or after 10 minutes. Ctrl+C is not caught: close the
//! window instead. A profile left behind is removed at the next run.

use rusttube_youtube::{ChannelCard, VideoCard, YouTube};

const USAGE: &str = "usage: probe <search|suggest|video|channel|channel-podcasts|feed|playlist|podcasts|podcast|transcript> <query or id>
with --features probe:
       probe account <cookies.txt> <session folder> <output folder> <video id> <channel id>
       probe account session <session folder> <output folder> <video id> <channel id>
       probe account-again <session folder> <output folder>
       probe sign-out <session folder>
       probe browser-sign-in <session folder> [edge|chrome]   (Windows only)";

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a tokio runtime");
    let outcome = match arguments.as_slice() {
        [command, ..] if ["account", "account-again", "sign-out", "browser-sign-in"].contains(&command.as_str()) => {
            runtime.block_on(account::run(&arguments))
        }
        [command, argument] => runtime.block_on(run(command, argument)),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(error) = outcome {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

async fn run(command: &str, argument: &str) -> Result<(), String> {
    let youtube = YouTube::new();
    match command {
        "search" => {
            let found = youtube.search(argument).await?;
            println!("{} videos", found.results.videos.len());
            print_videos(&found.results.videos);
            println!("{} channels", found.results.channels.len());
            for channel in found.results.channels.iter().take(3) {
                println!("  {}  {}  {} subscribers", channel.id, channel.name, channel.subscribers);
            }
            println!("{} playlists", found.results.playlists.len());
            for list in found.results.playlists.iter().take(3) {
                println!("  {}  {}  {} videos  by {}", list.id, list.title, list.video_count, list.channel_name);
            }
            if let Some(token) = found.next {
                let more = youtube.search_videos_more(&token).await?;
                println!("{} more videos, more after them: {}", more.items.len(), more.next.is_some());
            }
        }
        "suggest" => {
            let (terms, channels) = youtube.suggest(argument).await;
            println!("{} terms: {}", terms.len(), terms.join(" | "));
            for channel in &channels {
                println!("  {}  {}", channel.id, channel.name);
            }
        }
        "video" => {
            let watch = youtube.video(argument).await?;
            let (card, description) = (&watch.detail.card, &watch.detail.description);
            println!("{}", card.title);
            println!("{} ({})  {}", card.channel_name, card.channel_id, card.published);
            println!("{} views  {} likes", card.views, watch.detail.likes);
            println!("live: {}  upcoming: {}  comments: {:?}", card.live, watch.upcoming, watch.comments);
            println!("description: {} characters, {} lines", description.chars().count(), description.lines().count());
            println!("{} chapters", watch.chapters.len());
            for chapter in watch.chapters.iter().take(3) {
                println!("  {:>6}s  {}", chapter.seconds, chapter.title);
            }
            println!("{} related", watch.detail.related.len());
            print_videos(&watch.detail.related);
        }
        "channel" => {
            let found = youtube.channel(argument).await?;
            let channel = &found.channel;
            println!("{}  {} subscribers", channel.name, channel.subscribers);
            println!("avatar: {}", channel.avatar);
            println!("banner: {}", channel.banner);
            println!("{} uploads", channel.videos.len());
            print_videos(&channel.videos);
            if let Some(token) = found.next {
                let owner = ChannelCard {
                    id: channel.id.clone(),
                    name: channel.name.clone(),
                    avatar: channel.avatar.clone(),
                    ..Default::default()
                };
                let more = youtube.channel_more(&owner, &token).await?;
                println!("{} older uploads, more after them: {}", more.items.len(), more.next.is_some());
            }
        }
        "feed" => {
            let feed = youtube.channel_feed(argument).await.map_err(|error| format!("{error:?}"))?;
            println!("{} videos from {:?}", feed.videos.len(), feed.source);
            for video in &feed.videos {
                println!("  {}  {}  {} views  {}", video.id, video.published_unix, video.views, video.title);
            }
        }
        "playlist" => {
            let found = youtube.playlist(argument).await?;
            println!("{}  by {} ({})", found.playlist.title, found.playlist.channel_name, found.playlist.channel_id);
            println!("{} videos", found.playlist.videos.len());
            print_videos(&found.playlist.videos);
            if let Some(token) = found.next {
                let more = youtube.playlist_more(&token).await?;
                println!("{} more videos, more after them: {}", more.items.len(), more.next.is_some());
            }
        }
        "podcasts" => {
            let found = youtube.search_podcasts(argument).await?;
            println!("{} podcasts, more after them: {}", found.items.len(), found.next.is_some());
            for podcast in &found.items {
                println!("  {}  {}  {} episodes  by {}", podcast.id, podcast.title, podcast.episode_count, podcast.channel_name);
            }
        }
        "channel-podcasts" => {
            let found = youtube.channel_podcasts(argument).await?;
            println!("{} podcasts", found.len());
            for podcast in &found {
                println!("  {}  {}  {} episodes  by {}", podcast.id, podcast.title, podcast.episode_count, podcast.channel_name);
            }
        }
        "podcast" => {
            let found = youtube.playlist(argument).await?;
            let playlist = &found.playlist;
            println!("{}  by {} ({})", playlist.title, playlist.channel_name, playlist.channel_id);
            match &playlist.podcast {
                Some(podcast) => println!("podcast: {} episodes, cover {}", podcast.episode_count, podcast.cover),
                None => println!("not marked as a podcast"),
            }
            let feed = youtube.podcast_feed(argument).await.map_err(|error| format!("{error:?}"))?;
            println!("{} newest episodes, exact times: {}", feed.episodes.len(), feed.exact);
            for video in &feed.episodes {
                println!("  {}  {}  {}", video.id, video.published_unix, video.title);
            }
        }
        "transcript" => {
            for track in youtube.caption_tracks(argument).await? {
                println!("track: {} ({})", track.label, track.language);
            }
            let transcript = youtube.transcript(argument).await?;
            println!("{} lines", transcript.lines().count());
            for line in transcript.lines().take(5) {
                println!("  {line}");
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn print_videos(videos: &[VideoCard]) {
    for video in videos.iter().take(3) {
        println!("  {}  {}  by {}", video.id, video.title, video.channel_name);
        println!("      {}s  {} views  {}", video.duration, video.views, video.published);
    }
}

#[cfg(not(feature = "probe"))]
mod account {
    pub async fn run(_arguments: &[String]) -> Result<(), String> {
        Err("The account commands are left out of this build: build with --features probe".to_string())
    }
}

/// The signed mode: one sitting with a real account, run by the person whose
/// account it is. It never shows a cookie and keeps none itself: the cookies
/// go to the core's sign-in, which stores the session. It changes nothing on
/// the account without a `y` for that one change, and says so whenever a
/// change was not taken back.
#[cfg(feature = "probe")]
mod account {
    use rusttube_youtube::account::probe::{self, Action};
    use rusttube_youtube::{SessionState, YouTube, is_channel_id, is_video_id, parse};
    use serde_json::{Value, json};
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    const RESULTS: &str = "results.txt";

    /// Given for the cookies file, `account` uses the session already stored
    /// in the session folder, by `browser-sign-in` or an earlier run.
    const STORED: &str = "session";

    /// How far into the video the history ping says the person watched.
    const WATCHED_SECONDS: u32 = 30;

    pub async fn run(arguments: &[String]) -> Result<(), String> {
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        match arguments.as_slice() {
            ["account", cookies, session, output, video, channel] => {
                account(cookies, session, output, video, channel).await
            }
            ["account-again", session, output] => again(session, output).await,
            ["sign-out", session] => sign_out(session),
            ["browser-sign-in", session] => browser::sign_in(session, None).await,
            ["browser-sign-in", session, choice] => browser::sign_in(session, Some(choice)).await,
            _ => Err(super::USAGE.to_string()),
        }
    }

    async fn account(
        cookies_file: &str,
        session: &str,
        output: &str,
        video: &str,
        channel: &str,
    ) -> Result<(), String> {
        if !is_video_id(video) {
            return Err(format!("{video} is not a video id"));
        }
        if !is_channel_id(channel) {
            return Err(format!("{channel} is not a channel id"));
        }
        let (session, output) = (absolute(session)?, absolute(output)?);
        outside_repositories("session", &session)?;
        outside_repositories("output", &output)?;
        if session == output {
            return Err("The session folder and the output folder must be two folders: signing out deletes every \
                        file in the session folder"
                .to_string());
        }

        // A session from an earlier run can be used again, and then the
        // cookies file is not read at all.
        let youtube = YouTube::new();
        let stored = youtube.load_session(&session) == SessionState::SignedIn;
        let use_stored = cookies_file == STORED;
        if use_stored && !stored {
            return Err(format!(
                "No signed-in session is stored in {}: sign in first with probe browser-sign-in, or give a \
                 cookies.txt in place of the word {STORED}",
                session.display()
            ));
        }
        let mut cookies = if stored { None } else { Some(read_cookies(cookies_file)?) };
        create_output(&output)?;
        keep_private(&output);
        if stored
            && !use_stored
            && !yes("The session folder already holds a signed-in session. Use it, and not the cookies file?")
        {
            cookies = Some(read_cookies(cookies_file)?);
        }
        let browser = if use_stored {
            "none: the session stored in the session folder is used".to_string()
        } else {
            answer("Which browser were the cookies exported from?")
        };

        let run = Run { youtube, output };
        run.record("");
        run.record(&format!("RustTube account probe, {}", probe::utc(parse::unix_now())));
        run.record(&format!("video {video}, channel {channel}"));
        run.record(&format!("cookies exported from: {browser}"));

        println!("1. Signing in");
        let signed_in = match cookies {
            Some(cookies) => run.youtube.sign_in(&cookies, &session).await.map(|()| "sign-in: ok"),
            None => Ok("sign-in: skipped: the stored session is used"),
        };
        match signed_in {
            Ok(line) => run.outcome(line),
            Err(error) => {
                run.record(&format!("sign-in: failed: {error}"));
                return Err(error);
            }
        }
        run.outcome(&format!("session state: {:?}", run.youtube.session_state()));

        println!("2. Reading the account's pages");
        let browse = |id: &str| json!({ "browseId": id });
        let home = run.read("home", "browse", browse("FEwhat_to_watch")).await;
        run.more("home-more", home.as_ref()).await;
        run.read("subscriptions", "browse", browse("FEsubscriptions")).await;
        let history = run.read("history", "browse", browse("FEhistory")).await;
        run.more("history-more", history.as_ref()).await;
        let channels = run.read("channels", "browse", browse("FEchannels")).await;
        run.channels("channels", channels.as_ref());
        run.read("playlists", "browse", browse("FEplaylist_aggregation")).await;
        let watch_later = run.read("watch-later", "browse", browse("VLWL")).await;
        let liked = run.read("liked", "browse", browse("VLLL")).await;
        let guide = run.read("guide", "guide", json!({})).await;
        run.channels("guide", guide.as_ref());
        let viewer_state = json!({ "videoId": video, "contentCheckOk": true, "racyCheckOk": true });
        let viewer_state = run.read("viewer-state", "next", viewer_state).await;
        let player = run.read("player", "player", json!({ "videoId": video })).await;
        let tracking = player.as_ref().and_then(|player| {
            let tracking = &player["playbackTracking"];
            let playback = tracking["videostatsPlaybackUrl"]["baseUrl"].as_str()?;
            Some((playback, tracking["videostatsWatchtimeUrl"]["baseUrl"].as_str()?))
        });
        if let Some(player) = &player {
            let playable = player["playabilityStatus"]["status"].as_str().unwrap_or("not given");
            let found = if tracking.is_some() { "found" } else { "NOT FOUND" };
            run.outcome(&format!("player: playability {playable}, the two tracking addresses {found}"));
        }

        println!("3. Three changes to the account, each taken back straight away");
        let viewer_state = viewer_state.as_ref();
        let rated = probe::rated(viewer_state, liked.as_ref(), video);
        let state = format!("the video {video} is already liked or disliked on this account");
        run.change(Action::Like, Action::RemoveLike, video, rated, &state).await;
        let subscribed = probe::subscribed(viewer_state, channels.as_ref(), channel);
        let state = format!("this account is already subscribed to the channel {channel}");
        run.change(Action::Subscribe, Action::Unsubscribe, channel, subscribed, &state).await;
        let listed = probe::listed(watch_later.as_ref(), video);
        let state = format!("the video {video} is already in this account's Watch later");
        run.change(Action::AddToWatchLater, Action::RemoveFromWatchLater, video, listed, &state).await;

        println!("4. One playback reported to the account's history");
        run.ping(video, tracking, history.as_ref()).await;

        println!("5. Results");
        run.outcome(&format!("session state at the end: {:?}", run.youtube.session_state()));
        println!("   They are in {}", run.output.join(RESULTS).display());
        println!("   The session folder is left in place, because the repeat run needs it. A day from now, run:");
        println!("     probe account-again \"{}\" \"{}\"", session.display(), run.output.display());
        println!("   It reads the home feed once and adds a dated line to {RESULTS}.");
        println!("   When the account checks are over, this deletes the session folder:");
        println!("     probe sign-out \"{}\"", session.display());
        keep_private(&run.output);
        Ok(())
    }

    /// The repeat run, a day later: whether the stored session still loads
    /// the home feed. It adds one line to the results and saves nothing else.
    async fn again(session: &str, output: &str) -> Result<(), String> {
        let output = absolute(output)?;
        outside_repositories("output", &output)?;
        create_output(&output)?;
        let youtube = YouTube::new();
        let mut titles = Vec::new();
        let outcome = match youtube.load_session(Path::new(session)) {
            SessionState::SignedIn => {
                match probe::signed_call(&youtube, "browse", json!({ "browseId": "FEwhat_to_watch" })).await {
                    Ok(home) => {
                        let (summary, first, videos) = summarize(&home);
                        titles = first;
                        if probe::looks_signed_out(&home, videos) {
                            format!("THE SESSION NO LONGER WORKS: home answered as to someone signed out ({summary})")
                        } else if videos == 0 {
                            format!("home answered, and no videos were read from it ({summary})")
                        } else {
                            format!("the session still works: home has {summary}")
                        }
                    }
                    Err(error) => format!("home failed: {error}"),
                }
            }
            _ => "no signed-in session is stored in that folder".to_string(),
        };
        let now = probe::utc(parse::unix_now());
        let line = format!("{now} account-again: session state {:?}; {outcome}", youtube.session_state());
        println!("{line}");
        for title in titles {
            println!("   {title}");
        }
        record(&output, &line);
        println!("Added to {}", output.join(RESULTS).display());
        Ok(())
    }

    fn sign_out(session: &str) -> Result<(), String> {
        let youtube = YouTube::new();
        if youtube.load_session(Path::new(session)) == SessionState::Private {
            println!("No session is stored in {session}");
            return Ok(());
        }
        youtube.sign_out()?;
        println!("Signed out: the session folder {session} and the files in it are deleted.");
        println!("The browser the cookies came from is still signed in; this only removed the copy kept here.");
        Ok(())
    }

    /// One sitting: the session it runs as and the folder its files go to.
    struct Run {
        youtube: YouTube,
        output: PathBuf,
    }

    impl Run {
        /// One signed read: saved as YouTube sent it, and summed up on screen
        /// and in the results by what the core's list reader makes of it.
        async fn read(&self, name: &str, endpoint: &str, body: Value) -> Option<Value> {
            let answer = match probe::signed_call(&self.youtube, endpoint, body).await {
                Ok(answer) => answer,
                Err(error) => {
                    self.outcome(&format!("read {name}: failed: {error}"));
                    return None;
                }
            };
            self.save(name, &answer);
            let (summary, titles, videos) = summarize(&answer);
            let signed_out = if probe::looks_signed_out(&answer, videos) {
                ", AND IT LOOKS SIGNED OUT: it offers a sign-in and no video was read from it"
            } else {
                ""
            };
            self.outcome(&format!("read {name}: ok, {summary}{signed_out}"));
            for title in titles {
                println!("      {title}");
            }
            Some(answer)
        }

        /// The page after `first`, when the core finds the token that loads it.
        async fn more(&self, name: &str, first: Option<&Value>) {
            let Some(first) = first else {
                self.outcome(&format!("read {name}: skipped: the page before it was not read"));
                return;
            };
            match parse::continuation(first) {
                Some(token) => {
                    self.read(name, "browse", json!({ "continuation": token })).await;
                }
                None => self.outcome(&format!("read {name}: skipped: no token for a next page was found")),
            }
        }

        /// How many channels an answer names, for the two answers that list
        /// the account's subscriptions.
        fn channels(&self, name: &str, answer: Option<&Value>) {
            if let Some(answer) = answer {
                let named = probe::channel_ids(answer).len();
                self.outcome(&format!("{name}: {named} different channel ids are named in it"));
            }
        }

        /// One change to the account and the one that takes it back, each
        /// only after a `y`.
        ///
        /// `already` is whether the account was in the changed state before
        /// the run, as far as the saved answers say, and `state` is that state
        /// in words. Taking the change back would then take away what was
        /// there before, so nothing is sent. When the answers do not say, the
        /// person is asked, and anything but a plain no holds the change back.
        async fn change(&self, action: Action, undo: Action, id: &str, already: Option<bool>, state: &str) {
            let name = file_name(action);
            let known = match already {
                Some(true) => "yes",
                Some(false) => "no",
                None => "the saved answers do not say",
            };
            self.outcome(&format!("write {name}: checked whether {state}: {known}"));
            let held_back = match already {
                Some(true) => Some(state.to_string()),
                Some(false) => None,
                None => {
                    let sure = answer(&format!("   Is it so that {state}? Type n only if you are sure it is not:"));
                    (!sure.eq_ignore_ascii_case("n")).then(|| format!("it could not be ruled out that {state}"))
                }
            };
            if let Some(reason) = held_back {
                self.outcome(&format!("write {name}: skipped: {reason}"));
                return;
            }
            if !yes(&format!("   This will {} on your account. Do it?", describe(action, id))) {
                self.outcome(&format!("write {name}: skipped: not agreed to"));
                return;
            }

            let sent = self.write(action, id).await;
            if !sent {
                println!("   The request failed, so the change may or may not have been made.");
                println!("   Taking it back is offered all the same: it does no harm when nothing changed.");
            }
            let agreed = yes(&format!("   Take it back now ({})?", describe(undo, id)));
            let taken_back = agreed && self.write(undo, id).await;
            if !taken_back {
                let is = if sent { "IS" } else { "MAY BE" };
                let by_hand = describe(undo, id);
                let undo = file_name(undo);
                self.outcome(&format!(
                    "write {undo}: NOT TAKEN BACK. Your account {is} LEFT CHANGED by this run. To put it back by \
                     hand: {by_hand}, at youtube.com."
                ));
            }
        }

        /// Sends one change and saves the reply. Whether YouTube answered it.
        async fn write(&self, action: Action, id: &str) -> bool {
            let name = file_name(action);
            match probe::signed_call(&self.youtube, action.endpoint(), action.body(id)).await {
                Ok(reply) => {
                    self.save(name, &reply);
                    let said = match action.confirmed(&reply) {
                        Some(true) => "the reply confirms it".to_string(),
                        Some(false) => "THE REPLY DOES NOT CONFIRM IT".to_string(),
                        None => {
                            let keys = reply.as_object().into_iter().flatten().map(|(key, _)| key.as_str());
                            let keys = keys.collect::<Vec<_>>().join(", ");
                            format!("reply saved, shape not recognised (it holds: {keys})")
                        }
                    };
                    self.outcome(&format!("write {name}: ok, {said}"));
                    true
                }
                Err(error) => {
                    self.outcome(&format!("write {name}: failed: {error}"));
                    false
                }
            }
        }

        /// Reports one playback of `video` with the two addresses of the
        /// signed `player` answer, then asks the person what YouTube shows.
        async fn ping(&self, video: &str, tracking: Option<(&str, &str)>, history: Option<&Value>) {
            let Some((playback, watch_time)) = tracking else {
                self.outcome("ping: skipped: the player answer holds no tracking addresses");
                return;
            };
            println!("   This will tell YouTube that this account watched the first {WATCHED_SECONDS} seconds of the");
            println!("   video {video}. The video then shows in your watch history, and the probe cannot take that");
            println!("   back: you can remove the entry yourself at https://www.youtube.com/feed/history.");
            if !yes("   Send it?") {
                self.outcome("ping: skipped: not agreed to");
                return;
            }
            let nonce = probe::nonce();
            let pings = [
                ("playback", probe::playback_ping(playback, &nonce, WATCHED_SECONDS)),
                ("watch-time", probe::watch_time_ping(watch_time, &nonce, WATCHED_SECONDS)),
            ];
            for (name, url) in pings {
                let outcome = match url {
                    Ok(url) => {
                        let host = url.host_str().unwrap_or("no host");
                        match probe::signed_get(&self.youtube, url.as_str()).await {
                            Ok(_) => format!("ok, {host} answered HTTP 2xx"),
                            Err(error) => format!("failed: {error} (the address is on {host})"),
                        }
                    }
                    Err(error) => format!("failed: {error}"),
                };
                self.outcome(&format!("ping {name}: {outcome}"));
            }
            self.outcome("ping: a history entry made by this run stays on the account until you remove it");

            if history.is_some_and(|history| probe::mentions(history, video)) {
                self.outcome("ping: the video was in the history before this run (see history.json)");
                println!("   So look at where it is now: an entry made just now is at the top, under Today.");
            }
            println!("   Now open https://www.youtube.com/feed/history in your browser. It can take a minute:");
            println!("   reload the page if the video is not there yet.");
            let in_history = said(&answer("   Is the video in your history? (y/n)"));
            let resume_bar = said(&answer("   Does its thumbnail show a red resume bar? (y/n)"));
            self.record(&format!("ping, as the person saw it: in history: {in_history}; resume bar: {resume_bar}"));
        }

        /// Saves an answer as it came, under a fixed name.
        fn save(&self, name: &str, answer: &Value) {
            let file = format!("{name}.json");
            let written = serde_json::to_string_pretty(answer)
                .map_err(|error| error.to_string())
                .and_then(|text| std::fs::write(self.output.join(&file), text).map_err(|error| error.to_string()));
            if let Err(error) = written {
                self.outcome(&format!("{file} could not be saved: {error}"));
            }
        }

        /// A result, shown and written to the results.
        fn outcome(&self, line: &str) {
            println!("   {line}");
            self.record(line);
        }

        fn record(&self, line: &str) {
            record(&self.output, line);
        }
    }

    /// Adds a line to the results. They are written as the run goes, so a run
    /// that is cut short has still said how far it came.
    fn record(output: &Path, line: &str) {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(output.join(RESULTS));
        if let Err(error) = file.and_then(|mut file| writeln!(file, "{line}")) {
            eprintln!("Could not write to {RESULTS}: {error}");
        }
    }

    /// What the core's list reader makes of an answer: a few words on it, the
    /// first three titles, and the number of videos. An answer it cannot read
    /// is part of what the run is for, so that is said and is not an error.
    fn summarize(answer: &Value) -> (String, Vec<String>, usize) {
        match parse::videos(answer, parse::unix_now()) {
            Ok(videos) => {
                let titles = videos.iter().take(3).map(|video| video.card.title.clone()).collect();
                (format!("{} videos", videos.len()), titles, videos.len())
            }
            Err(error) => (format!("extractor: {error}"), Vec::new(), 0),
        }
    }

    /// The file a reply is saved in, and the action's name in the results.
    fn file_name(action: Action) -> &'static str {
        match action {
            Action::Like => "like",
            Action::RemoveLike => "unlike",
            Action::Subscribe => "subscribe",
            Action::Unsubscribe => "unsubscribe",
            Action::AddToWatchLater => "watch-later-add",
            Action::RemoveFromWatchLater => "watch-later-remove",
        }
    }

    /// What an action does, in the words the person agrees to.
    fn describe(action: Action, id: &str) -> String {
        match action {
            Action::Like => format!("LIKE the video {id}"),
            Action::RemoveLike => format!("remove the like from the video {id}"),
            Action::Subscribe => format!("SUBSCRIBE to the channel {id}"),
            Action::Unsubscribe => format!("unsubscribe from the channel {id}"),
            Action::AddToWatchLater => format!("ADD the video {id} to Watch later"),
            Action::RemoveFromWatchLater => format!("remove the video {id} from Watch later"),
        }
    }

    /// The text of the cookies file. It goes to the core's sign-in and
    /// nowhere else: it is never shown, and the file is never copied.
    fn read_cookies(file: &str) -> Result<String, String> {
        std::fs::read_to_string(file).map_err(|error| format!("Could not read the cookies file {file}: {error}"))
    }

    fn absolute(folder: &str) -> Result<PathBuf, String> {
        std::path::absolute(folder).map_err(|error| format!("{folder} cannot be used as a folder: {error}"))
    }

    fn outside_repositories(what: &str, folder: &Path) -> Result<(), String> {
        match probe::git_repository_holding(folder) {
            Some(repository) => Err(format!(
                "The {what} folder {} is inside the git repository at {}. It holds your account's data, which must \
                 stay outside every repository: name a folder somewhere else.",
                folder.display(),
                repository.display()
            )),
            None => Ok(()),
        }
    }

    fn create_output(output: &Path) -> Result<(), String> {
        let failed = |error| format!("Could not create the output folder {}: {error}", output.display());
        std::fs::create_dir_all(output).map_err(failed)?;
        // A link on the way can lead into a repository the path does not show.
        outside_repositories("output", &output.canonicalize().map_err(failed)?)
    }

    fn keep_private(output: &Path) {
        println!("The files in {} hold your own account's data: your feed, history,", output.display());
        println!("subscriptions and playlists. Keep them on this machine, copy them nowhere, and delete them when");
        println!("they are no longer needed.");
    }

    /// What the person types at a question. Nothing, when no one is there to
    /// ask, and nothing is never a yes.
    fn answer(question: &str) -> String {
        print!("{question} ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        line.trim().to_string()
    }

    fn yes(question: &str) -> bool {
        answer(&format!("{question} (y/n)")).eq_ignore_ascii_case("y")
    }

    fn said(answer: &str) -> &'static str {
        match answer.to_ascii_lowercase().as_str() {
            "y" => "yes",
            "n" => "no",
            _ => "not answered",
        }
    }

    /// `browser-sign-in`: a sign-in in a browser window the probe starts and
    /// reads YouTube's cookies from, in place of a cookies file.
    ///
    /// The browser is started with a profile of its own inside the session
    /// folder and the debugging port it picks itself, on 127.0.0.1, with no
    /// flag that lets anyone else connect. The cookies never leave this
    /// process except into the core's sign-in, which stores the session, and
    /// no cookie of another site is kept.
    mod browser {
        use super::{absolute, outside_repositories};
        use futures_util::{SinkExt as _, StreamExt as _};
        use rusttube_youtube::{YouTube, browser_sign_in};
        use serde_json::{Value, json};
        use std::path::{Path, PathBuf};
        use std::process::{Child, Command, Stdio};
        use std::time::{Duration, Instant};
        use tokio::net::TcpStream;
        use tokio::time::sleep;
        use tokio_tungstenite::WebSocketStream;
        use tokio_tungstenite::tungstenite::Message;

        /// The profile folder, inside the session folder.
        const PROFILE: &str = "browser-profile";

        const SIGN_IN_PAGE: &str =
            "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fwww.youtube.com%2F";

        type Installed = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

        /// Each browser by the name it is asked for, the name it is shown as,
        /// and where it is installed: an environment variable that names a
        /// folder, and the program's path below it. Never `PATH`, never the
        /// current folder. Chrome comes first: Edge signs a new profile in to
        /// the Windows user's Microsoft account by itself and syncs their
        /// extensions into it, so its profile is not an empty one.
        const BROWSERS: [Installed; 2] = [
            (
                "chrome",
                "Chrome",
                &[
                    ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
                    ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
                    ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
                ],
            ),
            (
                "edge",
                "Edge",
                &[
                    ("ProgramFiles(x86)", r"Microsoft\Edge\Application\msedge.exe"),
                    ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
                ],
            ),
        ];

        const PORT_WAIT: Duration = Duration::from_secs(20);
        const POLL: Duration = Duration::from_secs(2);
        const PROGRESS: Duration = Duration::from_secs(10);
        const LIMIT: Duration = Duration::from_secs(10 * 60);
        /// YouTube sets a few more cookies right after the redirect.
        const SETTLE: Duration = Duration::from_secs(3);
        const ANSWER_WAIT: Duration = Duration::from_secs(10);
        const CLOSE_WAIT: Duration = Duration::from_secs(3);

        const WINDOW_CLOSED: &str = "the browser window was closed before a YouTube sign-in appeared in it";

        pub async fn sign_in(session: &str, choice: Option<&str>) -> Result<(), String> {
            let (name, program) = find_browser(choice)?;
            let session = absolute(session)?;
            outside_repositories("session", &session)?;
            let profile = session.join(PROFILE);
            std::fs::create_dir_all(&session)
                .map_err(|error| format!("Could not create the session folder {}: {error}", session.display()))?;
            if std::fs::symlink_metadata(&profile).is_ok() {
                println!("Removing the browser profile an earlier run left in {}", profile.display());
                if !remove_profile(&profile).await {
                    return Err(format!(
                        "Could not delete the browser profile folder {}. Close every window of a browser an earlier \
                         run started, then delete that folder by hand and run this again.",
                        profile.display()
                    ));
                }
            }
            std::fs::create_dir(&profile)
                .map_err(|error| format!("Could not create the profile folder {}: {error}", profile.display()))?;

            println!("Starting {name}: {}", program.display());
            if name == "Edge" {
                println!(
                    "Note: Edge signs this temporary profile in to your Microsoft account by itself and may open \
                     pages from your extensions. Ignore those; the profile is deleted afterwards."
                );
            }
            let started = Command::new(&program)
                .args(arguments(&profile))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let child = match started {
                Ok(child) => child,
                Err(error) => {
                    report_removal(&profile).await;
                    return Err(format!("Could not start {name}: {error}"));
                }
            };
            let mut browser = Browser { child, devtools: None, last_id: 0 };
            let captured = capture(&mut browser, name, &profile).await;
            browser.close().await;
            report_removal(&profile).await;

            let cookies = captured.map_err(|why| format!("Stopped, and no sign-in was read: {why}."))?;
            println!("1. Signing in with the cookies read from the {name} window");
            let youtube = YouTube::new();
            if let Err(error) = youtube.sign_in(&cookies, &session).await {
                return Err(format!("The browser sign-in was captured but not accepted. The sign-in said: {error}"));
            }
            println!("   sign-in: ok");
            println!("   session state: {:?}", youtube.session_state());
            println!("   browser: {name} ({})", program.display());
            println!("2. Next");
            println!("   The account checks, from this session (the word session stands for the cookies file):");
            println!("     probe account session \"{}\" <output folder> <video id> <channel id>", session.display());
            println!("   A day after those, whether the session still works:");
            println!("     probe account-again \"{}\" <output folder>", session.display());
            println!("   When the account checks are over, this deletes the session folder:");
            println!("     probe sign-out \"{}\"", session.display());
            Ok(())
        }

        /// The browser's arguments, and no others.
        fn arguments(profile: &Path) -> Vec<String> {
            vec![
                format!("--user-data-dir={}", profile.display()),
                "--remote-debugging-port=0".to_string(),
                "--no-first-run".to_string(),
                "--no-default-browser-check".to_string(),
                SIGN_IN_PAGE.to_string(),
            ]
        }

        /// The browser asked for, or Chrome and then Edge, where it is
        /// installed.
        fn find_browser(choice: Option<&str>) -> Result<(&'static str, PathBuf), String> {
            if !cfg!(windows) {
                return Err("browser-sign-in works only on Windows: it starts Edge or Chrome there.".to_string());
            }
            if let Some(choice) = choice
                && !BROWSERS.iter().any(|(asked, ..)| *asked == choice)
            {
                return Err(format!("{choice} is not a browser this command knows: give edge or chrome"));
            }
            let asked = BROWSERS.iter().filter(|(asked, ..)| choice.is_none_or(|choice| choice == *asked));
            for (_, name, places) in asked {
                for (variable, below) in *places {
                    let Some(folder) = std::env::var_os(variable).map(PathBuf::from) else { continue };
                    let program = folder.join(below);
                    if folder.is_absolute() && program.is_file() {
                        return Ok((name, program));
                    }
                }
            }
            let which = match choice {
                Some("chrome") => "Chrome",
                Some(_) => "Edge",
                None => "Chrome or Edge",
            };
            Err(format!("{which} was not found where it is installed, so no browser was started."))
        }

        /// The browser the probe started, and its DevTools connection once
        /// there is one.
        struct Browser {
            child: Child,
            devtools: Option<WebSocketStream<TcpStream>>,
            last_id: u64,
        }

        impl Browser {
            fn exited(&mut self) -> bool {
                !matches!(self.child.try_wait(), Ok(None))
            }

            /// One DevTools command without parameters, and its `result`.
            async fn call(&mut self, method: &str) -> Result<Value, String> {
                let Some(socket) = self.devtools.as_mut() else { return Err(WINDOW_CLOSED.to_string()) };
                self.last_id += 1;
                let id = self.last_id;
                let request = json!({ "id": id, "method": method }).to_string();
                socket.send(Message::text(request)).await.map_err(|_| WINDOW_CLOSED.to_string())?;
                let answer = tokio::time::timeout(ANSWER_WAIT, async {
                    while let Some(message) = socket.next().await {
                        match message {
                            Ok(Message::Text(text)) => {
                                let answer: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
                                if answer["id"] == id {
                                    return Some(answer);
                                }
                            }
                            Ok(Message::Close(_)) | Err(_) => return None,
                            Ok(_) => {}
                        }
                    }
                    None
                })
                .await;
                match answer {
                    Err(_) => Err(format!("the browser did not answer {method} within 10 seconds")),
                    Ok(None) => Err(WINDOW_CLOSED.to_string()),
                    Ok(Some(answer)) => match answer.get("error") {
                        Some(error) => Err(format!("the browser refused {method}: {}", error["message"])),
                        None => Ok(answer["result"].clone()),
                    },
                }
            }

            /// `Browser.close`, and the process ended when it is still there
            /// 3 seconds later.
            async fn close(&mut self) {
                if let Some(socket) = self.devtools.as_mut() {
                    self.last_id += 1;
                    let request = json!({ "id": self.last_id, "method": "Browser.close" }).to_string();
                    let _ = socket.send(Message::text(request)).await;
                }
                let asked = Instant::now();
                while !self.exited() && asked.elapsed() < CLOSE_WAIT {
                    sleep(Duration::from_millis(100)).await;
                }
                if self.exited() {
                    println!("The browser is closed.");
                } else {
                    let _ = self.child.kill();
                    println!("The browser did not close within 3 seconds, so its process was ended.");
                }
                let _ = self.child.wait();
                self.devtools = None;
            }
        }

        /// Waits for the person to sign in, and returns the cookies, as the
        /// text of a cookies file, once they hold a YouTube sign-in. An error
        /// says why it stopped, and holds no cookie.
        async fn capture(browser: &mut Browser, name: &str, profile: &Path) -> Result<String, String> {
            let (port, path) = devtools_address(browser, profile).await?;
            // Loopback only: the address is never taken from anywhere else.
            let refused = |error: String| format!("the DevTools connection was refused: {error}");
            let stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|error| refused(error.to_string()))?;
            let url = format!("ws://127.0.0.1:{port}{path}");
            let (socket, _) =
                tokio_tungstenite::client_async(url, stream).await.map_err(|error| refused(error.to_string()))?;
            browser.devtools = Some(socket);
            println!("Sign in to YouTube in the {name} window that opened. Closing that window stops this.");

            let (started, mut said) = (Instant::now(), Instant::now());
            let mut seen_page = false;
            loop {
                if started.elapsed() >= LIMIT {
                    return Err("10 minutes passed without a YouTube sign-in".to_string());
                }
                if browser.exited() {
                    return Err(WINDOW_CLOSED.to_string());
                }
                // Some browsers stay running with no window, so the windows
                // are counted too.
                let targets = browser.call("Target.getTargets").await?;
                let mut targets = targets["targetInfos"].as_array().into_iter().flatten();
                let has_page = targets.any(|target| target["type"] == "page");
                if seen_page && !has_page {
                    return Err(WINDOW_CLOSED.to_string());
                }
                seen_page |= has_page;

                let cookies = browser_sign_in::cookies_txt(&browser.call("Storage.getCookies").await?["cookies"]);
                if browser_sign_in::is_sign_in(&cookies) {
                    println!("A YouTube sign-in is in the window. Reading the cookies once more in 3 seconds.");
                    sleep(SETTLE).await;
                    let again = browser.call("Storage.getCookies").await;
                    let again = again.map(|answer| browser_sign_in::cookies_txt(&answer["cookies"]));
                    return Ok(match again {
                        Ok(again) if browser_sign_in::is_sign_in(&again) => again,
                        _ => cookies,
                    });
                }
                if said.elapsed() >= PROGRESS {
                    println!("waiting for the sign-in to finish in the browser window…");
                    said = Instant::now();
                }
                sleep(POLL).await;
            }
        }

        /// The port and the browser endpoint's path from the profile's
        /// `DevToolsActivePort` file, which the browser writes once it
        /// listens.
        async fn devtools_address(browser: &mut Browser, profile: &Path) -> Result<(u16, String), String> {
            let file = profile.join("DevToolsActivePort");
            let started = Instant::now();
            while started.elapsed() < PORT_WAIT {
                if browser.exited() {
                    return Err("the browser stopped before it opened its DevTools port".to_string());
                }
                if let Some(address) = std::fs::read_to_string(&file).ok().and_then(|text| read_port_file(&text)) {
                    return Ok(address);
                }
                sleep(Duration::from_millis(250)).await;
            }
            Err(format!("within 20 seconds the browser wrote no {} holding a port and a browser path", file.display()))
        }

        /// Line 1 the port, line 2 a path such as `/devtools/browser/<id>`.
        /// Anything else is not used.
        fn read_port_file(text: &str) -> Option<(u16, String)> {
            let mut lines = text.lines().map(str::trim);
            let port = lines.next()?.parse::<u16>().ok().filter(|port| *port != 0)?;
            let path = lines.next()?;
            let plain = path.chars().all(|c| c.is_ascii_alphanumeric() || c == '/' || c == '-');
            (plain && path.starts_with("/devtools/browser/")).then(|| (port, path.to_string()))
        }

        /// Deletes the profile folder, trying for a few seconds: the
        /// browser's processes let go of its files slowly.
        async fn remove_profile(profile: &Path) -> bool {
            for _ in 0..10 {
                match std::fs::remove_dir_all(profile) {
                    Ok(()) => return true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
                    Err(_) => sleep(Duration::from_millis(500)).await,
                }
            }
            false
        }

        async fn report_removal(profile: &Path) {
            if remove_profile(profile).await {
                println!("The browser profile folder is deleted.");
            } else {
                println!(
                    "COULD NOT DELETE the browser profile folder {}. It holds a browser profile that may be signed \
                     in to your Google account: delete it by hand once no window of that browser is open.",
                    profile.display()
                );
            }
        }
    }
}
