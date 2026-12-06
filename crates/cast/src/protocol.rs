//! The JSON a sender and a Cast device exchange, namespace by namespace.
//!
//! Outgoing messages are written with `serde_json::json!`, field for field as
//! Google's media messages reference names them. Incoming ones are read into
//! the types below, which keep only what this crate acts on and let every
//! other field, and every message type it does not know, pass unread.

use serde::Deserialize;
use serde_json::{Value, json};

/// Opens and closes virtual connections, to the device or to an application.
pub const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
/// PING and PONG, so that both ends know the other is still there.
pub const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
/// The device itself: its applications and its volume.
pub const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
/// The media an application plays.
pub const MEDIA: &str = "urn:x-cast:com.google.cast.media";

/// The name this sender goes by on every virtual connection.
pub const SENDER_ID: &str = "sender-0";
/// The device's own end of the channel.
pub const RECEIVER_ID: &str = "receiver-0";

/// Google's Default Media Receiver: the media player every Cast device has,
/// which plays an address it is given.
pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";

pub fn connect() -> Value {
    json!({ "type": "CONNECT", "origin": {}, "userAgent": "UnlistD" })
}

pub fn close() -> Value {
    json!({ "type": "CLOSE" })
}

pub fn ping() -> Value {
    json!({ "type": "PING" })
}

pub fn pong() -> Value {
    json!({ "type": "PONG" })
}

pub fn get_status(request_id: u32) -> Value {
    json!({ "type": "GET_STATUS", "requestId": request_id })
}

pub fn launch(request_id: u32, app_id: &str) -> Value {
    json!({ "type": "LAUNCH", "requestId": request_id, "appId": app_id })
}

/// Ends an application, and with it the session it runs.
pub fn stop_app(request_id: u32, session_id: &str) -> Value {
    json!({ "type": "STOP", "requestId": request_id, "sessionId": session_id })
}

/// The device's volume, from 0 to 1.
pub fn set_volume_level(request_id: u32, level: f64) -> Value {
    json!({ "type": "SET_VOLUME", "requestId": request_id, "volume": { "level": level.clamp(0.0, 1.0) } })
}

pub fn set_muted(request_id: u32, muted: bool) -> Value {
    json!({ "type": "SET_VOLUME", "requestId": request_id, "volume": { "muted": muted } })
}

/// How a device is to read the media it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamType {
    /// A video with an end, which can be sought anywhere.
    Buffered,
    /// A live stream.
    Live,
}

/// Everything a LOAD message says about the media.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    /// Where the device fetches the media.
    pub url: String,
    pub content_type: String,
    pub stream_type: StreamType,
    pub title: String,
    pub subtitle: String,
    pub image: Option<String>,
    /// The length, when it is known; the device finds it otherwise.
    pub duration: Option<f64>,
    /// The speed to play at, 1 being normal.
    pub rate: f64,
    /// Whether the device starts playing once it has loaded, or waits
    /// paused.
    pub autoplay: bool,
    /// For HLS whose sound comes apart from the picture: how the audio
    /// segments are packed (`aac`, `ts`, `fmp4` …) and how the video ones
    /// are (`mpeg2_ts`, `fmp4`).
    pub hls_segments: Option<(String, String)>,
}

pub fn load(request_id: u32, media: &MediaInfo, start: f64) -> Value {
    let mut metadata = json!({
        // GENERIC: a title, a subtitle and images, for a video of any kind.
        "metadataType": 0,
        "title": media.title,
        "subtitle": media.subtitle,
    });
    if let Some(image) = &media.image {
        metadata["images"] = json!([{ "url": image }]);
    }
    let mut info = json!({
        "contentId": media.url,
        "contentUrl": media.url,
        "contentType": media.content_type,
        "streamType": match media.stream_type {
            StreamType::Buffered => "BUFFERED",
            StreamType::Live => "LIVE",
        },
        "metadata": metadata,
    });
    match (media.stream_type, media.duration) {
        // Google's guide for live streams: a length of -1.
        (StreamType::Live, _) => info["duration"] = json!(-1),
        (StreamType::Buffered, Some(duration)) if duration > 0.0 => info["duration"] = json!(duration),
        (StreamType::Buffered, _) => {}
    }
    if let Some((audio, video)) = &media.hls_segments {
        info["hlsSegmentFormat"] = json!(audio);
        info["hlsVideoSegmentFormat"] = json!(video);
    }
    let mut message = json!({
        "type": "LOAD",
        "requestId": request_id,
        "media": info,
        "autoplay": media.autoplay,
    });
    if media.stream_type == StreamType::Buffered && start > 0.0 {
        message["currentTime"] = json!(start);
    }
    if (media.rate - 1.0).abs() > f64::EPSILON {
        message["playbackRate"] = json!(media.rate);
    }
    message
}

/// PLAY, PAUSE, STOP and GET_STATUS of the media namespace, which name the
/// media session they are for.
pub fn media_command(kind: &str, request_id: u32, media_session_id: i64) -> Value {
    json!({ "type": kind, "requestId": request_id, "mediaSessionId": media_session_id })
}

pub fn seek(request_id: u32, media_session_id: i64, seconds: f64) -> Value {
    json!({
        "type": "SEEK",
        "requestId": request_id,
        "mediaSessionId": media_session_id,
        "currentTime": seconds.max(0.0),
    })
}

pub fn set_playback_rate(request_id: u32, media_session_id: i64, rate: f64) -> Value {
    json!({
        "type": "SET_PLAYBACK_RATE",
        "requestId": request_id,
        "mediaSessionId": media_session_id,
        "playbackRate": rate,
    })
}

/// A message from the device, by its `type`.
///
/// `request_id` is the `requestId` of the request a message answers. The
/// device puts 0 on what it reports by itself, which it does for every
/// media session, a replaced one included.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum Incoming {
    #[serde(rename = "PING")]
    Ping,
    #[serde(rename = "PONG")]
    Pong,
    /// The other end closed the virtual connection the message came on.
    #[serde(rename = "CLOSE")]
    Close,
    #[serde(rename = "RECEIVER_STATUS")]
    ReceiverStatus { status: ReceiverStatus },
    #[serde(rename = "LAUNCH_ERROR")]
    LaunchError {
        #[serde(default)]
        reason: Option<String>,
    },
    #[serde(rename = "MEDIA_STATUS")]
    MediaStatus {
        #[serde(default, rename = "requestId")]
        request_id: Option<i64>,
        #[serde(default)]
        status: Vec<MediaStatus>,
    },
    #[serde(rename = "LOAD_FAILED")]
    LoadFailed {
        #[serde(default, rename = "requestId")]
        request_id: Option<i64>,
        #[serde(default, rename = "detailedErrorCode")]
        detailed_error_code: Option<i64>,
    },
    /// A load another load replaced before it was done.
    #[serde(rename = "LOAD_CANCELLED")]
    LoadCancelled {
        #[serde(default, rename = "requestId")]
        request_id: Option<i64>,
    },
    #[serde(rename = "INVALID_PLAYER_STATE")]
    InvalidPlayerState,
    #[serde(rename = "INVALID_REQUEST")]
    InvalidRequest {
        #[serde(default, rename = "requestId")]
        request_id: Option<i64>,
        #[serde(default)]
        reason: Option<String>,
    },
    #[serde(rename = "ERROR")]
    Error {
        #[serde(default, rename = "requestId")]
        request_id: Option<i64>,
        #[serde(default, rename = "detailedErrorCode")]
        detailed_error_code: Option<i64>,
        #[serde(default)]
        reason: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct ReceiverStatus {
    #[serde(default)]
    pub applications: Vec<Application>,
    #[serde(default)]
    pub volume: Option<Volume>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Application {
    pub app_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub transport_id: String,
}

/// A volume as the device reports it. A device with a fixed output reports
/// no level that can be changed; its `controlType` says `fixed`.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Volume {
    #[serde(default)]
    pub level: Option<f64>,
    #[serde(default)]
    pub muted: Option<bool>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaStatus {
    pub media_session_id: i64,
    /// Absent from a status that only says what else changed.
    #[serde(default)]
    pub player_state: Option<PlayerState>,
    #[serde(default)]
    pub idle_reason: Option<IdleReason>,
    #[serde(default)]
    pub current_time: Option<f64>,
    #[serde(default)]
    pub playback_rate: Option<f64>,
    /// Sent with the first status of a load and when it changes; absent from
    /// most others.
    #[serde(default)]
    pub media: Option<MediaDescription>,
    /// While a load is under way the player state says IDLE and this says
    /// LOADING.
    #[serde(default)]
    pub extended_status: Option<ExtendedStatus>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExtendedStatus {
    #[serde(default)]
    pub player_state: Option<PlayerState>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct MediaDescription {
    #[serde(default)]
    pub duration: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlayerState {
    Idle,
    Buffering,
    Loading,
    Playing,
    Paused,
    #[serde(other)]
    Unknown,
}

/// Why the player went idle.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IdleReason {
    /// Another sender, or the device's remote, stopped it.
    Cancelled,
    /// Another load replaced it.
    Interrupted,
    /// It played to its end.
    Finished,
    /// It could not be played.
    Error,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media() -> MediaInfo {
        MediaInfo {
            url: "http://192.168.1.20:41000/t/index.m3u8".to_owned(),
            content_type: "application/x-mpegurl".to_owned(),
            stream_type: StreamType::Buffered,
            title: "Me at the zoo".to_owned(),
            subtitle: "jawed".to_owned(),
            image: Some("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg".to_owned()),
            duration: Some(19.0),
            rate: 1.0,
            autoplay: true,
            hls_segments: Some(("aac".to_owned(), "mpeg2_ts".to_owned())),
        }
    }

    #[test]
    fn a_load_names_the_media_and_where_to_start() {
        let message = load(7, &media(), 12.5);

        assert_eq!(
            message,
            json!({
                "type": "LOAD",
                "requestId": 7,
                "autoplay": true,
                "currentTime": 12.5,
                "media": {
                    "contentId": "http://192.168.1.20:41000/t/index.m3u8",
                    "contentUrl": "http://192.168.1.20:41000/t/index.m3u8",
                    "contentType": "application/x-mpegurl",
                    "streamType": "BUFFERED",
                    "duration": 19.0,
                    "hlsSegmentFormat": "aac",
                    "hlsVideoSegmentFormat": "mpeg2_ts",
                    "metadata": {
                        "metadataType": 0,
                        "title": "Me at the zoo",
                        "subtitle": "jawed",
                        "images": [{ "url": "https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg" }],
                    },
                },
            })
        );
    }

    #[test]
    fn a_live_load_has_no_length() {
        let live = MediaInfo { stream_type: StreamType::Live, ..media() };

        let message = load(1, &live, 0.0);

        assert_eq!(message["media"]["duration"], json!(-1));
    }

    #[test]
    fn a_load_at_another_speed_says_so() {
        let faster = MediaInfo { rate: 1.5, ..media() };

        let message = load(1, &faster, 0.0);

        assert_eq!(message["playbackRate"], json!(1.5));
    }

    #[test]
    fn a_load_asked_for_paused_waits_for_play() {
        let paused = MediaInfo { autoplay: false, ..media() };

        let message = load(1, &paused, 0.0);

        assert_eq!(message["autoplay"], json!(false));
    }

    #[test]
    fn a_status_without_a_player_state_leaves_it_unsaid() {
        let status: MediaStatus = serde_json::from_str(r#"{"mediaSessionId":2,"currentTime":8.5}"#).unwrap();

        assert_eq!(status.player_state, None);
    }

    #[test]
    fn a_live_load_starts_at_the_live_edge() {
        let live = MediaInfo { stream_type: StreamType::Live, ..media() };

        let message = load(1, &live, 30.0);

        assert_eq!(message.get("currentTime"), None);
    }

    #[test]
    fn the_volume_level_stays_between_zero_and_one() {
        assert_eq!(set_volume_level(3, 1.4)["volume"]["level"], json!(1.0));
    }

    #[test]
    fn a_receiver_status_lists_the_running_application() {
        let text = r#"{"requestId":1,"status":{"applications":[{"appId":"CC1AD845","appType":"WEB","displayName":"Default Media Receiver","iconUrl":"","isIdleScreen":false,"launchedFromCloud":false,"namespaces":[{"name":"urn:x-cast:com.google.cast.media"}],"sessionId":"7E2FF513-CDF6-9A91-2B28-3E3DE7BAC174","statusText":"Default Media Receiver","transportId":"web-5","universalAppId":"CC1AD845"}],"userEq":{},"volume":{"controlType":"attenuation","level":0.35,"muted":false,"stepInterval":0.05}},"type":"RECEIVER_STATUS"}"#;

        let incoming: Incoming = serde_json::from_str(text).unwrap();

        assert_eq!(
            incoming,
            Incoming::ReceiverStatus {
                status: ReceiverStatus {
                    applications: vec![Application {
                        app_id: "CC1AD845".to_owned(),
                        display_name: "Default Media Receiver".to_owned(),
                        session_id: "7E2FF513-CDF6-9A91-2B28-3E3DE7BAC174".to_owned(),
                        transport_id: "web-5".to_owned(),
                    }],
                    volume: Some(Volume { level: Some(0.35), muted: Some(false) }),
                },
            }
        );
    }

    #[test]
    fn a_media_status_reads_its_state_position_and_length() {
        let text = r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playbackRate":1,"playerState":"PLAYING","currentTime":4.2,"supportedMediaCommands":274447,"volume":{"level":1,"muted":false},"media":{"contentId":"x","streamType":"BUFFERED","contentType":"application/x-mpegurl","duration":19.06},"currentItemId":1,"repeatMode":"REPEAT_OFF"}],"requestId":0}"#;

        let incoming: Incoming = serde_json::from_str(text).unwrap();

        assert_eq!(
            incoming,
            Incoming::MediaStatus {
                request_id: Some(0),
                status: vec![MediaStatus {
                    media_session_id: 1,
                    player_state: Some(PlayerState::Playing),
                    idle_reason: None,
                    current_time: Some(4.2),
                    playback_rate: Some(1.0),
                    media: Some(MediaDescription { duration: Some(19.06) }),
                    extended_status: None,
                }],
            }
        );
    }

    #[test]
    fn an_idle_status_says_why() {
        let text = r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playerState":"IDLE","idleReason":"FINISHED"}]}"#;

        let Ok(Incoming::MediaStatus { status, .. }) = serde_json::from_str::<Incoming>(text) else {
            panic!("not a media status: {text}");
        };

        assert_eq!(status[0].idle_reason, Some(IdleReason::Finished));
    }

    #[test]
    fn a_message_type_this_crate_does_not_know_is_other() {
        let incoming: Incoming = serde_json::from_str(r#"{"type":"QUEUE_CHANGE","itemIds":[1]}"#).unwrap();

        assert_eq!(incoming, Incoming::Other);
    }

    #[test]
    fn a_player_state_this_crate_does_not_know_is_unknown() {
        let status: MediaStatus = serde_json::from_str(r#"{"mediaSessionId":2,"playerState":"SKIPPING"}"#).unwrap();

        assert_eq!(status.player_state, Some(PlayerState::Unknown));
    }
}
