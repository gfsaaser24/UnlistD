//! A cast session: the connection to one device, kept up in the background,
//! with what the app asks for going one way and the device's status coming
//! back the other.
//!
//! The connection is TLS to port 8009, where every message is a frame of
//! [`crate::wire`]. A reader task turns frames into messages; the session's
//! own task takes them, the app's commands and the heartbeat in turn, gives
//! each to [`Control`], and writes what it answers.

use crate::control::{Control, Failure, Phase, Status};
use crate::hls::Variant;
use crate::protocol::{MediaInfo, StreamType};
use crate::relay::{self, Entry, Published, Relay};
use crate::tls;
use crate::wire::{self, CastMessage, WireError};
use rustls::pki_types::ServerName;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// How long a device has to accept the connection and finish the handshake.
const CONNECT_TIME: Duration = Duration::from_secs(8);
/// How often the sender pings, as Google's own senders do.
const PING_EVERY: Duration = Duration::from_secs(5);
/// How long the device may say nothing before the connection counts as
/// lost: three pings unanswered.
const SILENCE_LIMIT: Duration = Duration::from_secs(16);

/// What the app asks of a session.
#[derive(Debug)]
pub enum Command {
    Load(Box<Video>),
    Play,
    Pause,
    Seek(f64),
    /// Playback speed, 1.0 being normal.
    Rate(f64),
    /// The device's own volume, from 0 to 1.
    Volume(f64),
    Muted(bool),
    /// Stops the video. The media player stays on the device, ready for the
    /// next one, and the cast goes on.
    StopVideo,
    /// Ends the cast and closes the media player on the device.
    End,
}

/// A video to play on the device: its stream as the app resolved it, and
/// how the device names it on screen.
#[derive(Clone, Debug)]
pub struct Video {
    pub stream: Stream,
    pub title: String,
    pub channel: String,
    pub thumbnail: Option<String>,
    /// Where to start, in seconds.
    pub start: f64,
    /// The length, when the app knows it.
    pub duration: Option<f64>,
    /// The speed to play at, 1 being normal.
    pub rate: f64,
    /// Loaded paused: the user paused while its stream was being found.
    pub paused: bool,
}

/// A stream the way the app's resolver hands it out.
#[derive(Clone, Debug)]
pub struct Stream {
    /// An HLS media playlist, or a single file.
    pub video: String,
    /// The sound's HLS playlist, when it comes apart from the picture.
    pub audio: Option<String>,
    /// When `video` was picked from a master playlist: the variants of it a
    /// device may choose from, best first, all with the sound `audio` and
    /// in one kind of segment. A device's player leaves out the ones past
    /// what it decodes.
    pub variants: Vec<Variant>,
    pub live: bool,
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("the device did not answer")]
    Unreachable,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Tls(#[from] rustls::Error),
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error("the device stopped answering")]
    Silent,
    #[error("the device closed the connection")]
    Closed,
}

/// A cast in progress. Dropping it ends the cast on the device as soon as
/// its task notices; [`Session::finish`] waits for that.
pub struct Session {
    commands: mpsc::UnboundedSender<Command>,
    status: Arc<Mutex<Status>>,
    progress: Arc<Progress>,
    done: std::sync::mpsc::Receiver<()>,
}

/// How far the session's task is with what the app sent it.
#[derive(Default)]
struct Progress {
    sent: AtomicU64,
    handled: AtomicU64,
    finished: AtomicBool,
}

impl Session {
    /// Connects to the device at `device` in the background, serving its
    /// streams through `relay`. `wake` is called whenever the status changes.
    pub fn start(
        runtime: &tokio::runtime::Handle,
        device: SocketAddr,
        relay: Arc<Relay>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let status = Arc::new(Mutex::new(Control::new(Instant::now()).status().clone()));
        let (done_sender, done) = std::sync::mpsc::channel();
        let shared = status.clone();
        let progress = Arc::new(Progress::default());
        let counted = progress.clone();
        runtime.spawn(async move {
            run(device, relay, receiver, shared, Arc::new(wake), &counted).await;
            counted.finished.store(true, Ordering::Release);
            // Nobody may be waiting; the session may already be gone.
            let _ = done_sender.send(());
        });
        Self { commands, status, progress, done }
    }

    pub fn send(&self, command: Command) {
        // A session whose connection ended takes no more commands; its
        // status already says why.
        if self.commands.send(command).is_ok() {
            self.progress.sent.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn status(&self) -> Status {
        match self.status.lock() {
            Ok(status) => status.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Whether the status takes in every command sent so far. Until it
    /// does, it can still show a video the app has moved on from, as one
    /// that finished while the next was already sent.
    pub fn is_settled(&self) -> bool {
        let progress = &self.progress;
        progress.finished.load(Ordering::Acquire)
            || progress.handled.load(Ordering::Acquire) >= progress.sent.load(Ordering::Acquire)
    }

    /// Ends the cast on the device and waits, up to `wait`, for the device
    /// to have been told: for when the app closes, since the relay closes
    /// with it and the device would be left with nothing to play.
    pub fn finish(self, wait: Duration) {
        self.send(Command::End);
        // The wait ends either way; a device that did not hear in time
        // finds the relay gone.
        let _ = self.done.recv_timeout(wait);
    }
}

async fn run(
    device: SocketAddr,
    relay: Arc<Relay>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    shared: Arc<Mutex<Status>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    progress: &Progress,
) {
    let mut control = Control::new(Instant::now());
    let mut served: Option<Served> = None;
    let task = Task { relay: &relay, shared: &shared, wake: &wake, progress };
    let outcome = drive(device, &task, &mut commands, &mut control, &mut served).await;
    if let Err(err) = outcome {
        eprintln!("[cast] {device}: {err}");
        control.lost();
    }
    if let Some(served) = served {
        served.withdraw(&relay);
    }
    publish(&shared, &wake, &control, None);
}

/// What the relay serves for the video on the device: its stream, and the
/// still the device shows while it loads or pauses.
struct Served {
    stream: Published,
    image: Option<Published>,
}

impl Served {
    fn withdraw(&self, relay: &Relay) {
        relay.withdraw(&self.stream.token);
        if let Some(image) = &self.image {
            relay.withdraw(&image.token);
        }
    }
}

/// What the session's task works with besides the connection.
struct Task<'a> {
    relay: &'a Relay,
    shared: &'a Mutex<Status>,
    wake: &'a Arc<dyn Fn() + Send + Sync>,
    progress: &'a Progress,
}

async fn drive(
    device: SocketAddr,
    task: &Task<'_>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    control: &mut Control,
    served: &mut Option<Served>,
) -> Result<(), SessionError> {
    let relay = task.relay;
    let (stream, local) = connect(device).await?;
    let (reader, mut writer) = tokio::io::split(stream);
    let (frames_sender, mut frames) = mpsc::channel(32);
    let reading = AbortOnDrop(tokio::spawn(read_frames(reader, frames_sender)));
    write(&mut writer, control.open()).await?;
    let mut heartbeat = tokio::time::interval(PING_EVERY);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    loop {
        let mut handled = false;
        tokio::select! {
            command = commands.recv() => {
                // The app let go of the session without ending it.
                handled = command.is_some();
                let command = command.unwrap_or(Command::End);
                let messages = match command {
                    Command::Load(video) => match publish_video(relay, local, *video, served) {
                        Some((media, start)) => control.load(media, start, Instant::now()),
                        None => control.refuse(Failure::Declined(
                            "its picture and sound come as two files, which a Cast device cannot play together".to_owned(),
                        )),
                    },
                    Command::Play => control.play(Instant::now()),
                    Command::Pause => control.pause(Instant::now()),
                    Command::Seek(seconds) => control.seek(seconds, Instant::now()),
                    Command::Rate(rate) => control.set_rate(rate),
                    Command::Volume(level) => control.set_volume(level, Instant::now()),
                    Command::Muted(muted) => control.set_muted(muted, Instant::now()),
                    Command::StopVideo => control.stop_video(),
                    Command::End => control.end_cast(),
                };
                write(&mut writer, messages).await?;
            }
            frame = frames.recv() => {
                let message = frame.ok_or(SessionError::Closed)??;
                heard = Instant::now();
                let answers = control.receive(&message, heard);
                write(&mut writer, answers).await?;
            }
            _ = heartbeat.tick() => {
                if heard.elapsed() > SILENCE_LIMIT {
                    return Err(SessionError::Silent);
                }
                write(&mut writer, control.heartbeat(Instant::now())).await?;
            }
        }
        publish(task.shared, task.wake, control, served.as_ref().map(|served| &served.stream));
        if handled {
            task.progress.handled.fetch_add(1, Ordering::Release);
        }
        if control.status().is_over() {
            drop(reading);
            // A device that already closed its end refuses the goodbye.
            let _ = writer.shutdown().await;
            return Ok(());
        }
    }
}

/// Opens the TLS connection, and says which of this computer's addresses
/// reaches the device: the relay is offered to the device there.
async fn connect(device: SocketAddr) -> Result<(TlsStream<TcpStream>, IpAddr), SessionError> {
    let tcp = tokio::time::timeout(CONNECT_TIME, TcpStream::connect(device))
        .await
        .map_err(|_| SessionError::Unreachable)??;
    tcp.set_nodelay(true)?;
    let local = tcp.local_addr()?.ip();
    let connector = TlsConnector::from(tls::client_config()?);
    let name = ServerName::IpAddress(device.ip().into());
    let stream = tokio::time::timeout(CONNECT_TIME, connector.connect(name, tcp))
        .await
        .map_err(|_| SessionError::Unreachable)??;
    Ok((stream, local))
}

/// Publishes a video's stream and still on the relay, in place of the ones
/// before, and describes them for a LOAD. The device fetches both from this
/// computer, never from YouTube. `None` for a stream no Cast device plays.
fn publish_video(relay: &Relay, local: IpAddr, video: Video, served: &mut Option<Served>) -> Option<(MediaInfo, f64)> {
    if let Some(earlier) = served.take() {
        earlier.withdraw(relay);
    }
    let Relayed { entry, extension, content_type, hls_segments } = describe(&video.stream)?;
    let stream = relay.publish(entry, extension);
    let url = relay::url(local, relay.port(), &stream.path);
    let image = video.thumbnail.map(|thumbnail| relay.publish(Entry::Upstream(thumbnail), "jpg"));
    let image_url = image.as_ref().map(|image| relay::url(local, relay.port(), &image.path));
    *served = Some(Served { stream, image });
    let media = MediaInfo {
        url,
        content_type: content_type.to_owned(),
        stream_type: if video.stream.live { StreamType::Live } else { StreamType::Buffered },
        title: video.title,
        subtitle: video.channel,
        image: image_url,
        duration: video.duration.filter(|_| !video.stream.live),
        rate: video.rate,
        autoplay: !video.paused,
        hls_segments,
    };
    Some((media, video.start))
}

/// What the relay serves for a stream, and how the device is to read it.
#[derive(Debug)]
struct Relayed {
    entry: Entry,
    /// What the entry's path ends in, for players that go by names.
    extension: &'static str,
    content_type: &'static str,
    /// How the HLS segments are packed, audio then video, when the device
    /// has to be told.
    hls_segments: Option<(String, String)>,
}

/// How a stream is relayed. `None` for picture and sound in two single
/// files: a Cast device's media player plays one file, and has nothing that
/// would join two.
fn describe(stream: &Stream) -> Option<Relayed> {
    const HLS: &str = "application/x-mpegurl";
    let hls = |entry, hls_segments| Relayed { entry, extension: "m3u8", content_type: HLS, hls_segments };
    if !stream.variants.is_empty() {
        let master = crate::hls::master(&stream.variants, stream.audio.as_deref());
        // The device's HLS player assumes MPEG-TS unless told. YouTube's
        // H.264 variants are MPEG-TS, its VP9 and AV1 ones fragmented MP4,
        // and its sound renditions packed AAC with an ID3 time stamp.
        let h264 = stream.variants.iter().all(|variant| variant.attributes.contains("avc1"));
        let video = if h264 { "mpeg2_ts" } else { "fmp4" };
        let segments = stream.audio.is_some().then(|| ("aac".to_owned(), video.to_owned()));
        return Some(hls(Entry::Playlist(master), segments));
    }
    match (&stream.audio, is_hls(&stream.video)) {
        // Two playlists with nothing known of them: a master with the least
        // a variant has to say keeps the sound with the picture.
        (Some(audio), true) => {
            let video = Variant { attributes: String::new(), url: stream.video.clone() };
            Some(hls(Entry::Playlist(crate::hls::master(&[video], Some(audio))), None))
        }
        (Some(_), false) => None,
        (None, true) => Some(hls(Entry::Upstream(stream.video.clone()), None)),
        (None, false) => Some(Relayed {
            entry: Entry::Upstream(stream.video.clone()),
            extension: "mp4",
            content_type: "video/mp4",
            hls_segments: None,
        }),
    }
}

/// Whether an address is an HLS playlist, by the names YouTube and
/// Streamlink give them.
fn is_hls(address: &str) -> bool {
    let path = address.split('?').next().unwrap_or(address);
    path.contains("/api/manifest/hls_") || path.ends_with(".m3u8")
}

/// Hands the app the status, saying so when a video failed without the
/// device ever reaching the relay for it.
fn publish(shared: &Mutex<Status>, wake: &Arc<dyn Fn() + Send + Sync>, control: &Control, stream: Option<&Published>) {
    let mut status = control.status().clone();
    if matches!(status.phase, Phase::Failed(Failure::Refused(_))) && stream.is_some_and(|stream| stream.requests() == 0)
    {
        status.phase = Phase::Failed(Failure::Unreachable);
    }
    let changed = match shared.lock() {
        Ok(mut current) => {
            let changed = *current != status;
            *current = status;
            changed
        }
        Err(_) => false,
    };
    if changed {
        wake();
    }
}

async fn read_frames(
    mut reader: ReadHalf<TlsStream<TcpStream>>,
    frames: mpsc::Sender<Result<CastMessage, SessionError>>,
) {
    loop {
        let frame = read_frame(&mut reader).await;
        let failed = frame.is_err();
        if frames.send(frame).await.is_err() || failed {
            return;
        }
    }
}

async fn read_frame(reader: &mut ReadHalf<TlsStream<TcpStream>>) -> Result<CastMessage, SessionError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).await?;
    let mut body = vec![0u8; wire::body_length(header)?];
    reader.read_exact(&mut body).await?;
    Ok(CastMessage::from_body(&body)?)
}

async fn write(writer: &mut WriteHalf<TlsStream<TcpStream>>, messages: Vec<CastMessage>) -> Result<(), SessionError> {
    for message in messages {
        writer.write_all(&message.to_frame()?).await?;
    }
    writer.flush().await?;
    Ok(())
}

/// The reader task, stopped when the session's task ends.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream whose `video` was picked from a master playlist where it
    /// had `variant` for attributes, the one variant offered.
    fn stream(variant: Option<&str>, video: &str, audio: Option<&str>) -> Stream {
        let offered = variant.map(|attributes| Variant { attributes: attributes.to_owned(), url: video.to_owned() });
        Stream {
            video: video.to_owned(),
            audio: audio.map(str::to_owned),
            variants: offered.into_iter().collect(),
            live: false,
        }
    }

    #[test]
    fn a_ladder_of_h264_variants_is_offered_whole_in_mpeg_ts() {
        let variant = |attributes: &str, url: &str| Variant { attributes: attributes.to_owned(), url: url.to_owned() };
        let ladder = Stream {
            variants: vec![
                variant("BANDWIDTH=6321284,CODECS=\"avc1.64002A,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=60", "https://v.example/1080p60.m3u8"),
                variant("BANDWIDTH=4688074,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=30", "https://v.example/1080p30.m3u8"),
            ],
            ..stream(None, "https://v.example/1080p60.m3u8", Some("https://v.example/a.m3u8"))
        };

        let relayed = described(&ladder);

        let Entry::Playlist(master) = &relayed.entry else { panic!("relayed as one playlist: {relayed:?}") };
        assert!(master.contains("/1080p60.m3u8") && master.contains("/1080p30.m3u8"), "{master}");
        assert_eq!(relayed.hls_segments, Some(("aac".to_owned(), "mpeg2_ts".to_owned())));
    }

    #[test]
    fn a_picked_h264_variant_is_served_as_a_master_with_its_segment_formats() {
        let relayed = described(&stream(
            Some("BANDWIDTH=4420000,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080"),
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/v/index.m3u8",
            Some("https://manifest.googlevideo.com/api/manifest/hls_playlist/a/index.m3u8"),
        ));

        assert!(matches!(relayed.entry, Entry::Playlist(_)));
        assert_eq!((relayed.extension, relayed.content_type), ("m3u8", "application/x-mpegurl"));
        assert_eq!(relayed.hls_segments, Some(("aac".to_owned(), "mpeg2_ts".to_owned())));
    }

    #[test]
    fn a_vp9_variant_is_said_to_come_in_fragmented_mp4() {
        let relayed = described(&stream(
            Some("BANDWIDTH=9000000,CODECS=\"vp09.00.50.08,mp4a.40.2\",RESOLUTION=3840x2160"),
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/v/index.m3u8",
            Some("https://manifest.googlevideo.com/api/manifest/hls_playlist/a/index.m3u8"),
        ));

        assert_eq!(relayed.hls_segments, Some(("aac".to_owned(), "fmp4".to_owned())));
    }

    #[test]
    fn a_variant_with_its_own_sound_names_no_segment_formats() {
        let relayed = described(&stream(
            Some("BANDWIDTH=1000000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=1280x720"),
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/v/index.m3u8",
            None,
        ));

        assert_eq!(relayed.hls_segments, None);
    }

    #[test]
    fn a_streamlink_playlist_is_relayed_as_it_is() {
        let relayed =
            described(&stream(None, "https://manifest.googlevideo.com/api/manifest/hls_playlist/x/index.m3u8", None));

        assert!(matches!(relayed.entry, Entry::Upstream(_)));
        assert_eq!(relayed.content_type, "application/x-mpegurl");
    }

    #[test]
    fn a_direct_file_is_relayed_as_mp4() {
        let relayed = described(&stream(None, "https://rr1.googlevideo.com/videoplayback?itag=18&expire=1", None));

        assert_eq!((relayed.extension, relayed.content_type), ("mp4", "video/mp4"));
    }

    #[test]
    fn two_playlists_without_a_variant_keep_the_sound_in_a_master() {
        let relayed = described(&stream(
            None,
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/v/index.m3u8",
            Some("https://manifest.googlevideo.com/api/manifest/hls_playlist/a/index.m3u8"),
        ));

        let Entry::Playlist(master) = relayed.entry else { panic!("relayed as one playlist: {relayed:?}") };
        assert!(master.contains("TYPE=AUDIO") && master.contains("/a/index.m3u8"), "{master}");
    }

    #[test]
    fn picture_and_sound_in_two_single_files_cannot_be_cast() {
        let split = stream(
            None,
            "https://rr1.googlevideo.com/videoplayback?itag=137",
            Some("https://rr1.googlevideo.com/videoplayback?itag=140"),
        );

        assert!(describe(&split).is_none());
    }

    /// What a stream that can be cast is relayed as.
    fn described(stream: &Stream) -> Relayed {
        describe(stream).expect("a stream that can be cast")
    }
}
