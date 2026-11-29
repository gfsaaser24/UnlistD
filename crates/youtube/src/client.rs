// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! The one way out to YouTube's internal API ("InnerTube").
//!
//! A call has three steps, each its own function so that each can be tested
//! without a server: [`build_request`], [`apply_response_headers`] and
//! [`parse_body`]. Every request is anonymous. Nothing in this file can attach
//! a cookie or an `Authorization` header, and no other file may.
//!
//! Two more things leave from here, anonymous like the rest: the `player`
//! call made as the visionOS app, which captions need, and plain page fetches
//! for what is not an InnerTube call.

use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ORIGIN: &str = "https://www.youtube.com";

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
        Self {
            http,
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
}

/// One InnerTube call as the web client.
pub(crate) async fn call(client: &Arc<Client>, endpoint: &str, body: Value) -> Result<Value, String> {
    refresh_version_once(client);
    post(client, || build_request(endpoint, body.clone(), &client.version())).await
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
    if !(200..300).contains(&status) {
        return Err(format!("YouTube answered HTTP {status}"));
    }
    response.text().await.map_err(|error| transport_error(&error))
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
/// This is where a signed-in session will take its refreshed cookies from.
fn apply_response_headers(_client: &Client, _headers: &HeaderMap) {}

/// Step three. The error never repeats the address or what YouTube sent back:
/// it is shown to the user as it is.
fn parse_body(status: u16, body: &str) -> Result<Value, String> {
    if !(200..300).contains(&status) {
        return Err(format!("YouTube answered HTTP {status}"));
    }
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
    use serde_json::json;
    use std::path::{Path, PathBuf};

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
