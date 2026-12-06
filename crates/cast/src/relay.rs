//! The relay: a small HTTP server on this computer that a cast device fetches
//! the video from.
//!
//! A device cannot be handed YouTube's addresses directly. They only answer
//! the address that asked for them, and they allow scripts from
//! `www.youtube.com` alone (CORS), so the device's media player, a web page
//! of Google's own, is refused the playlists and the segments both. The relay
//! asks YouTube for each of them as this computer, and hands them on with
//! the permission the player needs.
//!
//! Every stream is published under a random token, and a token serves only
//! the addresses that appeared in what it relayed, over HTTPS: the relay is
//! not a proxy anyone on the network can point anywhere.

use crate::hls;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// The longest request head the relay reads. A cast device's are a few
/// hundred bytes.
const MAX_HEAD: usize = 16 * 1024;
/// The largest playlist the relay rewrites. A long live stream's runs to a
/// few hundred kilobytes.
const MAX_PLAYLIST: usize = 8 * 1024 * 1024;
/// How many segment addresses of live playlists a stream remembers. A live
/// stream adds a few every segment; the oldest go first, long after the
/// device has played them. A finished playlist's addresses are all kept:
/// `MAX_PLAYLIST` already bounds them.
const MAX_LIVE_ADDRESSES: usize = 8192;
/// How long a device has to send its request, and YouTube to start an answer.
const REQUEST_TIME: Duration = Duration::from_secs(10);
const UPSTREAM_TIME: Duration = Duration::from_secs(20);
/// How long a running answer may stall before the relay gives up on it.
const CHUNK_TIME: Duration = Duration::from_secs(30);

/// What a published stream starts from.
#[derive(Clone, Debug)]
pub enum Entry {
    /// A playlist this app wrote, with absolute addresses in it.
    Playlist(String),
    /// An address whose answer is handed on: rewritten when it is a playlist,
    /// as it is when it is media.
    Upstream(String),
}

/// The relay, while it runs. Dropping it stops it.
pub struct Relay {
    port: u16,
    shared: Arc<Shared>,
    accept: JoinHandle<()>,
}

struct Shared {
    client: reqwest::Client,
    streams: Mutex<HashMap<String, Stream>>,
    /// Tests relay plain HTTP from a server on this computer; the app never
    /// does.
    plain_upstream: bool,
}

/// One published stream: what it starts from, and every address its
/// playlists named, numbered in the order they were first seen.
struct Stream {
    entry: Entry,
    addresses: HashMap<u64, String>,
    numbers: HashMap<String, u64>,
    next: u64,
    /// The numbers of the segments live playlists named, oldest first: the
    /// only addresses ever forgotten.
    live: VecDeque<u64>,
    /// How many requests the device made for this stream.
    requests: Arc<AtomicU64>,
}

impl Stream {
    fn new(entry: Entry) -> Self {
        Self {
            entry,
            addresses: HashMap::new(),
            numbers: HashMap::new(),
            next: 0,
            live: VecDeque::new(),
            requests: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The number the relay serves `address` under, given one when it is
    /// new. `live` says it is a segment of a live playlist, which may be
    /// forgotten once it is long past.
    fn number(&mut self, address: String, live: bool) -> u64 {
        if let Some(number) = self.numbers.get(&address) {
            return *number;
        }
        let number = self.next;
        self.next += 1;
        self.numbers.insert(address.clone(), number);
        self.addresses.insert(number, address);
        if live {
            self.live.push_back(number);
        }
        if self.live.len() > MAX_LIVE_ADDRESSES
            && let Some(oldest) = self.live.pop_front().and_then(|oldest| self.addresses.remove(&oldest))
        {
            self.numbers.remove(&oldest);
        }
        number
    }

    fn address(&self, number: u64) -> Option<&str> {
        self.addresses.get(&number).map(String::as_str)
    }
}

/// A stream the relay serves: where a device asks for it, and how many
/// requests it has made so far.
#[derive(Clone, Debug)]
pub struct Published {
    pub token: String,
    /// The path to the entry, from the root of the relay.
    pub path: String,
    requests: Arc<AtomicU64>,
}

impl Published {
    /// How many requests the device made for this stream. None at all after
    /// a failed load means the device could not reach this computer.
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }
}

impl Relay {
    /// Starts the relay on every network interface, at a port the system
    /// picks, serving on `runtime`.
    pub fn start(runtime: &tokio::runtime::Handle, user_agent: &str) -> io::Result<Self> {
        Self::start_with(runtime, user_agent, false)
    }

    fn start_with(runtime: &tokio::runtime::Handle, user_agent: &str, plain_upstream: bool) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        // No compression is asked for, whatever features the app turns on
        // for its own client: what YouTube sends is handed on byte for byte,
        // with its own length. HTTPS only, redirects included.
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(UPSTREAM_TIME)
            .https_only(!plain_upstream)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()
            .map_err(io::Error::other)?;
        let shared = Arc::new(Shared {
            client,
            streams: Mutex::new(HashMap::new()),
            plain_upstream,
        });
        let accept = runtime.spawn(accept_loop(listener, shared.clone()));
        Ok(Self { port, shared, accept })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Serves `entry` under a new token until it is withdrawn. `extension`
    /// ends the entry's path, as `m3u8` for a playlist, so that a player that
    /// goes by names reads it as what it is.
    pub fn publish(&self, entry: Entry, extension: &str) -> Published {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let stream = Stream::new(entry);
        let requests = stream.requests.clone();
        if let Ok(mut streams) = self.shared.streams.lock() {
            streams.insert(token.clone(), stream);
        }
        let path = format!("/{token}/index.{extension}");
        Published { token, path, requests }
    }

    /// Stops serving a stream. Requests for it are answered 404 from now on.
    pub fn withdraw(&self, token: &str) {
        if let Ok(mut streams) = self.shared.streams.lock() {
            streams.remove(token);
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

async fn accept_loop(listener: std::net::TcpListener, shared: Arc<Shared>) {
    let listener = match TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("[cast] relay could not listen: {err}");
            return;
        }
    };
    loop {
        match listener.accept().await {
            Ok((socket, _)) => {
                tokio::spawn(serve(socket, shared.clone()));
            }
            // A connection the system dropped before it was taken, or no
            // sockets left; the pause keeps the latter from spinning.
            Err(err) => {
                eprintln!("[cast] relay could not take a connection: {err}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Method {
    Get,
    Head,
    Options,
    Other,
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    method: Method,
    path: String,
    range: Option<String>,
}

/// A request head, when it is complete and readable.
fn parse_request(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = match first.next()? {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        _ => Method::Other,
    };
    let path = first.next()?.to_owned();
    let range = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("range"))
        .map(|(_, value)| value.trim().to_owned());
    Some(Request { method, path, range })
}

/// The token and the resource a path names: `None` for the entry, else the
/// number of an address.
fn route(path: &str) -> Option<(&str, Option<u64>)> {
    let path = path.split(['?', '#']).next()?;
    let (token, name) = path.strip_prefix('/')?.split_once('/')?;
    let stem = name.split('.').next()?;
    if stem == "index" {
        return Some((token, None));
    }
    stem.parse().ok().map(|number| (token, Some(number)))
}

async fn serve(mut socket: TcpStream, shared: Arc<Shared>) {
    let Ok(Some(request)) = tokio::time::timeout(REQUEST_TIME, read_request(&mut socket)).await else {
        return;
    };
    let result = match request.method {
        Method::Options => write_head(&mut socket, 204, "No Content", &preflight_headers()).await,
        Method::Get | Method::Head => answer(&mut socket, &shared, &request).await,
        Method::Other => write_head(&mut socket, 405, "Method Not Allowed", &[]).await,
    };
    // A device that closes a connection it no longer needs, after a seek
    // for one, is not a fault.
    let _ = result;
    let _ = socket.shutdown().await;
}

async fn read_request(socket: &mut TcpStream) -> Option<Request> {
    let mut head = Vec::with_capacity(1024);
    let mut buffer = [0u8; 2048];
    loop {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        head.extend_from_slice(&buffer[..read]);
        if let Some(end) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            return parse_request(std::str::from_utf8(&head[..end]).ok()?);
        }
        if head.len() > MAX_HEAD {
            return None;
        }
    }
}

/// What the relay serves for a request: the stream's entry or one of its
/// addresses, as found in the stream's table.
enum Target {
    Written(String),
    Upstream(String),
}

async fn answer(socket: &mut TcpStream, shared: &Shared, request: &Request) -> io::Result<()> {
    let Some((token, number)) = route(&request.path) else {
        return write_head(socket, 404, "Not Found", &[]).await;
    };
    // The table is read and let go before anything is awaited.
    let target = shared.streams.lock().ok().and_then(|streams| {
        let stream = streams.get(token)?;
        stream.requests.fetch_add(1, Ordering::Relaxed);
        match (number, &stream.entry) {
            (None, Entry::Playlist(text)) => Some(Target::Written(text.clone())),
            (None, Entry::Upstream(address)) => Some(Target::Upstream(address.clone())),
            (Some(number), _) => stream.address(number).map(|address| Target::Upstream(address.to_owned())),
        }
    });
    let head_only = request.method == Method::Head;
    match target {
        None => write_head(socket, 404, "Not Found", &[]).await,
        Some(Target::Written(text)) => {
            let playlist = relay_playlist(shared, token, &text, "");
            write_playlist(socket, &playlist, head_only).await
        }
        Some(Target::Upstream(address)) => {
            if !address.starts_with("https://") && !shared.plain_upstream {
                return write_head(socket, 403, "Forbidden", &[]).await;
            }
            pass_on(socket, shared, token, &address, request.range.as_deref(), head_only).await
        }
    }
}

/// A playlist with its addresses numbered in the token's table.
fn relay_playlist(shared: &Shared, token: &str, playlist: &str, base: &str) -> String {
    let Ok(mut streams) = shared.streams.lock() else {
        return String::new();
    };
    let Some(stream) = streams.get_mut(token) else {
        return String::new();
    };
    // Segments of a playlist that is still growing; a master playlist's
    // addresses, the media playlists, are asked for again and again.
    let live = playlist.contains("#EXTINF") && !playlist.contains("#EXT-X-ENDLIST");
    hls::rewrite(playlist, base, |address| {
        let extension = extension(&address).to_owned();
        let number = stream.number(address, live);
        format!("/{token}/{number}{extension}")
    })
}

/// The dot and extension that end an address's path, if it has one.
fn extension(address: &str) -> &str {
    let path = address.split(['?', '#']).next().unwrap_or(address);
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if name.len() - dot <= 6 => &name[dot..],
        _ => "",
    }
}

/// Fetches an address as this computer and hands the answer to the device:
/// a playlist rewritten, anything else as it arrives.
async fn pass_on(
    socket: &mut TcpStream,
    shared: &Shared,
    token: &str,
    address: &str,
    range: Option<&str>,
    head_only: bool,
) -> io::Result<()> {
    let mut upstream = shared.client.get(address);
    if let Some(range) = range {
        upstream = upstream.header(reqwest::header::RANGE, range);
    }
    let mut response = match tokio::time::timeout(UPSTREAM_TIME, upstream.send()).await {
        Ok(Ok(response)) => response,
        _ => return write_head(socket, 502, "Bad Gateway", &[]).await,
    };
    let status = response.status();
    let header = |name: reqwest::header::HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let content_type = header(reqwest::header::CONTENT_TYPE);
    let says_playlist = content_type.as_deref().is_some_and(|kind| kind.to_ascii_lowercase().contains("mpegurl"))
        || extension(address) == ".m3u8";
    if status.is_success() && says_playlist {
        let base = response.url().to_string();
        let body = match read_whole(&mut response).await {
            Some(body) if hls::is_playlist(&body) => body,
            _ => return write_head(socket, 502, "Bad Gateway", &[]).await,
        };
        let text = String::from_utf8_lossy(&body);
        let playlist = relay_playlist(shared, token, &text, &base);
        return write_playlist(socket, &playlist, head_only).await;
    }

    let mut headers = vec![(
        "Content-Type",
        content_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
    )];
    for name in [
        reqwest::header::CONTENT_LENGTH,
        reqwest::header::CONTENT_RANGE,
        reqwest::header::ACCEPT_RANGES,
    ] {
        if let Some(value) = header(name.clone()) {
            headers.push((header_name(&name), value));
        }
    }
    let reason = status.canonical_reason().unwrap_or("");
    write_head(socket, status.as_u16(), reason, &headers).await?;
    if head_only {
        return Ok(());
    }
    loop {
        match tokio::time::timeout(CHUNK_TIME, response.chunk()).await {
            Ok(Ok(Some(chunk))) => socket.write_all(&chunk).await?,
            Ok(Ok(None)) => return Ok(()),
            _ => return Err(io::Error::new(io::ErrorKind::TimedOut, "upstream stalled")),
        }
    }
}

fn header_name(name: &reqwest::header::HeaderName) -> &'static str {
    match name.as_str() {
        "content-length" => "Content-Length",
        "content-range" => "Content-Range",
        _ => "Accept-Ranges",
    }
}

/// A playlist's whole body, or nothing when it broke off: a cut playlist
/// loses its end, and with it the tag that says the video is not live.
async fn read_whole(response: &mut reqwest::Response) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        match tokio::time::timeout(CHUNK_TIME, response.chunk()).await {
            Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
            Ok(Ok(None)) => return Some(body),
            _ => return None,
        }
        if body.len() > MAX_PLAYLIST {
            return None;
        }
    }
}

async fn write_playlist(socket: &mut TcpStream, playlist: &str, head_only: bool) -> io::Result<()> {
    let headers = [
        ("Content-Type", "application/vnd.apple.mpegurl".to_owned()),
        ("Content-Length", playlist.len().to_string()),
    ];
    write_head(socket, 200, "OK", &headers).await?;
    if !head_only {
        socket.write_all(playlist.as_bytes()).await?;
    }
    Ok(())
}

fn preflight_headers() -> [(&'static str, String); 3] {
    [
        ("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS".to_owned()),
        ("Access-Control-Allow-Headers", "*".to_owned()),
        ("Access-Control-Max-Age", "600".to_owned()),
    ]
}

/// Writes a status line and headers. Every answer lets any page read it,
/// and closes the connection when it is done.
async fn write_head(
    socket: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, String)],
) -> io::Result<()> {
    socket.write_all(head(status, reason, headers).as_bytes()).await
}

fn head(status: u16, reason: &str, headers: &[(&str, String)]) -> String {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-length")) && status >= 300 {
        head.push_str("Content-Length: 0\r\n");
    }
    head.push_str("Access-Control-Allow-Origin: *\r\n");
    head.push_str("Access-Control-Expose-Headers: Content-Length, Content-Range, Content-Type\r\n");
    head.push_str("Cache-Control: no-store\r\n");
    head.push_str("Connection: close\r\n\r\n");
    head
}

/// The address of the relay as a device sees it, when this computer reaches
/// that device from `local`.
pub fn url(local: std::net::IpAddr, port: u16, path: &str) -> String {
    format!("http://{}{path}", SocketAddr::new(local, port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn a_get_with_a_range_is_read_whole() {
        let request = parse_request("GET /t/3.ts HTTP/1.1\r\nHost: x\r\nrange: bytes=0-99");

        assert_eq!(
            request,
            Some(Request { method: Method::Get, path: "/t/3.ts".to_owned(), range: Some("bytes=0-99".to_owned()) })
        );
    }

    #[test]
    fn a_preflight_is_told_apart() {
        let request = parse_request("OPTIONS /t/index.m3u8 HTTP/1.1\r\nOrigin: https://www.gstatic.com");

        assert_eq!(request.map(|request| request.method), Some(Method::Options));
    }

    #[test]
    fn an_empty_head_is_no_request() {
        assert_eq!(parse_request(""), None);
    }

    #[test]
    fn the_entry_has_no_number() {
        assert_eq!(route("/abc/index.m3u8"), Some(("abc", None)));
    }

    #[test]
    fn an_address_is_found_by_its_number() {
        assert_eq!(route("/abc/12.ts?x=1"), Some(("abc", Some(12))));
    }

    #[test]
    fn a_path_without_a_token_goes_nowhere() {
        assert_eq!(route("/index.m3u8"), None);
    }

    #[test]
    fn a_name_that_is_not_a_number_goes_nowhere() {
        assert_eq!(route("/abc/passwd"), None);
    }

    #[test]
    fn an_address_seen_twice_keeps_its_number() {
        let mut stream = Stream::new(Entry::Playlist(String::new()));
        let first = stream.number("https://a.example/1".to_owned(), true);

        let again = stream.number("https://a.example/1".to_owned(), true);

        assert_eq!(again, first);
    }

    #[test]
    fn the_oldest_live_segment_is_forgotten_past_the_limit() {
        let mut stream = Stream::new(Entry::Playlist(String::new()));
        for index in 0..=MAX_LIVE_ADDRESSES {
            stream.number(format!("https://a.example/{index}"), true);
        }

        assert_eq!(stream.address(0), None);
    }

    #[test]
    fn a_newer_live_segment_survives_the_limit() {
        let mut stream = Stream::new(Entry::Playlist(String::new()));
        for index in 0..=MAX_LIVE_ADDRESSES {
            stream.number(format!("https://a.example/{index}"), true);
        }

        assert_eq!(
            stream.address(MAX_LIVE_ADDRESSES as u64),
            Some(format!("https://a.example/{MAX_LIVE_ADDRESSES}").as_str())
        );
    }

    #[test]
    fn a_playlist_address_outlives_any_number_of_live_segments() {
        let mut stream = Stream::new(Entry::Playlist(String::new()));
        let playlist = stream.number("https://a.example/live.m3u8".to_owned(), false);
        for index in 0..=MAX_LIVE_ADDRESSES {
            stream.number(format!("https://a.example/{index}.ts"), true);
        }

        assert_eq!(stream.address(playlist), Some("https://a.example/live.m3u8"));
    }

    #[test]
    fn every_segment_of_a_long_finished_video_is_kept() {
        let shared = Shared {
            client: reqwest::Client::new(),
            streams: Mutex::new(HashMap::from([("t".to_owned(), Stream::new(Entry::Playlist(String::new())))])),
            plain_upstream: true,
        };
        let mut playlist = String::from("#EXTM3U\n");
        for index in 0..=MAX_LIVE_ADDRESSES {
            playlist.push_str(&format!("#EXTINF:5,\nhttps://a.example/{index}.ts\n"));
        }
        playlist.push_str("#EXT-X-ENDLIST\n");

        relay_playlist(&shared, "t", &playlist, "");

        let streams = shared.streams.lock().unwrap();
        assert_eq!(streams["t"].address(0), Some("https://a.example/0.ts"));
    }

    #[test]
    fn an_answer_lets_any_page_read_it_and_closes() {
        let head = head(200, "OK", &[("Content-Type", "video/mp2t".to_owned())]);

        assert_eq!(
            head,
            "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nAccess-Control-Allow-Origin: *\r\n\
             Access-Control-Expose-Headers: Content-Length, Content-Range, Content-Type\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn the_extension_of_a_youtube_segment_is_kept() {
        assert_eq!(extension("https://rr4.googlevideo.com/videoplayback/id/8c/itag/229/file/seg.ts"), ".ts");
    }

    #[test]
    fn an_address_without_an_extension_gets_none() {
        assert_eq!(extension("https://rr4.googlevideo.com/videoplayback?itag=18&x=a.b"), "");
    }

    #[test]
    fn the_url_names_the_interface_that_reaches_the_device() {
        let url = url(IpAddr::from([192, 168, 1, 20]), 41000, "/t/index.m3u8");

        assert_eq!(url, "http://192.168.1.20:41000/t/index.m3u8");
    }

    /// A server on this computer that answers every request with `body`.
    async fn upstream(body: &'static str, content_type: &'static str) -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        port
    }

    async fn fetch(port: u16, path: &str) -> String {
        ask(port, "GET", path).await
    }

    async fn ask(port: u16, method: &str, path: &str) -> String {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        socket
            .write_all(format!("{method} {path} HTTP/1.1\r\nHost: relay\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        socket.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn a_preflight_is_allowed_for_any_page() {
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();

        let answer = ask(relay.port(), "OPTIONS", "/any/index.m3u8").await;

        assert!(
            answer.starts_with("HTTP/1.1 204 ") && answer.contains("Access-Control-Allow-Origin: *\r\n"),
            "{answer}"
        );
    }

    #[tokio::test]
    async fn a_head_gets_the_length_without_the_playlist() {
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();
        let published = relay.publish(Entry::Playlist("#EXTM3U\n".to_owned()), "m3u8");

        let answer = ask(relay.port(), "HEAD", &published.path).await;

        assert!(answer.ends_with("Content-Length: 8\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Content-Length, Content-Range, Content-Type\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"), "{answer}");
    }

    #[tokio::test]
    async fn a_relayed_playlist_points_at_the_relay_and_its_segments_come_through() {
        let media = upstream("#EXTM3U\n#EXTINF:5,\nseg-1.ts\n#EXT-X-ENDLIST\n", "application/vnd.apple.mpegurl").await;
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();
        let published = relay.publish(Entry::Upstream(format!("http://127.0.0.1:{media}/v/index.m3u8")), "m3u8");

        let playlist = fetch(relay.port(), &published.path).await;

        assert!(
            playlist.ends_with(&format!("#EXTM3U\n#EXTINF:5,\n/{}/0.ts\n#EXT-X-ENDLIST\n", published.token)),
            "{playlist}"
        );
    }

    #[tokio::test]
    async fn a_relayed_segment_arrives_with_permission_for_the_player() {
        let media = upstream("#EXTM3U\n#EXTINF:5,\nseg-1.ts\n", "application/vnd.apple.mpegurl").await;
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();
        let published = relay.publish(Entry::Upstream(format!("http://127.0.0.1:{media}/v/index.m3u8")), "m3u8");
        fetch(relay.port(), &published.path).await;

        // The test server answers every address with the playlist; what
        // matters here is the way through and the headers.
        let segment = fetch(relay.port(), &format!("/{}/0.ts", published.token)).await;

        assert!(segment.contains("Access-Control-Allow-Origin: *\r\n"), "{segment}");
    }

    /// A server on this computer that serves one video as YouTube does: a
    /// playlist of one segment for the picture and one for the sound, and
    /// segments that answer a byte range with just those bytes.
    async fn video_server() -> u16 {
        const BYTES: &str = "0123456789";
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                let range = request.lines().find_map(|line| {
                    let (start, end) = line.to_ascii_lowercase().strip_prefix("range: bytes=")?.split_once('-').map(
                        |(start, end)| (start.trim().parse::<usize>(), end.trim().parse::<usize>()),
                    )?;
                    Some((start.ok()?, end.ok()?))
                });
                let playlist = |segment: &str| {
                    let body = format!("#EXTM3U\n#EXTINF:5,\n{segment}\n#EXT-X-ENDLIST\n");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let answer = match (path.as_str(), range) {
                    ("/v/index.m3u8", _) => playlist("seg.ts"),
                    ("/a/index.m3u8", _) => playlist("seg.aac"),
                    (_, Some((start, end))) => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp2t\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        BYTES.len(),
                        end - start + 1,
                        &BYTES[start..=end]
                    ),
                    (_, None) => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BYTES}",
                        BYTES.len()
                    ),
                };
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        port
    }

    async fn fetch_range(port: u16, path: &str, range: &str) -> String {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        socket
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: relay\r\nRange: {range}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        socket.read_to_string(&mut answer).await.unwrap();
        answer
    }

    /// The body of an answer, after its head.
    fn body(answer: &str) -> &str {
        answer.split_once("\r\n\r\n").map_or("", |(_, body)| body)
    }

    #[tokio::test]
    async fn a_device_gets_from_the_master_to_the_bytes_of_picture_and_sound() {
        let server = video_server().await;
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();
        let picture = hls::Variant {
            attributes: "BANDWIDTH=4688074,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080".to_owned(),
            url: format!("http://127.0.0.1:{server}/v/index.m3u8"),
        };
        let master = hls::master(&[picture], Some(&format!("http://127.0.0.1:{server}/a/index.m3u8")));
        let published = relay.publish(Entry::Playlist(master), "m3u8");
        let port = relay.port();

        let master = fetch(port, &published.path).await;
        let picture = body(&master).lines().find(|line| line.starts_with('/')).unwrap().to_owned();
        let sound = body(&master).split("URI=\"").nth(1).and_then(|rest| rest.split('"').next()).unwrap().to_owned();
        let picture = fetch(port, &picture).await;
        let sound = fetch(port, &sound).await;
        let segment = |playlist: &str| body(playlist).lines().find(|line| line.starts_with('/')).unwrap().to_owned();
        let picture = fetch(port, &segment(&picture)).await;
        let sound = fetch_range(port, &segment(&sound), "bytes=2-5").await;

        assert_eq!(body(&picture), "0123456789");
        assert!(
            sound.starts_with("HTTP/1.1 206 ") && sound.contains("Content-Range: bytes 2-5/10\r\n") && body(&sound) == "2345",
            "{sound}"
        );
    }

    #[tokio::test]
    async fn a_withdrawn_stream_is_not_found() {
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();
        let published = relay.publish(Entry::Playlist("#EXTM3U\n".to_owned()), "m3u8");
        relay.withdraw(&published.token);

        let answer = fetch(relay.port(), &published.path).await;

        assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");
    }

    #[tokio::test]
    async fn plain_http_upstream_is_refused_outside_tests() {
        let relay = Relay::start(&tokio::runtime::Handle::current(), "test").unwrap();
        let published = relay.publish(Entry::Upstream("http://127.0.0.1:9/x.ts".to_owned()), "ts");

        let answer = fetch(relay.port(), &published.path).await;

        assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
    }

    #[tokio::test]
    async fn every_request_for_a_stream_is_counted() {
        let relay = Relay::start_with(&tokio::runtime::Handle::current(), "test", true).unwrap();
        let published = relay.publish(Entry::Playlist("#EXTM3U\n".to_owned()), "m3u8");

        fetch(relay.port(), &published.path).await;

        assert_eq!(published.requests(), 1);
    }
}
