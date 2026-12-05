//! The download queue: one yt-dlp run per video, two at a time.
//!
//! The list itself lives in the database (`db::Download`). This file holds
//! what a download is made of: the yt-dlp arguments, what its output lines
//! mean, which entry starts next, the worker that runs one, and the checks
//! made before a path is deleted or opened.
//!
//! A download never uses the account: yt-dlp is given no session in any mode.

use crate::db::{Download, DownloadState};
use crate::tools;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How many downloads run at once; the rest wait their turn.
pub const MAX_RUNNING: usize = 2;

/// YouTube offers this client no format with picture and sound in one file,
/// so every download is two files that ffmpeg joins.
pub const FFMPEG_NOTICE: &str =
    "Downloads need ffmpeg: put ffmpeg.exe next to UnlistD.exe or install it on PATH.";

/// What yt-dlp prints while it downloads. `download:` names the kind of line
/// the template is for and is not printed; `unlistd` is, and marks the line.
const PROGRESS_TEMPLATE: &str =
    "download:unlistd %(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s";

/// The files Open hands to the system's player. Anything else a finished
/// entry points at is only ever shown in its folder.
const MEDIA_EXTENSIONS: [&str; 6] = ["mp4", "mkv", "webm", "m4a", "mp3", "opus"];

const TEMP_PREFIX: &str = ".unlistd-";

/// The longest failure reason kept, in characters.
const ERROR_LENGTH: usize = 200;

/// Where downloads go until the user chooses a folder: `Videos\UnlistD` in
/// the user's profile on Windows, `Movies/UnlistD` in the home folder
/// elsewhere.
pub fn default_folder() -> PathBuf {
    default_folder_named("UnlistD")
}

/// The default from before the app was renamed. Downloads saved there stay
/// listed, and still open while the default folder is in use.
fn old_default_folder() -> PathBuf {
    default_folder_named("RustTube")
}

fn default_folder_named(name: &str) -> PathBuf {
    let (home, videos) = if cfg!(windows) {
        ("USERPROFILE", "Videos")
    } else {
        ("HOME", "Movies")
    };
    std::env::var_os(home)
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(videos)
        .join(name)
}

/// Why a video cannot be downloaded right now, for the menu entry to say.
pub fn blocked(live: bool, upcoming: bool, ffmpeg: bool) -> Option<&'static str> {
    if live {
        Some("A live stream cannot be downloaded.")
    } else if upcoming {
        Some("This video has not started yet.")
    } else if !ffmpeg {
        Some(FFMPEG_NOTICE)
    } else {
        None
    }
}

/// The folder an entry's unfinished files are kept in, inside the download
/// folder. Its name comes from the row id alone.
pub fn temp_dir(folder: &Path, row_id: i64) -> PathBuf {
    folder.join(format!("{TEMP_PREFIX}{row_id}"))
}

/// The yt-dlp arguments that download one video into `folder`.
///
/// The format is the best picture no taller than `max_height` with the best
/// sound, and the sort makes resolution count first, then H.264 over other
/// video codecs, then AAC over other audio codecs. At 1080p and below YouTube
/// has H.264, so the MP4 plays anywhere; above it the picture is VP9 or AV1,
/// because the height the user chose matters more than the codec.
///
/// The id is checked here because it reaches the app from the sync file and
/// library imports too, and the URL comes after `--` so that nothing in it
/// can be read as an option.
pub fn ytdlp_args(
    video_id: &str,
    row_id: i64,
    folder: &Path,
    max_height: u32,
    ffmpeg: &Path,
) -> Result<Vec<OsString>, String> {
    if !unlistd_youtube::is_video_id(video_id) {
        return Err("Invalid video ID".to_string());
    }
    let mut home = OsString::from("home:");
    home.push(folder);
    let mut temp = OsString::from("temp:");
    temp.push(temp_dir(folder, row_id));

    let mut args: Vec<OsString> = Vec::new();
    // A configuration file can add an account or a proxy to the call.
    args.push("--ignore-config".into());
    // Without it the printed file path is written in the system's code page
    // on Windows, and a title outside it comes back as a path to no file.
    args.extend(["--encoding".into(), "utf-8".into()]);
    args.extend(["-f".into(), format!("bv*[height<={max_height}]+ba/b[height<={max_height}]").into()]);
    args.extend(["-S".into(), "res,vcodec:h264,acodec:aac".into()]);
    args.extend(["--merge-output-format".into(), "mp4".into()]);
    args.extend(["--no-playlist".into(), "--newline".into(), "--progress".into()]);
    args.extend(["--progress-template".into(), PROGRESS_TEMPLATE.into()]);
    args.extend(["--print".into(), "after_move:filepath".into()]);
    args.extend(["--ffmpeg-location".into(), ffmpeg.into()]);
    args.extend(["-P".into(), home, "-P".into(), temp]);
    // The title becomes the file name, made valid for Windows by yt-dlp.
    // The id is in the name so that two videos with one title are two files.
    args.extend(["-o".into(), "%(title)s [%(id)s].%(ext)s".into(), "--windows-filenames".into()]);
    args.extend(["--".into(), format!("https://www.youtube.com/watch?v={video_id}").into()]);
    Ok(args)
}

/// How far a running download is. Lives in memory only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub percent: f32,
    /// As yt-dlp writes it, such as `1.2MiB/s`; empty while unknown.
    pub speed: String,
    /// Time left, such as `00:31`; empty while unknown.
    pub eta: String,
}

/// Reads a line written for `PROGRESS_TEMPLATE`. The picture and the sound are
/// two files, so the percentage runs to 100 twice.
pub fn parse_progress(line: &str) -> Option<Progress> {
    let line = line.trim();
    let line = line.strip_prefix("download:").unwrap_or(line);
    let mut fields = line.strip_prefix("unlistd ")?.split('|');
    let percent = fields.next()?.trim().strip_suffix('%')?.trim().parse::<f32>().ok()?;
    let speed = known(fields.next()?);
    let eta = known(fields.next()?);
    Some(Progress { percent, speed, eta })
}

/// yt-dlp writes `NA` or `Unknown` for a number it does not have yet.
fn known(field: &str) -> String {
    let field = field.trim();
    if field == "NA" || field.starts_with("Unknown") {
        String::new()
    } else {
        field.to_string()
    }
}

/// The finished file, from the line `--print after_move:filepath` writes: an
/// absolute path on a line of its own.
pub fn printed_path(line: &str) -> Option<PathBuf> {
    let path = Path::new(line.trim());
    path.is_absolute().then(|| path.to_path_buf())
}

/// The reason in one of yt-dlp's `ERROR:` lines, without the
/// `[youtube] <id>:` in front of it, cut before any link and kept short.
pub fn error_text(line: &str) -> Option<String> {
    let mut text = line.trim().strip_prefix("ERROR:")?.trim();
    if let Some((_, rest)) = text.strip_prefix('[').and_then(|tagged| tagged.split_once("] ")) {
        text = match rest.split_once(": ") {
            Some((id, reason)) if unlistd_youtube::is_video_id(id) => reason,
            _ => rest,
        };
    }
    if let Some(link) = [text.find("http://"), text.find("https://")].into_iter().flatten().min() {
        // Keep whole sentences: the one with the link in it says "See ...".
        let before = &text[..link];
        text = match before.rfind(". ") {
            Some(end) => &before[..=end],
            None => before,
        };
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= ERROR_LENGTH {
        return Some(text.to_string());
    }
    let mut short: String = text.chars().take(ERROR_LENGTH - 1).collect();
    short.push('…');
    Some(short)
}

/// The entry to start now, if any: none while `MAX_RUNNING` are running,
/// otherwise the one that has waited longest. `running` is how many workers
/// this app holds, not how many rows say Running: another copy of the app
/// can rewrite the rows, and it must not make this one start more.
pub fn next_to_start(rows: &[Download], running: usize) -> Option<&Download> {
    if running >= MAX_RUNNING {
        return None;
    }
    rows.iter()
        .filter(|row| row.state == DownloadState::Queued)
        .min_by_key(|row| (row.updated_at, row.id))
}

/// Make the download folder and the entry's temp folder inside it. Creating
/// the temp folder is also the proof that the download folder can be written.
fn prepare_folder(folder: &Path, temp: &Path) -> Result<(), String> {
    std::fs::create_dir_all(temp).map_err(|err| {
        format!(
            "UnlistD cannot write to the download folder {}: {err}. Choose another folder on the Downloads page.",
            folder.display()
        )
    })
}

/// Delete an entry's temp folder with everything in it, and say whether it is
/// gone. Only a folder directly inside the download folder and named
/// `.unlistd-<number>` is ever deleted; anything else is left alone.
pub fn remove_temp(folder: &Path, temp: &Path) -> bool {
    let numbered = temp
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(TEMP_PREFIX))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    if !numbered || temp.parent() != Some(folder) {
        return false;
    }
    let _ = std::fs::remove_dir_all(temp);
    !temp.exists()
}

/// Whether Open may hand this file to the system: it still exists, sits
/// directly in the download folder, and is a media file. The path comes from
/// the database, and the system would run a program as readily as play a video.
pub fn can_open(file: &Path, folder: &Path) -> bool {
    let media = file
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| MEDIA_EXTENSIONS.iter().any(|known| extension.eq_ignore_ascii_case(known)));
    media && file.parent() == Some(folder) && file.is_file()
}

/// `can_open` for a download listed on the Downloads page while `folder` is
/// the download folder: one saved in the old default folder still opens when
/// the user never chose a folder of their own.
pub fn may_open(file: &Path, folder: &Path) -> bool {
    may_open_with(file, folder, &default_folder(), &old_default_folder())
}

fn may_open_with(file: &Path, folder: &Path, default: &Path, old_default: &Path) -> bool {
    can_open(file, folder) || (folder == default && can_open(file, old_default))
}

/// The command that opens a file with its default app, or a folder in the file
/// manager: the same way `update::reveal` shows a downloaded update. No command
/// interpreter is involved, and the path is exactly one argument.
fn open_command(path: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("explorer");
        // Explorer splits its own command line at commas, and the standard
        // library only quotes an argument that has a space in it. A file name
        // cannot contain a quote, so quoting here is always well-formed.
        command.raw_arg(format!("\"{}\"", path.display()));
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("open");
        command.arg(path);
        command
    }
}

/// Open a file with its default app, or a folder in the file manager.
pub fn open(path: &Path) {
    let _ = open_command(path).spawn();
}

// ------------------------------------------------------------------- workers

/// What a download's worker reports back.
pub enum Event {
    Progress(Progress),
    Finished(Outcome),
}

/// How a download ended.
pub enum Outcome {
    /// With the file yt-dlp says it saved.
    Done(PathBuf),
    Uploaded(PathBuf),
    UploadFailed(PathBuf, String),
    Failed(String),
    /// The user cancelled it, and its temp folder was removed.
    Cancelled,
}

/// Everything a worker needs, gathered on the interface thread.
pub struct Request {
    pub row_id: i64,
    pub video_id: String,
    pub folder: PathBuf,
    pub max_height: u32,
    pub ytdlp: PathBuf,
    pub ffmpeg: PathBuf,
    pub cloud_destination: String,
}

/// What the app and a worker share about one running download.
#[derive(Default)]
struct Control {
    /// `None` until yt-dlp has started, and again once it has ended.
    job: Option<tools::Job>,
    /// The download was told to end. A worker that has not started yt-dlp yet
    /// ends it as soon as it has.
    stopped: bool,
    /// It was told to end by the user, so its temp folder goes too.
    cancelled: bool,
}

/// The app's hold on a running download.
pub struct Handle(Arc<Mutex<Control>>);

impl Handle {
    /// End the download and remove what it has fetched so far. The worker
    /// reports `Outcome::Cancelled` once that is done.
    pub fn cancel(&self) {
        self.end(true);
    }

    /// End the download because the app is closing. Its partial files stay, so
    /// that Retry continues from them.
    pub fn stop(&self) {
        self.end(false);
    }

    fn end(&self, cancelled: bool) {
        let mut control = lock(&self.0);
        control.stopped = true;
        control.cancelled |= cancelled;
        if let Some(job) = control.job.as_mut() {
            let _ = job.kill();
        }
    }
}

fn lock(control: &Mutex<Control>) -> MutexGuard<'_, Control> {
    control.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run one download on a thread of its own. `report` is called from that
/// thread with every progress line and, last, with how the download ended.
pub fn start(
    request: Request,
    record_local_file: impl Fn(&Path) -> bool + Send + 'static,
    report: impl Fn(Event) + Send + 'static,
) -> Handle {
    let handle = Handle(Arc::new(Mutex::new(Control::default())));
    let control = Arc::clone(&handle.0);
    std::thread::spawn(move || {
        let outcome = run(&request, &control, &record_local_file, &report);
        report(Event::Finished(outcome));
    });
    handle
}

fn run(
    request: &Request,
    control: &Mutex<Control>,
    record_local_file: &impl Fn(&Path) -> bool,
    report: &impl Fn(Event),
) -> Outcome {
    let temp = temp_dir(&request.folder, request.row_id);
    let args = match ytdlp_args(
        &request.video_id,
        request.row_id,
        &request.folder,
        request.max_height,
        &request.ffmpeg,
    ) {
        Ok(args) => args,
        Err(err) => return Outcome::Failed(err),
    };
    if let Err(err) = prepare_folder(&request.folder, &temp) {
        return Outcome::Failed(err);
    }

    let mut command = Command::new(&request.ytdlp);
    // yt-dlp.exe unpacks itself into the system temp folder and cannot tidy
    // up when it is ended, so a cancel would leave a copy behind each time.
    // Unpacked into the entry's own temp folder, it is removed with it.
    command
        .args(&args)
        .env("TEMP", &temp)
        .env("TMP", &temp)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut job = match tools::Job::spawn(&mut command) {
        Ok(job) => job,
        Err(err) => return Outcome::Failed(format!("Could not start yt-dlp: {err}")),
    };
    let stdout = job.child_mut().stdout.take().expect("yt-dlp stdout is piped");
    let stderr = job.child_mut().stderr.take().expect("yt-dlp stderr is piped");
    {
        let mut control = lock(control);
        if control.stopped {
            let _ = job.kill();
        }
        control.job = Some(job);
    }

    // Both pipes are read at once: a full one would stall yt-dlp.
    let errors = std::thread::spawn(move || {
        let mut last = None;
        each_line(stderr, |line| {
            if let Some(text) = error_text(line) {
                last = Some(text);
            }
        });
        last
    });
    let mut file = None;
    each_line(stdout, |line| {
        if let Some(progress) = parse_progress(line) {
            report(Event::Progress(progress));
        } else if let Some(path) = printed_path(line) {
            file = Some(path);
        }
    });
    let error = errors.join().ok().flatten();
    // The pipes close when the last process holding them has ended, so this
    // wait is short. Dropping the job afterwards closes it.
    let status = wait(control);
    let cancelled = {
        let mut control = lock(control);
        control.job = None;
        control.cancelled
    };

    if cancelled {
        // Windows can hold a file for a moment after its process has ended.
        for _ in 0..10 {
            if remove_temp(&request.folder, &temp) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        return Outcome::Cancelled;
    }
    match (status.is_some_and(|status| status.success()), file) {
        (true, Some(file)) => {
            // The file was moved out of it; what is left is empty.
            remove_temp(&request.folder, &temp);
            if request.cloud_destination.is_empty() {
                return Outcome::Done(file);
            }
            if !may_open(&file, &request.folder) {
                return Outcome::UploadFailed(file, "The downloaded file is outside the download folder.".into());
            }
            if !record_local_file(&file) {
                return Outcome::UploadFailed(file, "Could not record the local file before upload.".into());
            }
            report(Event::Progress(Progress { percent: 100.0, speed: "Uploading to cloud".into(), eta: String::new() }));
            match upload(&file, &request.cloud_destination, control) {
                Ok(()) => Outcome::Uploaded(file),
                Err(error) => Outcome::UploadFailed(file, error),
            }
        }
        (true, None) => Outcome::Failed("yt-dlp ended without naming the file it saved.".to_string()),
        (false, _) => Outcome::Failed(error.unwrap_or_else(|| "yt-dlp could not download this video.".to_string())),
    }
}

/// A configured rclone remote and a bucket path, with credentials in rclone.
pub fn valid_cloud_destination(destination: &str) -> bool {
    destination.split_once(':').is_some_and(|(remote, path)| {
        remote.len() > 1
            && remote.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'_' | b'-' | b'.'))
            && !path.trim_matches('/').is_empty()
            && !path.contains([':', '\\', '\r', '\n'])
    })
}

fn upload(file: &Path, destination: &str, control: &Mutex<Control>) -> Result<(), String> {
    if !valid_cloud_destination(destination) {
        return Err("Enter an rclone remote and bucket, such as r2:videos.".into());
    }
    let mut command = Command::new(crate::sync::rclone_binary());
    command.args(["copy", "--immutable", "--"])
        .arg(file)
        .arg(destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    {
        let mut state = lock(control);
        if state.stopped {
            return Err("Cloud upload was stopped.".into());
        }
        state.job = Some(tools::Job::spawn(&mut command)
            .map_err(|err| format!("Could not start rclone: {err}"))?);
    }
    let status = wait(control);
    let mut state = lock(control);
    state.job = None;
    if state.stopped {
        return Err("Cloud upload was stopped.".into());
    }
    if status.is_some_and(|status| status.success()) {
        Ok(())
    } else {
        Err("rclone could not upload the video. Check the remote, bucket and write access.".into())
    }
}

/// Wait for yt-dlp itself to end, without holding the lock while waiting: the
/// interface thread takes it to cancel.
fn wait(control: &Mutex<Control>) -> Option<ExitStatus> {
    loop {
        match lock(control).job.as_mut()?.child_mut().try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => return None,
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Call `each` with every line of a pipe until it closes. A line that is not
/// valid UTF-8 is read as far as it is, instead of ending the reading.
fn each_line(pipe: impl Read, mut each: impl FnMut(&str)) {
    let mut reader = BufReader::new(pipe);
    let mut bytes = Vec::new();
    while reader.read_until(b'\n', &mut bytes).is_ok_and(|read| read > 0) {
        each(&String::from_utf8_lossy(&bytes));
        bytes.clear();
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn cloud_destination_requires_a_named_remote_and_bucket() {
        assert!(super::valid_cloud_destination("r2:videos/archive"));
        assert!(super::valid_cloud_destination("bunny:videos"));
        assert!(!super::valid_cloud_destination(":s3:videos"));
        assert!(!super::valid_cloud_destination("C:\\Videos"));
        assert!(!super::valid_cloud_destination("r2:"));
    }

    use super::*;
    use std::time::Instant;

    fn text(args: &[OsString]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unlistd-downloads-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn row(id: i64, state: DownloadState, updated_at: i64) -> Download {
        Download {
            id,
            video_id: format!("video{id:06}"),
            title: String::new(),
            channel_name: String::new(),
            state,
            file_path: String::new(),
            error: String::new(),
            created_at: 0,
            updated_at,
        }
    }

    #[test]
    fn the_arguments_are_fenced_and_end_with_the_watch_url() {
        let separator = std::path::MAIN_SEPARATOR;
        let args = ytdlp_args("dQw4w9WgXcQ", 7, Path::new("downloads"), 1080, Path::new("tools/ffmpeg.exe")).unwrap();
        let args = text(&args);
        assert_eq!(
            args,
            [
                "--ignore-config",
                "--encoding",
                "utf-8",
                "-f",
                "bv*[height<=1080]+ba/b[height<=1080]",
                "-S",
                "res,vcodec:h264,acodec:aac",
                "--merge-output-format",
                "mp4",
                "--no-playlist",
                "--newline",
                "--progress",
                "--progress-template",
                "download:unlistd %(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s",
                "--print",
                "after_move:filepath",
                "--ffmpeg-location",
                "tools/ffmpeg.exe",
                "-P",
                "home:downloads",
                "-P",
                &format!("temp:downloads{separator}.unlistd-7"),
                "-o",
                "%(title)s [%(id)s].%(ext)s",
                "--windows-filenames",
                "--",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            ]
        );
        // The builder has no mode to be given: a download is anonymous whether
        // or not the app is signed in.
        for arg in &args {
            assert!(!arg.contains("cookies"), "{arg}");
            assert!(!arg.contains("add-header"), "{arg}");
            assert!(!arg.contains("username") && !arg.contains("netrc"), "{arg}");
        }
        assert_eq!(args.iter().position(|arg| arg == "--"), Some(args.len() - 2));
    }

    #[test]
    fn the_format_is_capped_at_the_quality_asked_for() {
        let args = text(&ytdlp_args("dQw4w9WgXcQ", 1, Path::new("d"), 480, Path::new("ffmpeg")).unwrap());
        assert_eq!(args[4], "bv*[height<=480]+ba/b[height<=480]");
    }

    #[test]
    fn an_id_that_is_not_a_video_id_never_becomes_an_argument() {
        for id in ["", "dQw4w9WgXc", "dQw4w9WgXcQQ", "--exec=calc", "dQw4w9&calc", "dQw4w9 gXcQ", "../../../etc"] {
            assert!(ytdlp_args(id, 1, Path::new("d"), 1080, Path::new("ffmpeg")).is_err(), "{id}");
        }
    }

    #[test]
    fn a_progress_line_gives_percent_speed_and_time_left() {
        assert_eq!(
            parse_progress("download:unlistd  42.3%|1.2MiB/s|00:31"),
            Some(Progress { percent: 42.3, speed: "1.2MiB/s".into(), eta: "00:31".into() })
        );
        // As yt-dlp 2026.08.19 wrote them: the template's "download:" names the
        // kind of line and is not printed.
        assert_eq!(
            parse_progress("unlistd   0.5%| 143.69KiB/s|00:01"),
            Some(Progress { percent: 0.5, speed: "143.69KiB/s".into(), eta: "00:01".into() })
        );
        assert_eq!(
            parse_progress("unlistd 100.0%|388.57KiB/s|NA\r"),
            Some(Progress { percent: 100.0, speed: "388.57KiB/s".into(), eta: String::new() })
        );
        assert_eq!(
            parse_progress("unlistd   3.0%|Unknown B/s|Unknown"),
            Some(Progress { percent: 3.0, speed: String::new(), eta: String::new() })
        );
    }

    #[test]
    fn other_lines_are_not_progress() {
        for line in [
            "",
            "[download] Destination: Me at the zoo.f160.mp4",
            "[Merger] Merging formats into \"Me at the zoo.mp4\"",
            "unlistd is also a word a title can start with",
            "unlistd  N/A%|1.2MiB/s|00:31",
            "unlistd 42.3%",
            "C:\\Videos\\UnlistD\\Me at the zoo.mp4",
        ] {
            assert_eq!(parse_progress(line), None, "{line}");
        }
    }

    #[test]
    fn the_printed_file_is_the_absolute_path_on_a_line_of_its_own() {
        let file = std::env::temp_dir().join("Tom & Jerry, the 'best' one.mp4");
        let line = format!("{}\r", file.display());
        assert_eq!(printed_path(&line), Some(file));
        assert_eq!(printed_path("unlistd  42.3%|1.2MiB/s|00:31"), None);
        assert_eq!(printed_path("Me at the zoo.mp4"), None);
        assert_eq!(printed_path(""), None);
    }

    #[test]
    fn a_failure_is_the_reason_from_yt_dlps_error_line() {
        assert_eq!(
            error_text("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable"),
            Some("This video is unavailable".to_string())
        );
        assert_eq!(
            error_text("ERROR: unable to open for writing: [Errno 13] Permission denied"),
            Some("unable to open for writing: [Errno 13] Permission denied".to_string())
        );
        assert_eq!(error_text("WARNING: [youtube] Falling back to generic n function search"), None);
        assert_eq!(error_text("unlistd  42.3%|1.2MiB/s|00:31"), None);
        assert_eq!(error_text("ERROR:"), None);
    }

    #[test]
    fn a_failure_is_shown_short_and_without_a_url() {
        // Shaped like yt-dlp's advice lines; the wording is made up.
        let line = "ERROR: [youtube] dQw4w9WgXcQ: This video is not available in your country. \
                    See https://github.com/yt-dlp/yt-dlp#geo-restriction for workarounds";
        assert_eq!(error_text(line), Some("This video is not available in your country.".to_string()));
        assert_eq!(
            error_text("ERROR: Unable to download https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some("Unable to download".to_string())
        );

        let long = format!("ERROR: {}", "word ".repeat(100));
        let shown = error_text(&long).unwrap();
        assert_eq!(shown.chars().count(), 200);
        assert!(shown.ends_with('…'));
    }

    #[test]
    fn a_third_download_waits_until_one_of_two_ends() {
        use DownloadState::*;
        let mut rows = vec![row(1, Running, 10), row(2, Running, 20), row(3, Queued, 30)];
        assert_eq!(next_to_start(&rows, 2), None);

        rows[0].state = Done;
        assert_eq!(next_to_start(&rows, 1).map(|row| row.id), Some(3));

        // It started: both slots are taken again.
        rows[2].state = Running;
        assert_eq!(next_to_start(&rows, 2), None);
    }

    /// Another copy of the app marks every running row interrupted when it
    /// starts. The two workers here are still running, so nothing more starts.
    #[test]
    fn rows_rewritten_by_another_copy_of_the_app_do_not_free_a_slot() {
        use DownloadState::*;
        let rows = vec![row(1, Interrupted, 10), row(2, Interrupted, 20), row(3, Queued, 30)];
        assert_eq!(next_to_start(&rows, 2), None);
    }

    #[test]
    fn the_entry_that_waited_longest_starts_first() {
        use DownloadState::*;
        let rows = vec![
            row(5, Queued, 300),
            row(4, Failed, 50),
            row(3, Queued, 100),
            row(2, Interrupted, 10),
            row(1, Queued, 200),
        ];
        assert_eq!(next_to_start(&rows, 0).map(|row| row.id), Some(3));
        assert_eq!(next_to_start(&[row(1, Cancelled, 10), row(2, Done, 20)], 0), None);
        assert_eq!(next_to_start(&[], 0), None);
    }

    #[test]
    fn the_temp_folder_is_named_from_the_row() {
        assert_eq!(temp_dir(Path::new("downloads"), 7), Path::new("downloads").join(".unlistd-7"));
    }

    #[test]
    fn a_cancelled_downloads_temp_folder_is_removed_with_what_is_in_it() {
        let folder = scratch("cancel");
        let temp = temp_dir(&folder, 7);
        std::fs::create_dir_all(&temp).unwrap();
        std::fs::write(temp.join("video.f137.mp4.part"), b"partial").unwrap();
        assert!(remove_temp(&folder, &temp));
        assert!(!temp.exists());
        // Nothing there is as good as removed.
        assert!(remove_temp(&folder, &temp));
        assert!(folder.is_dir());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn nothing_but_a_temp_folder_directly_inside_the_download_folder_is_removed() {
        let base = scratch("guard");
        let folder = base.join("downloads");
        let kept = [
            // Not inside the download folder.
            base.join("elsewhere").join(".unlistd-7"),
            // Inside it, but not directly.
            folder.join("nested").join(".unlistd-7"),
            // Directly inside it, but not a temp folder's name.
            folder.join("Holiday videos"),
            folder.join(".unlistd-"),
            folder.join(".unlistd-7a"),
            folder.join(".unlistd-update"),
        ];
        for dir in &kept {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("keep.txt"), b"keep").unwrap();
            assert!(!remove_temp(&folder, dir), "{}", dir.display());
            assert!(dir.join("keep.txt").is_file(), "{}", dir.display());
        }
        // A path that only reads as a child of the download folder.
        let sideways = folder.join("..").join("elsewhere").join(".unlistd-7");
        assert!(!remove_temp(&folder, &sideways));
        assert!(!remove_temp(&folder, &folder));
        assert!(!remove_temp(&folder, &base));
        assert!(base.join("elsewhere").join(".unlistd-7").join("keep.txt").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_missing_download_folder_is_created() {
        let base = scratch("create");
        let folder = base.join("Videos").join("UnlistD");
        assert_eq!(prepare_folder(&folder, &temp_dir(&folder, 3)), Ok(()));
        assert!(temp_dir(&folder, 3).is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_folder_that_cannot_be_written_fails_with_a_message_that_names_it() {
        let base = scratch("unwritable");
        // Nothing can be created underneath a file.
        let file = base.join("not a folder");
        std::fs::write(&file, b"").unwrap();
        let folder = file.join("UnlistD");
        let error = prepare_folder(&folder, &temp_dir(&folder, 3)).unwrap_err();
        assert!(error.contains("cannot write to the download folder"), "{error}");
        assert!(error.contains(&folder.display().to_string()), "{error}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_download_in_the_old_default_folder_opens_only_while_the_default_is_in_use() {
        let base = std::env::temp_dir().join(format!("unlistd-downloads-old-{}", uuid::Uuid::new_v4()));
        let (default, old, chosen) = (base.join("UnlistD"), base.join("RustTube"), base.join("Chosen"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("Me at the zoo.mp4"), b"video").unwrap();
        std::fs::write(old.join("Setup.exe"), b"program").unwrap();

        assert!(may_open_with(&old.join("Me at the zoo.mp4"), &default, &default, &old));
        assert!(!may_open_with(&old.join("Setup.exe"), &default, &default, &old), "still media only");
        assert!(!may_open_with(&old.join("Me at the zoo.mp4"), &chosen, &default, &old), "a chosen folder is the only one");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_a_media_file_inside_the_download_folder_can_be_opened() {
        let base = scratch("open");
        let folder = base.join("downloads");
        let other = base.join("other");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        for name in ["Tom & Jerry.mp4", "Loud.MP4", "Song.opus", "Notes.txt", "Setup.exe", "Script.mp4.bat", "mp4"] {
            std::fs::write(folder.join(name), b"").unwrap();
        }
        std::fs::write(other.join("Elsewhere.mp4"), b"").unwrap();

        assert!(can_open(&folder.join("Tom & Jerry.mp4"), &folder));
        assert!(can_open(&folder.join("Loud.MP4"), &folder));
        assert!(can_open(&folder.join("Song.opus"), &folder));
        // Not media.
        assert!(!can_open(&folder.join("Notes.txt"), &folder));
        assert!(!can_open(&folder.join("Setup.exe"), &folder));
        assert!(!can_open(&folder.join("Script.mp4.bat"), &folder));
        assert!(!can_open(&folder.join("mp4"), &folder));
        // Gone.
        assert!(!can_open(&folder.join("Deleted.mp4"), &folder));
        // Not inside the download folder, however the path is spelled.
        assert!(!can_open(&other.join("Elsewhere.mp4"), &folder));
        assert!(!can_open(&folder.join("..").join("other").join("Elsewhere.mp4"), &folder));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `&`, a comma, quotes and spaces are all legal in a Windows file name,
    /// and each means something to a command interpreter.
    #[test]
    fn a_path_is_handed_over_as_one_argument() {
        let file = std::env::temp_dir().join("Tom & Jerry, the 'best' one %PATH%.mp4");
        let command = open_command(&file);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args.len(), 1);
        if cfg!(windows) {
            assert_eq!(command.get_program(), "explorer");
            assert_eq!(args[0].to_string_lossy(), format!("\"{}\"", file.display()));
        } else {
            assert_eq!(command.get_program(), "open");
            assert_eq!(args[0], file.as_os_str());
        }
    }

    #[test]
    fn a_live_or_upcoming_video_and_a_missing_ffmpeg_each_block_the_download() {
        assert_eq!(blocked(false, false, true), None);
        assert_eq!(blocked(true, false, true), Some("A live stream cannot be downloaded."));
        assert_eq!(blocked(false, true, true), Some("This video has not started yet."));
        assert_eq!(
            blocked(false, false, false),
            Some("Downloads need ffmpeg: put ffmpeg.exe next to UnlistD.exe or install it on PATH.")
        );
        // What the video is comes first: ffmpeg would not help.
        assert_eq!(blocked(true, false, false), Some("A live stream cannot be downloaded."));
    }

    #[test]
    fn downloads_go_to_a_unlistd_folder_in_the_users_videos() {
        let folder = default_folder();
        if cfg!(windows) {
            assert!(folder.ends_with(Path::new("Videos").join("UnlistD")), "{}", folder.display());
        } else {
            assert!(folder.ends_with(Path::new("Movies").join("UnlistD")), "{}", folder.display());
        }
    }

    // ------------------------------------------------------ real downloads
    //
    // Run by hand on a machine with yt-dlp, ffmpeg and a network:
    // `cargo test <name> -- --ignored --nocapture`.

    /// The row every real download is given. Its temp folder is `.unlistd-7`.
    const REAL_ROW: i64 = 7;

    /// A download by the worker the app starts, with the real yt-dlp and
    /// ffmpeg, into a folder of its own. Dropping it ends the download and
    /// removes the folder, so a failed assertion leaves nothing behind.
    struct RealDownload {
        folder: PathBuf,
        handle: Handle,
        events: std::sync::mpsc::Receiver<Event>,
    }

    impl RealDownload {
        fn start(name: &str, video_id: &str, max_height: u32) -> RealDownload {
            let ffmpeg = tools::locate("ffmpeg")
                .expect("this test needs ffmpeg: put ffmpeg.exe next to the test program or on PATH");
            let folder = scratch(name);
            let (sender, events) = std::sync::mpsc::channel();
            let request = Request {
                row_id: REAL_ROW,
                video_id: video_id.to_string(),
                folder: folder.clone(),
                max_height,
                ytdlp: tools::ytdlp(),
                ffmpeg,
                cloud_destination: String::new(),
            };
            let handle = super::start(request, |_| true, move |event| {
                let _ = sender.send(event);
            });
            RealDownload { folder, handle, events }
        }

        /// The worker's next event, or `None` when it sent none by `deadline`.
        fn next(&self, deadline: Instant) -> Option<Event> {
            self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
        }

        /// Where the worker keeps this download's unfinished files.
        fn temp(&self) -> PathBuf {
            self.folder.join(format!(".unlistd-{REAL_ROW}"))
        }
    }

    impl Drop for RealDownload {
        fn drop(&mut self) {
            self.handle.cancel();
            // Windows can hold a file for a moment after its process has ended.
            for _ in 0..25 {
                let _ = std::fs::remove_dir_all(&self.folder);
                if !self.folder.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    fn ending(outcome: &Outcome) -> String {
        match outcome {
            Outcome::Done(file) => format!("Done({})", file.display()),
            Outcome::Uploaded(file) => format!("Uploaded({})", file.display()),
            Outcome::UploadFailed(_, error) => format!("Upload failed: {error}"),
            Outcome::Failed(error) => format!("Failed({error})"),
            Outcome::Cancelled => "Cancelled".to_string(),
        }
    }

    /// The ids of the running processes with this image name.
    #[cfg(windows)]
    fn process_ids(image: &str) -> std::collections::BTreeSet<u32> {
        let output = Command::new("tasklist")
            .args(["/FO", "CSV", "/NH", "/FI", &format!("IMAGENAME eq {image}")])
            .output()
            .expect("tasklist runs");
        assert!(output.status.success(), "tasklist failed: {}", String::from_utf8_lossy(&output.stderr));
        // One process a line: "yt-dlp.exe","1234","Console","1","12,345 K".
        // With none running the one line is a sentence without a comma.
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split(',').nth(1)?.trim_matches('"').parse().ok())
            .collect()
    }

    #[test]
    #[ignore = "downloads a real video with yt-dlp and ffmpeg"]
    fn a_real_video_is_downloaded_as_an_mp4_in_the_download_folder() {
        let started = Instant::now();
        // "Me at the zoo": nineteen seconds long and public.
        let download = RealDownload::start("real", "jNQXAC9IVRw", 360);
        let deadline = started + Duration::from_secs(300);
        let mut percents = Vec::new();
        let outcome = loop {
            match download.next(deadline) {
                Some(Event::Progress(progress)) => percents.push(progress.percent),
                Some(Event::Finished(outcome)) => break outcome,
                None => panic!("the worker reported no ending within five minutes ({} progress events)", percents.len()),
            }
        };
        let elapsed = started.elapsed();
        let Outcome::Done(file) = outcome else {
            panic!("the download ended as {}", ending(&outcome));
        };
        assert!(file.is_file(), "{} is not a file", file.display());
        let size = std::fs::metadata(&file).unwrap().len();
        eprintln!(
            "saved {:?}, {size} bytes, after {} progress events, in {:.1} s",
            file.file_name().unwrap_or_default(),
            percents.len(),
            elapsed.as_secs_f32()
        );

        assert!(percents.iter().any(|percent| (0.0..=100.0).contains(percent)), "{percents:?}");
        // Compared as the system resolves them: the temp folder can be
        // spelled with a short name that yt-dlp need not keep.
        assert_eq!(
            file.canonicalize().unwrap().parent(),
            Some(download.folder.canonicalize().unwrap().as_path()),
            "{} is not directly inside {}",
            file.display(),
            download.folder.display()
        );
        assert!(size > 100 * 1024, "{size} bytes");
        assert_eq!(file.extension().and_then(|extension| extension.to_str()), Some("mp4"), "{}", file.display());
        assert!(!download.temp().exists(), "{} was left behind", download.temp().display());
    }

    #[test]
    #[ignore = "downloads part of a real video with yt-dlp and ffmpeg"]
    fn cancelling_a_real_download_ends_yt_dlp_and_removes_its_temp_folder() {
        #[cfg(windows)]
        let before = [process_ids("yt-dlp.exe"), process_ids("ffmpeg.exe")];
        // Three hours long at 1080p: it cannot finish before it is cancelled.
        let download = RealDownload::start("real-cancel", "rQ_J9WH6CGk", 1080);
        let first = match download.next(Instant::now() + Duration::from_secs(60)) {
            Some(Event::Progress(progress)) => progress,
            Some(Event::Finished(outcome)) => panic!("the download ended before any progress, as {}", ending(&outcome)),
            None => panic!("no progress arrived within 60 seconds of starting the download"),
        };
        eprintln!("downloading: {first:?}");
        assert!(download.temp().is_dir(), "{} is not there while downloading", download.temp().display());
        #[cfg(windows)]
        {
            let running: Vec<u32> = process_ids("yt-dlp.exe").difference(&before[0]).copied().collect();
            eprintln!("yt-dlp.exe processes started for this download: {running:?}");
            // Without one, finding none after the cancel would prove nothing.
            assert!(!running.is_empty(), "the process list shows no yt-dlp.exe for a download that is running");
        }

        let cancelled = Instant::now();
        download.handle.cancel();
        let deadline = cancelled + Duration::from_secs(15);
        let outcome = loop {
            match download.next(deadline) {
                Some(Event::Progress(_)) => {}
                Some(Event::Finished(outcome)) => break outcome,
                None => panic!("the worker reported no ending within 15 seconds of the cancel"),
            }
        };
        eprintln!("ended as {} {:.2} s after the cancel", ending(&outcome), cancelled.elapsed().as_secs_f32());
        assert!(matches!(outcome, Outcome::Cancelled), "the download ended as {}", ending(&outcome));

        assert!(!download.temp().exists(), "{} was left behind", download.temp().display());
        let left: Vec<PathBuf> = std::fs::read_dir(&download.folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        eprintln!("left in the download folder: {left:?}");
        let finished: Vec<&PathBuf> = left
            .iter()
            .filter(|path| path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("mp4")))
            .collect();
        assert!(finished.is_empty(), "a cancelled download left {finished:?}");

        #[cfg(windows)]
        {
            std::thread::sleep(Duration::from_secs(3));
            for (image, before) in ["yt-dlp.exe", "ffmpeg.exe"].into_iter().zip(&before) {
                // Only the ones that started during this test: another
                // download on this machine is not this test's to judge.
                let running: Vec<u32> = process_ids(image).difference(before).copied().collect();
                eprintln!("{image} processes still running three seconds after the cancel: {running:?}");
                assert!(running.is_empty(), "{image} outlived the cancel: {running:?}");
            }
        }
    }
}
