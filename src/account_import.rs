//! Bringing the signed-in YouTube account into the local library.
//!
//! One job reads the account (its channels, Watch later, Liked videos, its
//! own playlists and its watch history) and merges each list into the
//! library as it arrives. It only adds: what the library holds stays as it
//! is, and what the user removed here stays removed (see the account import
//! functions of `db.rs`). What it reads goes nowhere but into the library;
//! from there the library's own sync and export carry it like anything else.

use crate::db::{self, ImportedVideo};
use rusqlite::Connection;
use unlistd_youtube::account::{AccountError, Watched};
use unlistd_youtube::{VideoCard, YouTube};
use std::sync::Mutex;
use std::time::Duration;

/// The most videos read from one playlist, Watch later and Liked videos
/// included.
pub const PLAYLIST_CAP: usize = 5_000;
/// The most entries read from the watch history, newest first.
pub const HISTORY_CAP: usize = 2_000;
/// How long after a successful import the next launch imports again.
const DUE_AFTER_MS: i64 = 12 * 3_600_000;
/// When the last import that finished every step ran, in unix milliseconds.
/// A setting of this device only: another device has its own account state.
pub const LAST_SUCCESS_KEY: &str = "account_import_at";
/// The last import's result line, after its time in milliseconds and a tab.
pub const LAST_RESULT_KEY: &str = "account_import_result";
/// The pause between two playlists, as between two pages of one.
const PLAYLIST_PAUSE: Duration = Duration::from_millis(400);

/// The steps of an import, in the order they run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Subscriptions,
    WatchLater,
    Liked,
    Playlists,
    History,
}

impl Step {
    /// What the Account card says while the step runs.
    pub fn label(self) -> &'static str {
        match self {
            Step::Subscriptions => "subscriptions",
            Step::WatchLater => "Watch later",
            Step::Liked => "liked videos",
            Step::Playlists => "playlists",
            Step::History => "watch history",
        }
    }
}

/// What one step did: how many entries it read and added, and whether a cap
/// cut a list short; or why it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done { read: usize, added: usize, cut: bool },
    Failed(String),
}

/// What an import did, step by step.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub steps: Vec<(Step, Outcome)>,
    /// The sign-in has expired; the steps after the one that found it did
    /// not run.
    pub expired: bool,
    /// YouTube asked for a pause; the steps after did not run.
    pub slowed: bool,
}

impl Report {
    /// Every step ran and none failed.
    pub fn succeeded(&self) -> bool {
        !self.expired && !self.slowed && self.steps.iter().all(|(_, outcome)| matches!(outcome, Outcome::Done { .. }))
    }
}

/// Whether the launch should import: signed in, and no import finished every
/// step in the last twelve hours. Times are unix milliseconds.
pub fn due(signed_in: bool, last_success: Option<i64>, now: i64) -> bool {
    signed_in && last_success.is_none_or(|last| now - last >= DUE_AFTER_MS || last > now)
}

/// The line the Account card and the toast show after an import.
pub fn summary(report: &Report) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (step, outcome) in &report.steps {
        parts.push(match outcome {
            Outcome::Done { read, added, cut } => {
                let what = match step {
                    Step::Subscriptions => format!("{added} new subscriptions"),
                    Step::WatchLater => format!("{added} new in Saved from Watch later"),
                    Step::Liked => format!("{added} new liked videos"),
                    Step::Playlists => format!("{added} new videos in {read} playlists"),
                    Step::History => format!("{added} new in history"),
                };
                match (cut, step) {
                    (false, _) => what,
                    (true, Step::History) => format!("{what} (only the latest {} read)", thousands(HISTORY_CAP)),
                    (true, _) => format!("{what} (only the first {} of a list read)", thousands(PLAYLIST_CAP)),
                }
            }
            Outcome::Failed(why) => format!("{} failed: {why}", step.label()),
        });
    }
    let mut line = if parts.is_empty() {
        "Nothing was imported from YouTube.".to_string()
    } else {
        format!("Imported from YouTube: {}.", parts.join(", "))
    };
    if report.expired {
        line.push_str(" Stopped: your YouTube sign-in has expired. Sign in again under Settings > Account.");
    } else if report.slowed {
        line.push_str(" Stopped: YouTube asked UnlistD to slow down; it tries again later.");
    }
    line
}

/// `5000` as `5,000`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The `UNLISTD_TIMING` line of a step: counts only, never a name or an id.
pub fn timing_line(step: Step, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Done { read, added, cut } => format!(
            "account import: {} {read} read, {added} new{}",
            step.label(),
            if *cut { ", cut short by the cap" } else { "" }
        ),
        Outcome::Failed(_) => format!("account import: {} failed", step.label()),
    }
}

/// Runs every step in order, calling `on_step` as each one starts. A step
/// that fails leaves what the steps before it added; an expired sign-in or a
/// request to slow down stops the import there.
pub async fn run(youtube: YouTube, conn: &Mutex<Connection>, on_step: impl Fn(Step)) -> Report {
    let mut report = Report::default();
    for step in [Step::Subscriptions, Step::WatchLater, Step::Liked, Step::Playlists, Step::History] {
        on_step(step);
        let outcome = match run_step(&youtube, conn, step).await {
            Ok(outcome) => outcome,
            Err(StepError::Account(AccountError::Expired)) => {
                report.expired = true;
                Outcome::Failed(AccountError::Expired.message())
            }
            Err(StepError::Account(AccountError::TooMany)) => {
                report.slowed = true;
                Outcome::Failed(AccountError::TooMany.message())
            }
            Err(StepError::Account(AccountError::Failed(why)) | StepError::Library(why)) => Outcome::Failed(why),
        };
        if crate::stream::timing_enabled() {
            eprintln!("[unlistd timing] {}", timing_line(step, &outcome));
        }
        report.steps.push((step, outcome));
        if report.expired || report.slowed {
            break;
        }
    }
    report
}

enum StepError {
    Account(AccountError),
    Library(String),
}

impl From<AccountError> for StepError {
    fn from(error: AccountError) -> Self {
        StepError::Account(error)
    }
}

async fn run_step(youtube: &YouTube, conn: &Mutex<Connection>, step: Step) -> Result<Outcome, StepError> {
    match step {
        Step::Subscriptions => {
            let channels = youtube.subscriptions().await?;
            let rows: Vec<(String, String, String)> =
                channels.into_iter().map(|channel| (channel.id, channel.name, channel.avatar)).collect();
            let added = with_conn(conn, |conn| db::import_account_subscriptions(conn, &rows))?;
            Ok(Outcome::Done { read: rows.len(), added, cut: false })
        }
        Step::WatchLater => {
            let list = youtube.playlist_videos("WL", PLAYLIST_CAP).await?;
            let videos = imported(&list.items);
            let added = with_conn(conn, |conn| db::import_saved(conn, &videos))?;
            Ok(Outcome::Done { read: videos.len(), added, cut: list.cut })
        }
        Step::Liked => {
            let list = youtube.playlist_videos("LL", PLAYLIST_CAP).await?;
            let videos = imported(&list.items);
            let id = db::imported_playlist_id("LL");
            let added = with_conn(conn, |conn| db::import_playlist(conn, &id, "Liked videos", &videos))?;
            Ok(Outcome::Done { read: videos.len(), added: added.unwrap_or(0), cut: list.cut })
        }
        Step::Playlists => {
            let playlists = youtube.playlists().await?;
            let (mut added, mut cut) = (0, false);
            for playlist in &playlists {
                tokio::time::sleep(PLAYLIST_PAUSE).await;
                let list = youtube.playlist_videos(&playlist.id, PLAYLIST_CAP).await?;
                let videos = imported(&list.items);
                let id = db::imported_playlist_id(&playlist.id);
                added += with_conn(conn, |conn| db::import_playlist(conn, &id, &playlist.title, &videos))?.unwrap_or(0);
                cut |= list.cut;
            }
            Ok(Outcome::Done { read: playlists.len(), added, cut })
        }
        Step::History => {
            let list = youtube.history(HISTORY_CAP).await?;
            let now = db::now_ms();
            let entries: Vec<(ImportedVideo, i64)> = list
                .items
                .iter()
                .enumerate()
                .map(|(index, watched)| (imported_one(&watched.card), watched_at(watched, index, now)))
                .collect();
            let added = with_conn(conn, |conn| db::import_history(conn, &entries))?;
            Ok(Outcome::Done { read: entries.len(), added, cut: list.cut })
        }
    }
}

fn with_conn<T>(
    conn: &Mutex<Connection>,
    merge: impl FnOnce(&mut Connection) -> Result<T, String>,
) -> Result<T, StepError> {
    let mut conn = conn.lock().map_err(|_| StepError::Library("The library is not available".to_string()))?;
    merge(&mut conn).map_err(StepError::Library)
}

fn imported(cards: &[VideoCard]) -> Vec<ImportedVideo> {
    cards.iter().map(imported_one).collect()
}

fn imported_one(card: &VideoCard) -> ImportedVideo {
    ImportedVideo {
        video_id: card.id.clone(),
        title: card.title.clone(),
        channel_id: card.channel_id.clone(),
        channel_name: card.channel_name.clone(),
        duration: card.duration,
    }
}

/// When the history entry at `index` (0 the newest) was watched, in unix
/// milliseconds: local midnight of the day the account lists it under, or
/// the import time when the day is not known. A few milliseconds are added
/// back from the newest so that the entries of one day keep their order, and
/// no entry is later than the import.
pub fn watched_at(watched: &Watched, index: usize, now: i64) -> i64 {
    let order = (HISTORY_CAP.saturating_sub(index)) as i64;
    let Some(midnight) = watched.day.and_then(local_midnight) else { return now - index as i64 };
    (midnight + order).min(now - index as i64)
}

/// Local midnight, in unix milliseconds, of the calendar day that starts at
/// `utc_midnight` (unix seconds) in UTC.
fn local_midnight(utc_midnight: i64) -> Option<i64> {
    use chrono::TimeZone;
    let date = chrono::DateTime::from_timestamp(utc_midnight, 0)?.date_naive();
    let local = chrono::Local.from_local_datetime(&date.and_hms_opt(0, 0, 0)?).earliest()?;
    Some(local.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    fn done(read: usize, added: usize, cut: bool) -> Outcome {
        Outcome::Done { read, added, cut }
    }

    #[test]
    fn imports_at_launch_only_when_signed_in_and_twelve_hours_after_the_last_success() {
        let now = 1_796_040_000_000;
        assert!(due(true, None, now));
        assert!(due(true, Some(now - 12 * HOUR), now));
        assert!(due(true, Some(now - 30 * HOUR), now));
        assert!(!due(true, Some(now - 12 * HOUR + 1), now));
        assert!(!due(true, Some(now - HOUR), now));
        // A stamp from the future (a clock set back) does not hold it off.
        assert!(due(true, Some(now + HOUR), now));
        assert!(!due(false, None, now));
        assert!(!due(false, Some(now - 30 * HOUR), now));
    }

    #[test]
    fn the_summary_names_what_was_imported_a_cap_and_a_failed_step() {
        let report = Report {
            steps: vec![
                (Step::Subscriptions, done(212, 5, false)),
                (Step::WatchLater, done(40, 3, false)),
                (Step::Liked, done(5000, 12, true)),
                (Step::Playlists, Outcome::Failed("YouTube changed this page".to_string())),
                (Step::History, done(2000, 150, true)),
            ],
            expired: false,
            slowed: false,
        };
        assert_eq!(
            summary(&report),
            "Imported from YouTube: 5 new subscriptions, 3 new in Saved from Watch later, \
             12 new liked videos (only the first 5,000 of a list read), \
             playlists failed: YouTube changed this page, \
             150 new in history (only the latest 2,000 read)."
        );
        assert!(!report.succeeded());

        let again = Report {
            steps: vec![
                (Step::Subscriptions, done(212, 0, false)),
                (Step::WatchLater, done(40, 0, false)),
                (Step::Liked, done(10, 0, false)),
                (Step::Playlists, done(4, 0, false)),
                (Step::History, done(300, 0, false)),
            ],
            ..Report::default()
        };
        assert_eq!(
            summary(&again),
            "Imported from YouTube: 0 new subscriptions, 0 new in Saved from Watch later, \
             0 new liked videos, 0 new videos in 4 playlists, 0 new in history."
        );
        assert!(again.succeeded());
    }

    #[test]
    fn an_expired_sign_in_stops_the_summary_there() {
        let report = Report {
            steps: vec![
                (Step::Subscriptions, done(212, 5, false)),
                (Step::WatchLater, Outcome::Failed("your YouTube sign-in has expired".to_string())),
            ],
            expired: true,
            slowed: false,
        };
        assert_eq!(
            summary(&report),
            "Imported from YouTube: 5 new subscriptions, Watch later failed: your YouTube sign-in has expired. \
             Stopped: your YouTube sign-in has expired. Sign in again under Settings > Account."
        );
        assert!(!report.succeeded());
        assert_eq!(summary(&Report { expired: true, ..Report::default() }), "Nothing was imported from YouTube. Stopped: your YouTube sign-in has expired. Sign in again under Settings > Account.");
    }

    #[test]
    fn a_timing_line_holds_counts_only() {
        assert_eq!(
            timing_line(Step::Subscriptions, &done(212, 5, false)),
            "account import: subscriptions 212 read, 5 new"
        );
        assert_eq!(
            timing_line(Step::History, &done(2000, 10, true)),
            "account import: watch history 2000 read, 10 new, cut short by the cap"
        );
        // The reason can quote a page; the line does not.
        assert_eq!(
            timing_line(Step::Playlists, &Outcome::Failed("A playlist name".to_string())),
            "account import: playlists failed"
        );
    }

    #[test]
    fn a_history_entry_is_dated_to_local_midnight_of_its_day_and_keeps_its_order() {
        let card = VideoCard {
            id: "aaaaaaaaaaa".to_string(),
            title: String::new(),
            channel_id: String::new(),
            channel_name: String::new(),
            channel_avatar: String::new(),
            duration: 0,
            views: 0,
            published: String::new(),
            published_unix: 0,
            thumbnail: String::new(),
            live: false,
        };
        let day = 1_795_910_400; // 2026-11-28 00:00 UTC
        let midnight = local_midnight(day).expect("a midnight");
        let now = (day + 3 * 86_400) * 1000;
        let on_day = Watched { card: card.clone(), day: Some(day) };
        let first = watched_at(&on_day, 0, now);
        let second = watched_at(&on_day, 1, now);
        assert_eq!(first, midnight + HISTORY_CAP as i64);
        assert!(second < first && second > midnight);

        let unknown = Watched { card: card.clone(), day: None };
        assert_eq!(watched_at(&unknown, 3, now), now - 3);
        // A day that has not started here yet is not later than now.
        let ahead = Watched { card, day: Some(day) };
        assert_eq!(watched_at(&ahead, 2, midnight), midnight - 2);
    }

    #[test]
    fn writes_thousands_with_commas() {
        assert_eq!(thousands(5), "5");
        assert_eq!(thousands(2000), "2,000");
        assert_eq!(thousands(5000), "5,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
