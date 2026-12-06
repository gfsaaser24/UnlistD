//! A session against a pretend Cast device on this computer: a TLS server
//! that speaks the protocol the way a Chromecast does, launches a media
//! player when asked, and fetches what it is told to play from the relay.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use unlistd_cast::control::{Ended, Failure, Phase, Status};
use unlistd_cast::hls::Variant;
use unlistd_cast::protocol::{CONNECTION, DEFAULT_MEDIA_RECEIVER, HEARTBEAT, MEDIA, RECEIVER};
use unlistd_cast::relay::Relay;
use unlistd_cast::session::{Command, Session, Stream, Video};
use unlistd_cast::wire::{self, CastMessage, Payload};

const CERT: &[u8] = include_bytes!("fixtures/device-cert.pem");
const KEY: &[u8] = include_bytes!("fixtures/device-key.pem");

/// What the pretend device does when it is told to load something.
#[derive(Clone, Copy)]
enum OnLoad {
    /// Fetches the address and reports playing.
    Play,
    /// Refuses without fetching anything, as a device that cannot reach
    /// this computer ends up doing.
    FailUnfetched,
}

/// Everything the pretend device was sent, and the playlist it fetched.
#[derive(Default)]
struct Seen {
    messages: Vec<(String, Value)>,
    fetched: Option<String>,
}

async fn device(on_load: OnLoad) -> (SocketAddr, Arc<Mutex<Seen>>) {
    let certs = vec![CertificateDer::from_pem_slice(CERT).unwrap()];
    let key = PrivateKeyDer::from_pem_slice(KEY).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let record = seen.clone();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut stream = acceptor.accept(socket).await.unwrap();
        loop {
            let mut header = [0u8; 4];
            if stream.read_exact(&mut header).await.is_err() {
                return;
            }
            let mut body = vec![0u8; wire::body_length(header).unwrap()];
            stream.read_exact(&mut body).await.unwrap();
            let message = CastMessage::from_body(&body).unwrap();
            let Payload::Text(text) = &message.payload else { continue };
            let value: Value = serde_json::from_str(text).unwrap();
            record.lock().unwrap().messages.push((message.namespace.clone(), value.clone()));
            for reply in answer(&message, &value, on_load, &record).await {
                stream.write_all(&reply.to_frame().unwrap()).await.unwrap();
            }
        }
    });
    (address, seen)
}

async fn answer(message: &CastMessage, value: &Value, on_load: OnLoad, seen: &Mutex<Seen>) -> Vec<CastMessage> {
    let from = |source: &str, namespace: &str, json: Value| {
        CastMessage::text(source, &message.source, namespace, json.to_string())
    };
    let running = json!({
        "type": "RECEIVER_STATUS",
        "requestId": value["requestId"],
        "status": {
            "applications": [{ "appId": DEFAULT_MEDIA_RECEIVER, "sessionId": "s-1", "transportId": "web-1" }],
            "volume": { "level": 0.3, "muted": false },
        },
    });
    match (message.namespace.as_str(), value["type"].as_str().unwrap_or_default()) {
        (HEARTBEAT, "PING") => vec![from("receiver-0", HEARTBEAT, json!({ "type": "PONG" }))],
        (RECEIVER, "GET_STATUS") => vec![from(
            "receiver-0",
            RECEIVER,
            json!({ "type": "RECEIVER_STATUS", "requestId": value["requestId"], "status": { "applications": [] } }),
        )],
        (RECEIVER, "LAUNCH") => vec![from("receiver-0", RECEIVER, running)],
        (RECEIVER, "SET_VOLUME") => {
            let mut status = running;
            status["status"]["volume"]["level"] = value["volume"]["level"].clone();
            vec![from("receiver-0", RECEIVER, status)]
        }
        (MEDIA, "LOAD") => match on_load {
            OnLoad::Play => {
                let url = value["media"]["contentId"].as_str().unwrap().to_owned();
                seen.lock().unwrap().fetched = Some(http_get(&url).await);
                let state = if value["autoplay"] == json!(false) { "PAUSED" } else { "PLAYING" };
                vec![from(
                    "web-1",
                    MEDIA,
                    json!({
                        "type": "MEDIA_STATUS",
                        "requestId": value["requestId"],
                        "status": [{
                            "mediaSessionId": 1,
                            "playerState": state,
                            "currentTime": value["currentTime"],
                            "playbackRate": 1,
                            "media": { "duration": 212.0 },
                        }],
                    }),
                )]
            }
            OnLoad::FailUnfetched => {
                vec![from("web-1", MEDIA, json!({ "type": "LOAD_FAILED", "requestId": value["requestId"] }))]
            }
        },
        (MEDIA, "PAUSE") => vec![from(
            "web-1",
            MEDIA,
            json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 1, "playerState": "PAUSED", "currentTime": 31.0 }] }),
        )],
        _ => Vec::new(),
    }
}

/// A plain GET, as the device's media player makes it.
async fn http_get(url: &str) -> String {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_at(rest.find('/').unwrap());
    let port = host.rsplit(':').next().unwrap();
    // The relay listens on every interface; the test reaches it here.
    let mut socket = TcpStream::connect(format!("127.0.0.1:{port}")).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: https://www.gstatic.com\r\n\r\n");
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).await.unwrap();
    answer
}

/// A video whose master playlist offers H.264 at 1080p60 and at 1080p30.
fn video() -> Video {
    let variant = |attributes: &str, name: &str| Variant {
        attributes: attributes.to_owned(),
        url: format!("https://manifest.googlevideo.com/api/manifest/hls_playlist/id/{name}/playlist/index.m3u8"),
    };
    let variants = vec![
        variant("BANDWIDTH=6321284,CODECS=\"avc1.64002A,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=60,AUDIO=\"234\"", "v60"),
        variant("BANDWIDTH=4688074,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=30,AUDIO=\"234\"", "v30"),
    ];
    Video {
        stream: Stream {
            video: variants[0].url.clone(),
            audio: Some("https://manifest.googlevideo.com/api/manifest/hls_playlist/id/a/playlist/index.m3u8".to_owned()),
            variants,
            live: false,
        },
        title: "A video".to_owned(),
        channel: "A channel".to_owned(),
        thumbnail: None,
        start: 30.0,
        duration: Some(212.0),
        rate: 1.0,
        paused: false,
    }
}

/// The session's phase once `done` holds for its status, or after ten
/// seconds. Windows takes about two to refuse a connection to a closed port.
async fn until(session: &Session, done: impl Fn(&Status) -> bool) -> Phase {
    for _ in 0..500 {
        let status = session.status();
        if done(&status) {
            return status.phase;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    session.status().phase
}

fn start(device: SocketAddr) -> (Session, Arc<Relay>) {
    let runtime = tokio::runtime::Handle::current();
    let relay = Arc::new(Relay::start(&runtime, "test").unwrap());
    (Session::start(&runtime, device, relay.clone(), || {}), relay)
}

#[tokio::test]
async fn a_loaded_video_plays_from_where_it_was() {
    let (address, _) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(video())));
    let phase = until(&session, |status| status.phase == Phase::Playing).await;

    assert_eq!(phase, Phase::Playing);
    assert!(session.status().position >= 30.0, "{:?}", session.status());
}

#[tokio::test]
async fn the_device_fetches_a_master_playlist_it_may_read_from_the_relay() {
    let (address, seen) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    let fetched = seen.lock().unwrap().fetched.clone().unwrap_or_default();
    assert!(fetched.starts_with("HTTP/1.1 200 OK\r\n"), "{fetched}");
    assert!(fetched.contains("Access-Control-Allow-Origin: *\r\n"), "{fetched}");
    assert!(fetched.contains("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\""), "{fetched}");
}

#[tokio::test]
async fn the_device_is_offered_every_variant_to_choose_from() {
    let (address, seen) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    let fetched = seen.lock().unwrap().fetched.clone().unwrap_or_default();
    assert!(fetched.contains("FRAME-RATE=60") && fetched.contains("FRAME-RATE=30"), "{fetched}");
}

#[tokio::test]
async fn a_video_loaded_paused_starts_paused_on_the_device() {
    let (address, seen) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(Video { paused: true, ..video() })));
    let phase = until(&session, |status| status.phase == Phase::Paused).await;

    assert_eq!(phase, Phase::Paused);
    let messages = &seen.lock().unwrap().messages;
    let load = messages.iter().find(|(_, value)| value["type"] == "LOAD").map(|(_, value)| value["autoplay"].clone());
    assert_eq!(load, Some(json!(false)));
}

#[tokio::test]
async fn the_load_tells_the_device_how_the_segments_are_packed() {
    let (address, seen) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    let messages = &seen.lock().unwrap().messages;
    let load = messages.iter().find(|(_, value)| value["type"] == "LOAD").map(|(_, value)| value.clone());
    let load = load.unwrap();
    assert_eq!(
        (&load["media"]["contentType"], &load["media"]["hlsSegmentFormat"], &load["media"]["hlsVideoSegmentFormat"]),
        (&json!("application/x-mpegurl"), &json!("aac"), &json!("mpeg2_ts"))
    );
}

#[tokio::test]
async fn a_pause_on_the_device_shows_where_it_stopped() {
    let (address, _) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);
    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    session.send(Command::Pause);
    let phase = until(&session, |status| status.position == 31.0).await;

    assert_eq!(phase, Phase::Paused);
}

#[tokio::test]
async fn the_device_volume_follows_what_the_app_sets() {
    let (address, _) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);
    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    session.send(Command::Volume(0.75));
    until(&session, |status| status.volume == Some(0.75)).await;

    assert_eq!(session.status().volume, Some(0.75));
}

#[tokio::test]
async fn a_load_the_device_never_fetched_says_it_could_not_reach_this_computer() {
    let (address, _) = device(OnLoad::FailUnfetched).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(video())));
    let phase = until(&session, |status| matches!(status.phase, Phase::Failed(_))).await;

    assert_eq!(phase, Phase::Failed(Failure::Unreachable));
}

#[tokio::test]
async fn stopping_closes_the_media_player_on_the_device() {
    let (address, seen) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);
    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    session.send(Command::End);
    let phase = until(&session, |status| matches!(status.phase, Phase::Ended(_))).await;

    assert_eq!(phase, Phase::Ended(Ended::Stopped));
    let stopped = seen
        .lock()
        .unwrap()
        .messages
        .iter()
        .any(|(namespace, value)| namespace == RECEIVER && value["type"] == "STOP" && value["sessionId"] == "s-1");
    assert!(stopped);
}

#[tokio::test]
async fn a_device_that_is_not_there_ends_the_cast_as_lost() {
    // A port nothing listens on: the connection is refused at once.
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap();
    let (session, _relay) = start(closed);

    let phase = until(&session, |status| matches!(status.phase, Phase::Ended(_))).await;

    assert_eq!(phase, Phase::Ended(Ended::Lost));
}

#[tokio::test]
async fn the_connection_is_opened_with_a_connect_to_the_device() {
    let (address, seen) = device(OnLoad::Play).await;
    let (session, _relay) = start(address);

    session.send(Command::Load(Box::new(video())));
    until(&session, |status| status.phase == Phase::Playing).await;

    let first = seen.lock().unwrap().messages.first().cloned();
    assert_eq!(first.map(|(namespace, value)| (namespace, value["type"].clone())), Some((CONNECTION.to_owned(), json!("CONNECT"))));
}
