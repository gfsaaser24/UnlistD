// SPDX-License-Identifier: AGPL-3.0-or-later
//! Asks YouTube one thing through the core, anonymously, and prints what the
//! core made of the answer.
//!
//! ```text
//! cargo run -p rusttube-youtube --example probe -- search "rust programming"
//! cargo run -p rusttube-youtube --example probe -- video dQw4w9WgXcQ
//! ```

use rusttube_youtube::{ChannelCard, VideoCard, YouTube};

const USAGE: &str = "usage: probe <search|suggest|video|channel|feed|playlist|transcript> <query or id>";

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [command, argument] = arguments.as_slice() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a tokio runtime");
    if let Err(error) = runtime.block_on(run(command, argument)) {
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
            println!("live: {}  upcoming: {}  comments: {}", card.live, watch.upcoming, watch.comments.is_some());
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
