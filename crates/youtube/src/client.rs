// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! The one way out to YouTube's internal API ("InnerTube").
//!
//! A call has three steps, each its own function so that each can be tested
//! without a server: [`build_request`], [`apply_response_headers`] and
//! [`parse_body`]. A request is anonymous unless it went through [`sign`],
//! the only place in the program that sets a cookie or an `Authorization`
//! header. `sign` refuses every address that is not on its short list, and no
//! other file may set either header.
//!
//! Two more things leave from here, anonymous like the rest: the `player`
//! call made as the visionOS app, which captions need, and plain page fetches
//! for what is not an InnerTube call.

use crate::parse::unix_now;
use crate::session::{ORIGIN, Session};
use reqwest::Method;
use reqwest::header::{HeaderMap, SET_COOKIE};
use reqwest::redirect::Policy;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;


/// The web client's version when this build was written. YouTube refuses
/// versions that are too old, so each launch asks for the current one once.
pub(crate) const CLIENT_VERSION: &str = "2.20261125.00.00";

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

/// What the visionOS app says it is: the same client the app's own
/// `src/stream.rs` asks for streams as.
const VISION_CLIENT_VERSION: &str = "1.02";
const VISION_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

/// How long to wait before the one retry of a call YouTube pushed back on.
const RETRY_PAUSE: Duration = Duration::from_millis(800);

pub(crate) struct Client {
    http: reqwest::Client,
    /// What signed requests are sent with. It follows no redirect: one could
    /// lead anywhere, and the account headers would go along.
    signed_http: Option<reqwest::Client>,
    version: Mutex<String>,
    version_asked: AtomicBool,
    /// See [`visitor_data`].
    visitor: Mutex<Option<String>>,
}

/// A request ready to send, as plain data.
pub(crate) struct Request {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Client {
    pub(crate) fn new() -> Self {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build().unwrap_or_default();
        // No default to fall back on here: a default client follows redirects.
        let no_redirects = reqwest::Client::builder().timeout(Duration::from_secs(15)).redirect(Policy::none());
        Self {
            http,
            signed_http: no_redirects.build().ok(),
            version: Mutex::new(CLIENT_VERSION.to_string()),
            version_asked: AtomicBool::new(false),
            visitor: Mutex::new(None),
        }
    }

    fn version(&self) -> String {
        self.version.lock().map(|version| version.clone()).unwrap_or_else(|_| CLIENT_VERSION.to_string())
    }

    fn set_version(&self, version: String) {
        if let Ok(mut current) = self.version.lock() {
            *current = version;
        }
    }

    /// Forgets the visitor data. Every change of mode does this, so that what
    /// marked a visit in one mode does not mark the next.
    pub(crate) fn reset_visitor(&self) {
        if let Ok(mut known) = self.visitor.lock() {
            *known = None;
        }
    }
}

/// One InnerTube call as the web client.
pub(crate) async fn call(client: &Arc<Client>, endpoint: &str, body: Value) -> Result<Value, String> {
    refresh_version_once(client);
    post(client, || build_request(endpoint, body.clone(), &client.version())).await
}

/// One InnerTube call as the signed-in user: the anonymous call with the
/// session attached, and no visitor data.
///
/// Beside the answer it returns the epoch of the session the request was
/// signed with. Whoever finds the answer to be the page of someone signed out
/// ends that session with it, see [`Session::expire`].
pub(crate) async fn signed_call(
    client: &Arc<Client>,
    session: &Session,
    endpoint: &str,
    body: Value,
) -> Result<(Value, u64), String> {
    refresh_version_once(client);
    let (mut status, mut text, mut epoch) = signed_post(client, session, endpoint, &body).await?;
    if retryable(status) {
        tokio::time::sleep(RETRY_PAUSE).await;
        (status, text, epoch) = signed_post(client, session, endpoint, &body).await?;
    }
    Ok((parse_body(status, &text)?, epoch))
}

async fn signed_post(
    client: &Client,
    session: &Session,
    endpoint: &str,
    body: &Value,
) -> Result<(u16, String, u64), String> {
    let mut request = build_request(endpoint, body.clone(), &client.version());
    let signed = sign(&Method::POST, &mut request, session, unix_now())?;
    let (status, text) = send_signed(client, session, Method::POST, request, &signed).await?;
    Ok((status, text, signed.epoch))
}

/// A page fetched with the session's cookies: the home page at sign-in, and
/// the addresses that report what was watched.
pub(crate) async fn signed_get(client: &Client, session: &Session, url: &str) -> Result<String, String> {
    let mut request =
        Request { url: url.to_string(), headers: vec![("User-Agent", USER_AGENT.to_string())], body: String::new() };
    let signed = sign(&Method::GET, &mut request, session, unix_now())?;
    let (status, text) = send_signed(client, session, Method::GET, request, &signed).await?;
    ensure_success(status)?;
    Ok(text)
}

/// What `player` answers the visionOS app about a video. Its caption
/// addresses can be fetched as they are; the web client's need a token made
/// by running YouTube's player script.
pub(crate) async fn player(client: &Client, video_id: &str) -> Result<Value, String> {
    let visitor = visitor_data(client).await;
    post(client, || build_player_request(video_id, visitor.as_deref())).await
}

/// A page that is not an InnerTube call: search suggestions, a caption file.
pub(crate) async fn get(client: &Client, url: &str) -> Result<String, String> {
    fetch(client, url, USER_AGENT).await
}

async fn fetch(client: &Client, url: &str, user_agent: &str) -> Result<String, String> {
    let request = client.http.get(url).header("User-Agent", user_agent);
    let response = request.send().await.map_err(|error| transport_error(&error))?;
    let status = response.status().as_u16();
    ensure_success(status)?;
    response.text().await.map_err(|error| transport_error(&error))
}

/// Every refused request is worded the same way, and `http_status` reads the
/// number back, so the two stay next to each other.
pub(crate) fn ensure_success(status: u16) -> Result<(), String> {
    if (200..300).contains(&status) { Ok(()) } else { Err(format!("YouTube answered HTTP {status}")) }
}

/// The HTTP status in an error `ensure_success` made.
pub(crate) fn http_status(error: &str) -> Option<u16> {
    error.strip_prefix("YouTube answered HTTP ")?.parse().ok()
}

/// Sends a request. A 429 or 403 is tried once more after a short pause;
/// those are how YouTube says "not right now".
async fn post(client: &Client, request: impl Fn() -> Request) -> Result<Value, String> {
    let (mut status, mut text) = send(client, request()).await?;
    if retryable(status) {
        tokio::time::sleep(RETRY_PAUSE).await;
        (status, text) = send(client, request()).await?;
    }
    parse_body(status, &text)
}

async fn send(client: &Client, request: Request) -> Result<(u16, String), String> {
    let mut builder = client.http.post(&request.url).body(request.body);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    let response = builder.send().await.map_err(|error| transport_error(&error))?;
    apply_response_headers(client, response.headers());
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|error| transport_error(&error))?;
    Ok((status, text))
}

/// Sends a request that [`sign`] has signed, and gives the cookies of the
/// answer to the session it was signed with.
async fn send_signed(
    client: &Client,
    session: &Session,
    method: Method,
    request: Request,
    signed: &Signed,
) -> Result<(u16, String), String> {
    let Some(http) = &client.signed_http else { return Err("The request to YouTube failed".to_string()) };
    let mut builder = http.request(method, &request.url);
    if !request.body.is_empty() {
        builder = builder.body(request.body);
    }
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    let response = builder.send().await.map_err(|error| transport_error(&error))?;
    apply_signed_response_headers(client, session, signed, response.headers());
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|error| transport_error(&error))?;
    Ok((status, text))
}

/// What a destination may be given of the session.
#[derive(PartialEq)]
enum Grant {
    CookiesAndAuthorization,
    CookiesOnly,
}

/// Which request [`sign`] signed: the sign-in it belongs to, and the host it
/// goes to. The answer's cookies are taken in under both.
struct Signed {
    epoch: u64,
    host: String,
}

/// The whole list of where a session may go, and with what. Everything else
/// the app asks for is asked anonymously: suggestions, feeds, the watch page,
/// streams, and whatever address an answer of YouTube's points at.
///
/// The host has to be the very one, over HTTPS on its usual port. An address
/// with a user name in it is refused as well: reqwest would turn that into an
/// authorization header of its own.
fn destination(method: &Method, url: &str) -> Option<(Grant, String)> {
    let url = reqwest::Url::parse(url).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path();
    let grant = match (method.as_str(), host) {
        // InnerTube, reads and writes alike.
        ("POST", "www.youtube.com") if path.starts_with("/youtubei/v1/") => Grant::CookiesAndAuthorization,
        // The home page, which says at sign-in whose cookies these are.
        ("GET", "www.youtube.com") if path == "/" && url.query().is_none() => Grant::CookiesOnly,
        // The pings that put a watched video into the account's history.
        ("GET", "www.youtube.com" | "s.youtube.com") if path.starts_with("/api/stats/") => Grant::CookiesOnly,
        _ => return None,
    };
    Some((grant, host.to_string()))
}

/// The only place an account header is set. It attaches the session to
/// `request` when [`destination`] allows it for that address, and otherwise
/// leaves the request as it was and fails. An expired session signs nothing.
fn sign(method: &Method, request: &mut Request, session: &Session, timestamp: i64) -> Result<Signed, String> {
    let Some((grant, host)) = destination(method, &request.url) else {
        return Err("The YouTube sign-in is not sent to that address".to_string());
    };
    let credentials = session.credentials(&host, timestamp)?;
    request.headers.push(("Cookie", credentials.cookies));
    if grant == Grant::CookiesAndAuthorization {
        request.headers.push(("Authorization", credentials.authorization));
        request.headers.push(("X-Origin", ORIGIN.to_string()));
        request.headers.push(("X-Goog-AuthUser", credentials.auth_user));
        if let Some(page_id) = credentials.page_id {
            request.headers.push(("X-Goog-PageId", page_id));
        }
        request.headers.push(("X-Youtube-Bootstrap-Logged-In", "true".to_string()));
    }
    Ok(Signed { epoch: credentials.epoch, host })
}

/// Step one. `body` is the request as an object, without its `context`.
///
/// Every call is the `WEB` client in English and UTC, so that counts, ages and
/// start times read the same for every user.
fn build_request(endpoint: &str, mut body: Value, version: &str) -> Request {
    body["context"] = json!({ "client": {
        "clientName": "WEB",
        "clientVersion": version,
        "hl": "en",
        "timeZone": "UTC"
    } });
    Request {
        url: format!("{ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false"),
        headers: vec![
            ("Content-Type", "application/json".to_string()),
            ("Origin", ORIGIN.to_string()),
            ("X-YouTube-Client-Name", "1".to_string()),
            ("X-YouTube-Client-Version", version.to_string()),
            ("User-Agent", USER_AGENT.to_string()),
        ],
        body: body.to_string(),
    }
}

/// The `player` request of the visionOS app, with the context the app's
/// `src/stream.rs` sends for streams.
fn build_player_request(video_id: &str, visitor: Option<&str>) -> Request {
    let mut client = json!({
        "clientName": "VISIONOS",
        "clientVersion": VISION_CLIENT_VERSION,
        "deviceMake": "Apple",
        "deviceModel": "RealityDevice17,1",
        "userAgent": VISION_USER_AGENT,
        "osName": "visionOS",
        "osVersion": "26.5.23O471",
        "hl": "en",
        "timeZone": "UTC",
        "utcOffsetMinutes": 0
    });
    let mut headers = vec![
        ("Content-Type", "application/json".to_string()),
        ("Origin", ORIGIN.to_string()),
        ("X-YouTube-Client-Name", "101".to_string()),
        ("X-YouTube-Client-Version", VISION_CLIENT_VERSION.to_string()),
        ("User-Agent", VISION_USER_AGENT.to_string()),
    ];
    if let Some(visitor) = visitor {
        client["visitorData"] = json!(visitor);
        headers.push(("X-Goog-Visitor-Id", visitor.to_string()));
    }
    let body = json!({
        "context": { "client": client },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true
    });
    Request { url: format!("{ORIGIN}/youtubei/v1/player?prettyPrint=false"), headers, body: body.to_string() }
}

/// Step two. An anonymous call keeps nothing from the headers of an answer.
fn apply_response_headers(_client: &Client, _headers: &HeaderMap) {}

/// Step two of a signed call: the session takes the cookies YouTube refreshed.
/// The session decides whether it still is the one the request was signed
/// with. When the answer took the sign-in away, the mode has changed.
fn apply_signed_response_headers(client: &Client, session: &Session, signed: &Signed, headers: &HeaderMap) {
    let cookies: Vec<&str> = headers.get_all(SET_COOKIE).iter().filter_map(|value| value.to_str().ok()).collect();
    if session.apply_response(signed.epoch, &signed.host, &cookies, unix_now()) {
        client.reset_visitor();
    }
}

/// Step three. The error never repeats the address or what YouTube sent back:
/// it is shown to the user as it is.
fn parse_body(status: u16, body: &str) -> Result<Value, String> {
    ensure_success(status)?;
    serde_json::from_str(body).map_err(|_| "YouTube sent an unreadable answer".to_string())
}

fn retryable(status: u16) -> bool {
    status == 429 || status == 403
}

/// reqwest's own message names the URL, so it is not passed on.
fn transport_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "YouTube did not answer in time".into()
    } else if error.is_connect() {
        "Could not connect to YouTube".into()
    } else {
        "The request to YouTube failed".into()
    }
}

/// The visitor data YouTube hands to any browser that opens its home page.
///
/// It is not a credential and names no account: it marks one visit. A `player`
/// call without it can be refused as a bot, so it is fetched once and kept
/// while the app runs. When it cannot be fetched the call is made without it.
async fn visitor_data(client: &Client) -> Option<String> {
    let known = client.visitor.lock().ok().and_then(|visitor| visitor.clone());
    if known.is_some() {
        return known;
    }
    let html = fetch(client, &format!("{ORIGIN}/"), VISION_USER_AGENT).await.ok()?;
    let visitor = parse_visitor_data(&html)?;
    if let Ok(mut known) = client.visitor.lock() {
        *known = Some(visitor.clone());
    }
    Some(visitor)
}

/// The first visitor data in the home page's embedded configuration.
fn parse_visitor_data(html: &str) -> Option<String> {
    let marker = "\"visitorData\":\"";
    let rest = &html[html.find(marker)? + marker.len()..];
    let value = &rest[..rest.find('"')?];
    (!value.is_empty()).then(|| value.to_string())
}

/// Start the once-per-launch lookup of the current client version. It runs
/// beside the calls and never delays or fails one: until it answers, and if it
/// never does, the built-in version is used.
fn refresh_version_once(client: &Arc<Client>) {
    if client.version_asked.swap(true, Ordering::Relaxed) {
        return;
    }
    let client = Arc::clone(client);
    tokio::spawn(async move {
        let request = client.http.get(format!("{ORIGIN}/sw.js_data")).header("User-Agent", USER_AGENT);
        let Ok(response) = request.send().await else { return };
        if !response.status().is_success() {
            return;
        }
        if let Some(version) = response.text().await.ok().and_then(|body| parse_client_version(&body)) {
            client.set_version(version);
        }
    });
}

/// The client version in YouTube's service worker data: a guard prefix, then
/// JSON with the version at a fixed position. Anything there that is not a
/// version is refused, because a wrong value would break every later call.
fn parse_client_version(body: &str) -> Option<String> {
    let data: Value = serde_json::from_str(body.trim_start().strip_prefix(")]}'")?).ok()?;
    let version = data[0][2][0][0][16].as_str()?;
    let is_version = version.split('.').count() == 4
        && version.split('.').all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    is_version.then(|| version.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture_text;
    use crate::session::parse_bootstrap;
    use crate::{SessionState, YouTube};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    /// The cookies of someone signed in, as a browser exports them. Every
    /// value is made up.
    const COOKIES: &str = ".youtube.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tabcSAPISID\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\tLOGIN_INFO\tmade-up-login\n";

    /// A session that is signed in and stored nowhere.
    fn signed_in() -> Session {
        Session::from_netscape(COOKIES).expect("cookies with a sign-in")
    }

    /// A folder for one test's session. The test removes it.
    fn session_folder(test: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rusttube-client-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    fn get_request(url: &str) -> Request {
        Request { url: url.to_string(), headers: Vec::new(), body: String::new() }
    }

    fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
        let mut values = request.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} is set twice");
        value
    }

    #[test]
    fn builds_an_anonymous_innertube_request() {
        let request = build_request("search", json!({ "query": "rust", "params": "EgIQAQ==" }), "2.20261125.00.00");
        assert_eq!(request.url, "https://www.youtube.com/youtubei/v1/search?prettyPrint=false");

        let header = |name: &str| {
            let mut values = request.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let value = values.next().map(|(_, value)| value.as_str());
            assert!(values.next().is_none(), "{name} is set twice");
            value
        };
        assert_eq!(header("Content-Type"), Some("application/json"));
        assert_eq!(header("Origin"), Some("https://www.youtube.com"));
        assert_eq!(header("X-YouTube-Client-Name"), Some("1"));
        assert_eq!(header("X-YouTube-Client-Version"), Some("2.20261125.00.00"));
        assert!(header("User-Agent").is_some_and(|agent| agent.contains("Chrome/")));
        // Private mode: nothing identifies an account, and nothing else rides along.
        assert_eq!(header("Cookie"), None);
        assert_eq!(header("Authorization"), None);
        assert_eq!(request.headers.len(), 5);

        let body: Value = serde_json::from_str(&request.body).expect("a json body");
        assert_eq!(
            body,
            json!({
                "query": "rust",
                "params": "EgIQAQ==",
                "context": { "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20261125.00.00",
                    "hl": "en",
                    "timeZone": "UTC"
                } }
            })
        );
    }

    /// The request `innertube_manifest` in the app's `src/stream.rs` sends,
    /// which YouTube answers for a client that is not signed in.
    #[test]
    fn builds_the_anonymous_visionos_player_request() {
        let request = build_player_request("dQw4w9WgXcQ", Some("CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJA"));
        assert_eq!(request.url, "https://www.youtube.com/youtubei/v1/player?prettyPrint=false");

        let header = |name: &str| {
            let mut values = request.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let value = values.next().map(|(_, value)| value.as_str());
            assert!(values.next().is_none(), "{name} is set twice");
            value
        };
        assert_eq!(header("Content-Type"), Some("application/json"));
        assert_eq!(header("Origin"), Some("https://www.youtube.com"));
        assert_eq!(header("X-YouTube-Client-Name"), Some("101"));
        assert_eq!(header("X-YouTube-Client-Version"), Some("1.02"));
        assert!(header("User-Agent").is_some_and(|agent| agent.contains("Safari/")));
        assert_eq!(header("X-Goog-Visitor-Id"), Some("CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJA"));
        assert_eq!(header("Cookie"), None);
        assert_eq!(header("Authorization"), None);
        assert_eq!(request.headers.len(), 6);

        let body: Value = serde_json::from_str(&request.body).expect("a json body");
        assert_eq!(
            body,
            json!({
                "videoId": "dQw4w9WgXcQ",
                "contentCheckOk": true,
                "racyCheckOk": true,
                "context": { "client": {
                    "clientName": "VISIONOS",
                    "clientVersion": "1.02",
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice17,1",
                    "userAgent": header("User-Agent"),
                    "osName": "visionOS",
                    "osVersion": "26.5.23O471",
                    "hl": "en",
                    "timeZone": "UTC",
                    "utcOffsetMinutes": 0,
                    "visitorData": "CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJA"
                } }
            })
        );

        // Without visitor data the call is still made, and names none.
        let request = build_player_request("dQw4w9WgXcQ", None);
        assert_eq!(request.headers.len(), 5);
        assert!(!request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("X-Goog-Visitor-Id")));
        let body: Value = serde_json::from_str(&request.body).expect("a json body");
        assert!(body["context"]["client"].get("visitorData").is_none());
    }

    /// The value is made up. A real one is kept out of the fixtures, because
    /// it names the session it was handed to.
    #[test]
    fn finds_visitor_data_in_the_home_page() {
        let html = r#"<script>ytcfg.set({"VISITOR_DATA":"unused","visitorData":"CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJA%3D%3D"});</script>"#;
        assert_eq!(parse_visitor_data(html).as_deref(), Some("CgtlcG5qckFCUDNPRSjXje_XBjIKCgJVUxIEGgAgJA%3D%3D"));
        assert_eq!(parse_visitor_data("<html></html>"), None);
        assert_eq!(parse_visitor_data(r#"{"visitorData":""}"#), None);
    }

    #[test]
    fn a_refused_request_becomes_a_short_error() {
        let body = fixture_text("error_400.json");
        assert!(body.contains("Request contains an invalid argument."));
        let error = parse_body(400, &body).expect_err("an error");
        assert_eq!(error, "YouTube answered HTTP 400");
        assert_eq!(parse_body(429, "").expect_err("an error"), "YouTube answered HTTP 429");
    }

    #[test]
    fn an_answer_is_parsed_and_a_broken_one_is_an_error() {
        let page = parse_body(200, &fixture_text("search_empty.json")).expect("json");
        assert!(page["contents"].is_object());
        let error = parse_body(200, "<!DOCTYPE html><title>Sorry</title>").expect_err("an error");
        assert_eq!(error, "YouTube sent an unreadable answer");
    }

    #[test]
    fn retries_only_when_youtube_pushes_back() {
        assert!(retryable(429));
        assert!(retryable(403));
        for status in [200, 400, 404, 500] {
            assert!(!retryable(status), "{status}");
        }
    }

    #[test]
    fn reads_the_client_version_youtube_serves() {
        assert_eq!(parse_client_version(&fixture_text("sw.js_data")).as_deref(), Some("2.20261125.00.00"));
        // The same file with something else where the version was.
        let moved = fixture_text("sw.js_data").replace("\"2.20261125.00.00\"", "\"Windows\"");
        assert_eq!(parse_client_version(&moved), None);
        assert_eq!(parse_client_version("<!DOCTYPE html>"), None);
    }

    #[test]
    fn starts_with_the_built_in_client_version() {
        let client = Client::new();
        assert_eq!(client.version(), CLIENT_VERSION);
        client.set_version("2.20270101.00.00".into());
        assert_eq!(client.version(), "2.20270101.00.00");
    }

    /// The list is the whole of where a session may go.
    #[test]
    fn signs_only_the_destinations_on_the_list() {
        let granted = |method: Method, url: &str| {
            destination(&method, url).map(|(grant, host)| (grant == Grant::CookiesAndAuthorization, host))
        };
        let (www, s) = ("www.youtube.com".to_string(), "s.youtube.com".to_string());
        assert_eq!(
            granted(Method::POST, "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false"),
            Some((true, www.clone()))
        );
        assert_eq!(
            granted(Method::POST, "https://www.youtube.com/youtubei/v1/like/like?prettyPrint=false"),
            Some((true, www.clone()))
        );
        assert_eq!(granted(Method::GET, "https://www.youtube.com/"), Some((false, www.clone())));
        assert_eq!(
            granted(Method::GET, "https://www.youtube.com/api/stats/playback?ns=yt&ver=2&el=detailpage"),
            Some((false, www))
        );
        assert_eq!(
            granted(Method::GET, "https://s.youtube.com/api/stats/watchtime?ns=yt&ver=2&el=detailpage"),
            Some((false, s))
        );

        let refused = [
            // What the app fetches anonymously.
            (Method::GET, "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&q=rust"),
            (Method::GET, "https://www.youtube.com/feeds/videos.xml?channel_id=UCuAXFkgsw1L7xaCfnd5JJOw"),
            (Method::GET, "https://rr3---sn-4g5e6nsz.googlevideo.com/videoplayback?expire=1700000000"),
            (Method::GET, "https://www.youtube.com/sw.js_data"),
            (Method::GET, "https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            // A ping address that points at another host, or at plain HTTP.
            (Method::GET, "https://manifest.googlevideo.com/api/stats/watchtime?ns=yt&ver=2"),
            (Method::GET, "https://www.youtube-nocookie.com/api/stats/watchtime?ns=yt&ver=2"),
            (Method::GET, "https://example.org/api/stats/watchtime?ns=yt&ver=2"),
            (Method::GET, "http://s.youtube.com/api/stats/watchtime?ns=yt&ver=2"),
            (Method::GET, "http://www.youtube.com/"),
            (Method::POST, "http://www.youtube.com/youtubei/v1/browse"),
            // Addresses made to look like YouTube's.
            (Method::POST, "https://www.youtube.com.example.org/youtubei/v1/browse"),
            (Method::POST, "https://www.youtube.com@example.org/youtubei/v1/browse"),
            (Method::POST, "https://user:secret@www.youtube.com/youtubei/v1/browse"),
            (Method::POST, "https://www.youtube.com:8443/youtubei/v1/browse"),
            (Method::POST, "https://www.youtube.com/youtubei/v1/../../feeds/videos.xml"),
            (Method::GET, "https://www.youtube.com/api/stats/../../watch?v=dQw4w9WgXcQ"),
            // Another host with the right page, and the right page asked the wrong way.
            (Method::POST, "https://music.youtube.com/youtubei/v1/browse"),
            (Method::POST, "https://s.youtube.com/youtubei/v1/browse"),
            (Method::GET, "https://www.youtube.com/?next=/watch"),
            (Method::GET, "https://www.youtube.com/youtubei/v1/browse"),
            (Method::POST, "https://www.youtube.com/"),
            (Method::POST, "https://s.youtube.com/api/stats/watchtime"),
            (Method::GET, "not an address"),
        ];
        let session = signed_in();
        for (method, url) in refused {
            assert!(destination(&method, url).is_none(), "{method} {url}");
            // So the request leaves `sign` as it came, with an error that names no address.
            let mut request = get_request(url);
            let error = sign(&method, &mut request, &session, 1_700_000_000).err();
            assert_eq!(error.as_deref(), Some("The YouTube sign-in is not sent to that address"), "{method} {url}");
            assert!(request.headers.is_empty(), "{method} {url}");
        }
    }

    /// The expected hashes are from `printf '%s' '<text>' | sha1sum`.
    #[test]
    fn a_signed_call_carries_the_session() {
        let request = |session: &Session| {
            let mut request = build_request("browse", json!({ "browseId": "FEsubscriptions" }), "2.20261125.00.00");
            let signed = sign(&Method::POST, &mut request, session, 1_700_000_000).expect("a signed request");
            assert_eq!(signed.host, "www.youtube.com");
            request
        };

        // Signed with cookies whose home page has not been read yet.
        let signed = request(&signed_in());
        assert_eq!(header(&signed, "Cookie"), Some("SAPISID=abcSAPISID; LOGIN_INFO=made-up-login"));
        assert_eq!(
            header(&signed, "Authorization"),
            Some("SAPISIDHASH 1700000000_b4d59c573190b5106be035dd4b3e304f7edd9c46")
        );
        assert_eq!(header(&signed, "X-Origin"), Some("https://www.youtube.com"));
        assert_eq!(header(&signed, "X-Goog-AuthUser"), Some("0"));
        assert_eq!(header(&signed, "X-Youtube-Bootstrap-Logged-In"), Some("true"));
        assert_eq!(header(&signed, "X-Goog-PageId"), None);
        // Anonymous visitor data does not ride along with an account.
        assert_eq!(header(&signed, "X-Goog-Visitor-Id"), None);

        // Otherwise it is the anonymous request: same address, same body, same five headers first.
        let anonymous = build_request("browse", json!({ "browseId": "FEsubscriptions" }), "2.20261125.00.00");
        assert_eq!(signed.url, anonymous.url);
        assert_eq!(signed.body, anonymous.body);
        assert_eq!(signed.headers[..5], anonymous.headers[..]);
        assert_eq!(signed.headers.len(), 10);

        // Signed in as a brand channel, with what the home page said.
        let folder = session_folder("signed-call");
        let html = fixture_text("bootstrap.html")
            .replace("108000000000000000001||", "109000000000000000002||112233445566778899001")
            .replace(r#""SESSION_INDEX":"0""#, r#""SESSION_INDEX":"1""#);
        let session = Session::new();
        let adopted = session.adopt(signed_in(), parse_bootstrap(&html).expect("a signed-in page"), &folder);
        let signed = request(&session);
        let _ = std::fs::remove_dir_all(&folder);
        adopted.expect("a stored session");
        assert_eq!(
            header(&signed, "Authorization"),
            Some("SAPISIDHASH 1700000000_76eb457617531e62ee6dff13d5434dfbfb4dbfa5_u")
        );
        assert_eq!(header(&signed, "X-Goog-AuthUser"), Some("1"));
        assert_eq!(header(&signed, "X-Goog-PageId"), Some("109000000000000000002"));
        assert_eq!(signed.headers.len(), 11);
    }

    #[test]
    fn the_home_page_and_the_pings_get_cookies_only() {
        let session = signed_in();
        for url in [
            "https://www.youtube.com/",
            "https://www.youtube.com/api/stats/playback?ns=yt&ver=2&el=detailpage",
            "https://s.youtube.com/api/stats/watchtime?ns=yt&ver=2&el=detailpage",
        ] {
            let mut request = get_request(url);
            sign(&Method::GET, &mut request, &session, 1_700_000_000).expect("a signed request");
            assert_eq!(header(&request, "Cookie"), Some("SAPISID=abcSAPISID; LOGIN_INFO=made-up-login"), "{url}");
            assert_eq!(request.headers.len(), 1, "{url}");
        }
    }

    #[test]
    fn without_a_session_a_request_carries_no_cookie() {
        let url = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";
        let unsigned = |session: &Session| {
            let mut request = get_request(url);
            let error = sign(&Method::POST, &mut request, session, 1_700_000_000).err();
            assert!(request.headers.is_empty());
            error
        };
        assert_eq!(unsigned(&Session::new()).as_deref(), Some("Not signed in to YouTube"));

        // Expired: the cookies YouTube no longer accepts are not sent again.
        let session = signed_in();
        let mut request = get_request(url);
        let signed = sign(&Method::POST, &mut request, &session, 1_700_000_000).expect("a signed request");
        assert!(session.expire(signed.epoch));
        assert_eq!(unsigned(&session).as_deref(), Some("Your YouTube session ended. Sign in again."));
    }

    /// Step two of a signed call.
    #[test]
    fn the_cookies_of_a_signed_answer_go_back_to_its_session() {
        let client = Client::new();
        let session = signed_in();
        let mut request = get_request("https://www.youtube.com/");
        let signed = sign(&Method::GET, &mut request, &session, 1_700_000_000).expect("a signed request");
        let sent = |session: &Session| session.credentials("www.youtube.com", 1_700_000_000).map(|found| found.cookies);
        *client.visitor.lock().expect("the lock") = Some("made-up-visitor".to_string());

        let mut headers = HeaderMap::new();
        for line in [
            "__Secure-1PSIDTS=made-up-one; Domain=.youtube.com; Path=/; Secure",
            "__Secure-3PSIDTS=made-up-two; Domain=.youtube.com; Path=/; Secure",
        ] {
            headers.append("set-cookie", line.parse().expect("a header"));
        }
        headers.append("content-type", "text/html".parse().expect("a header"));
        apply_signed_response_headers(&client, &session, &signed, &headers);
        assert_eq!(
            sent(&session).ok().as_deref(),
            Some(
                "SAPISID=abcSAPISID; LOGIN_INFO=made-up-login; \
                 __Secure-1PSIDTS=made-up-one; __Secure-3PSIDTS=made-up-two"
            )
        );
        assert!(client.visitor.lock().expect("the lock").is_some());

        // An answer that takes the sign-in away ends the session, and that is a change of mode.
        let mut headers = HeaderMap::new();
        headers.append("set-cookie", "LOGIN_INFO=; Domain=.youtube.com; Path=/; Max-Age=0".parse().expect("a header"));
        apply_signed_response_headers(&client, &session, &signed, &headers);
        assert_eq!(session.state(), SessionState::Expired);
        assert!(sent(&session).is_err());
        assert!(client.visitor.lock().expect("the lock").is_none());
    }

    /// A stand-in for a server: it answers every request with a redirect to
    /// `/followed` and reports the path that was asked for.
    fn redirecting_server() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
        let address = format!("http://{}", listener.local_addr().expect("an address"));
        let (asked, paths) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(read) if read > 0 => request.extend_from_slice(&chunk[..read]),
                        _ => break,
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split(' ').nth(1).unwrap_or_default().to_string();
                // Recorded before the answer goes out: the test reads the list
                // the moment it has the answer.
                if asked.send(path).is_err() {
                    break;
                }
                let answer = "HTTP/1.1 302 Found\r\nLocation: /followed\r\nContent-Length: 0\r\n\
                              Connection: close\r\n\r\n";
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        (address, paths)
    }

    /// A redirect could lead a signed request anywhere, with its headers.
    #[tokio::test]
    async fn a_signed_request_does_not_follow_a_redirect() {
        let (address, paths) = redirecting_server();
        let client = Client::new();
        let signed = Signed { epoch: 0, host: "127.0.0.1".to_string() };

        let request = get_request(&format!("{address}/signed"));
        let answer = send_signed(&client, &Session::new(), Method::GET, request, &signed).await;
        assert_eq!(answer.map(|(status, _)| status), Ok(302));
        assert_eq!(paths.try_iter().collect::<Vec<_>>(), ["/signed"]);

        // The anonymous client does follow one, so the stand-in would have shown it.
        let anonymous = client.http.get(format!("{address}/anonymous")).send().await;
        assert!(anonymous.is_err(), "the redirect goes round in a circle");
        let followed = paths.try_iter().collect::<Vec<_>>();
        assert_eq!(followed[..2], ["/anonymous", "/followed"]);
    }

    /// Visitor data fetched in one mode is not used in the next.
    #[test]
    fn a_change_of_mode_forgets_the_visitor_data() {
        let youtube = YouTube::new();
        let visit = || *youtube.client.visitor.lock().expect("the lock") = Some("made-up-visitor".to_string());
        let forgotten = || youtube.client.visitor.lock().expect("the lock").is_none();
        let folder = session_folder("mode");

        // Sign-in.
        visit();
        let bootstrap = parse_bootstrap(&fixture_text("bootstrap.html")).expect("a signed-in page");
        // Confirmed and then dropped, as after a Cancel: nothing is stored.
        let unused = crate::VerifiedSignIn { candidate: signed_in(), bootstrap };
        drop(unused);
        assert!(!forgotten() && !folder.exists());
        assert_eq!(youtube.session_state(), SessionState::Private);

        let bootstrap = parse_bootstrap(&fixture_text("bootstrap.html")).expect("a signed-in page");
        let verified = crate::VerifiedSignIn { candidate: signed_in(), bootstrap };
        let completed = youtube.adopt_sign_in(verified, &folder);
        let stored = folder.join("cookies.txt").exists();
        assert!(forgotten());
        assert_eq!(youtube.session_state(), SessionState::SignedIn);

        // Expiry, by way of the page of someone signed out.
        visit();
        let asked = youtube.session.credentials("www.youtube.com", 1_700_000_000);
        let epoch = asked.map(|found| found.epoch).unwrap_or_default();
        let page = json!({ "contents": { "button": { "signInEndpoint": {} } } });
        assert!(!youtube.session_ended(&page, 2, epoch));
        assert!(!forgotten());
        assert!(youtube.session_ended(&page, 0, epoch));
        assert!(forgotten());
        assert_eq!(youtube.session_state(), SessionState::Expired);

        // Sign-out.
        visit();
        let signed_out = youtube.sign_out();
        let deleted = !folder.exists();
        let _ = std::fs::remove_dir_all(&folder);
        assert!(forgotten());
        assert_eq!(youtube.session_state(), SessionState::Private);
        assert!(completed.is_ok() && stored && signed_out.is_ok() && deleted);
    }

    /// One function sets the account headers. Outside the tests this
    /// file names each of them once, and that is in `sign`.
    #[test]
    fn names_each_account_header_once() {
        // A Windows checkout may end its lines with a carriage return too.
        let source = include_str!("client.rs").replace("\r\n", "\n");
        let code = &source[..source.find("#[cfg(test)]").expect("the tests")];
        let sign = &code[code.find("fn sign(").expect("the signing function")..];
        let sign = &sign[..sign.find("\n}\n").expect("its end")];
        for name in ["\"Cookie\"", "\"Authorization\""] {
            assert_eq!(code.matches(name).count(), 1, "{name}");
            assert!(sign.contains(name), "{name}");
        }
        assert_eq!(account_headers(code), ["\"cookie\"", "\"authorization\""]);
    }

    #[test]
    fn the_audit_sees_every_way_to_set_an_account_header() {
        let found = account_headers;
        assert_eq!(found(r#"request.header("Cookie", jar)"#), ["\"cookie\""]);
        assert_eq!(found(r#"request.header("authorization", hash)"#), ["\"authorization\""]);
        assert_eq!(found("request.header(header::COOKIE, jar)"), ["COOKIE"]);
        assert_eq!(found("request.header(reqwest::header::AUTHORIZATION, hash)"), ["AUTHORIZATION"]);
        assert_eq!(found("request.bearer_auth(key)"), ["bearer_auth"]);
        assert_eq!(found("request.basic_auth(user, Some(pass))"), ["basic_auth"]);
        assert!(found(r#"request.header("Accept", "application/json").header("Set-Cookie", x)"#).is_empty());
        assert!(found("let cookies = parse_cookie_file(text); // SET_COOKIE_LIMIT").is_empty());
    }

    /// Covers AE1. This file is the only one in either crate that may ever name
    /// a `Cookie` or `Authorization` header. The two exemptions send a
    /// credential the user typed for another service to that service: the AI
    /// key, and the WebDAV sign-in of the sync folder.
    #[test]
    fn no_other_source_file_sets_an_account_header() {
        const EXEMPT: [(&str, &str); 2] = [("src/summary.rs", "bearer_auth"), ("src/sync.rs", "basic_auth")];

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        for folder in ["src", "crates/youtube/src", "crates/youtube/examples", "crates/youtube/tests"] {
            rust_files(&root.join(folder), &mut files);
        }
        assert!(files.iter().any(|file| file.ends_with("src/app.rs")), "the app's sources were not found");
        assert!(files.iter().any(|file| file.ends_with("crates/youtube/src/parse.rs")));

        let mut offences = Vec::new();
        for file in files {
            let name = file.strip_prefix(&root).expect("under the root").to_string_lossy().replace('\\', "/");
            if name == "crates/youtube/src/client.rs" {
                continue;
            }
            let source = std::fs::read_to_string(&file).expect("a readable source file");
            for found in account_headers(&source) {
                if !EXEMPT.contains(&(name.as_str(), found)) {
                    offences.push(format!("{name}: {found}"));
                }
            }
        }
        assert!(offences.is_empty(), "{offences:?}");
    }

    /// The ways a source file can name an account header, as found in `source`.
    fn account_headers(source: &str) -> Vec<&'static str> {
        let lower = source.to_ascii_lowercase();
        let mut found = Vec::new();
        for literal in ["\"cookie\"", "\"authorization\""] {
            if lower.contains(literal) {
                found.push(literal);
            }
        }
        // The header constants, but not a longer name such as `SET_COOKIE`.
        for constant in ["COOKIE", "AUTHORIZATION"] {
            let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
            let standalone = source.match_indices(constant).any(|(at, _)| {
                let before = source[..at].bytes().next_back();
                let after = source[at + constant.len()..].bytes().next();
                !before.is_some_and(is_name) && !after.is_some_and(is_name)
            });
            if standalone {
                found.push(constant);
            }
        }
        for method in ["bearer_auth", "basic_auth"] {
            if source.contains(method) {
                found.push(method);
            }
        }
        found
    }

    fn rust_files(folder: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(path);
            }
        }
    }
}
