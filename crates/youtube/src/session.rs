// SPDX-License-Identifier: AGPL-3.0-only
// Parts ported from tubetui (https://github.com/polblancoo/tubetui) at 888e79cb7fa42469fc7ee8ba45b4cb5e51e5fd22, modified 2026.
//! The YouTube session of a signed-in user: its cookies, the folder they are
//! kept in, and the values a signed request is made from.
//!
//! Nothing here sends a request or names a request header: `client.rs` asks
//! [`Session::credentials`] for the values and is the only file that attaches
//! them. No type in this file can be printed or written out as data, so a
//! cookie cannot reach a log or an error message by accident, and no error
//! from here repeats a value.

use crate::SessionState;
use crate::parse::{find, unix_date};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub(crate) const ORIGIN: &str = "https://www.youtube.com";

/// The two files of a session folder: the cookies, and the values the home
/// page gave at sign-in.
const COOKIE_FILE: &str = "cookies.txt";
const SIDECAR: &str = "session.json";

const NO_SIGN_IN: &str = "This file has no YouTube sign-in";
const NOT_SIGNED_IN: &str = "Not signed in to YouTube";
const ENDED: &str = "Your YouTube session ended. Sign in again.";

/// One cookie, with everything its line in a Netscape cookie file says.
struct Cookie {
    /// Without the leading dot.
    domain: String,
    /// Whether the hosts under `domain` get it too.
    subdomains: bool,
    path: String,
    secure: bool,
    /// Unix seconds; 0 for a cookie that lasts as long as the browser session.
    expires: i64,
    http_only: bool,
    name: String,
    value: String,
}

impl Cookie {
    fn goes_to(&self, host: &str) -> bool {
        host == self.domain || (self.subdomains && host.ends_with(&format!(".{}", self.domain)))
    }

    /// Whether `other` is this cookie with, perhaps, another value.
    fn is(&self, other: &Cookie) -> bool {
        self.name == other.name && self.domain == other.domain && self.path == other.path
    }
}

/// `youtube.com` and the hosts under it. A browser export holds the cookies
/// of every site its user is signed in to; only these are YouTube's.
fn is_youtube(domain: &str) -> bool {
    let domain = domain.strip_prefix('.').unwrap_or(domain);
    domain == "youtube.com" || domain.ends_with(".youtube.com")
}

/// The cookies of a session. It holds YouTube's cookies only, whatever it was
/// made from and whatever an answer tries to set.
#[derive(Default)]
struct Jar {
    cookies: Vec<Cookie>,
}

impl Jar {
    /// Reads a Netscape cookie file, `#HttpOnly_` lines included. Comments and
    /// lines that are not a cookie are passed over.
    fn parse(text: &str) -> Jar {
        let mut jar = Jar::default();
        for line in text.lines() {
            let (line, http_only) = match line.strip_prefix("#HttpOnly_") {
                Some(line) => (line, true),
                None => (line, false),
            };
            if line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            let [domain, subdomains, path, secure, expires, name, value] = fields.as_slice() else { continue };
            if !is_youtube(domain) {
                continue;
            }
            jar.set(Cookie {
                domain: domain.trim_start_matches('.').to_string(),
                subdomains: domain.starts_with('.') || subdomains.eq_ignore_ascii_case("TRUE"),
                path: path.to_string(),
                secure: secure.eq_ignore_ascii_case("TRUE"),
                expires: expires.parse().unwrap_or(0),
                http_only,
                name: name.to_string(),
                value: value.to_string(),
            });
        }
        jar
    }

    fn to_netscape(&self) -> String {
        let flag = |on: bool| if on { "TRUE" } else { "FALSE" };
        let mut text = String::from("# Netscape HTTP Cookie File\n");
        for cookie in &self.cookies {
            let http_only = if cookie.http_only { "#HttpOnly_" } else { "" };
            let dot = if cookie.subdomains { "." } else { "" };
            text.push_str(&format!(
                "{http_only}{dot}{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                cookie.domain,
                flag(cookie.subdomains),
                cookie.path,
                flag(cookie.secure),
                cookie.expires,
                cookie.name,
                cookie.value
            ));
        }
        text
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.cookies.iter().find(|cookie| cookie.name == name).map(|cookie| cookie.value.as_str())
    }

    /// Whether these are the cookies of someone signed in to YouTube:
    /// `LOGIN_INFO`, and a cookie a request can be signed with.
    fn has_login(&self) -> bool {
        let signs = ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"];
        self.value("LOGIN_INFO").is_some() && signs.iter().any(|name| self.value(name).is_some())
    }

    /// What a request to `host` carries: `name=value` pairs, as a browser
    /// sends them. Paths are not compared; the requests that are signed are
    /// few and YouTube sets its cookies for `/`.
    fn header(&self, host: &str) -> String {
        let pairs = self.cookies.iter().filter(|cookie| cookie.goes_to(host));
        pairs.map(|cookie| format!("{}={}", cookie.name, cookie.value)).collect::<Vec<_>>().join("; ")
    }

    /// Puts `cookie` where the one it replaces was, or at the end.
    fn set(&mut self, cookie: Cookie) {
        match self.cookies.iter_mut().find(|known| known.is(&cookie)) {
            Some(known) => *known = cookie,
            None => self.cookies.push(cookie),
        }
    }

    /// Takes in one `Set-Cookie` line of an answer from `host`: a new value,
    /// or, when it is dated in the past, the end of a cookie. Says whether the
    /// line was taken.
    fn apply(&mut self, host: &str, line: &str, now: i64) -> bool {
        let mut parts = line.split(';').map(str::trim);
        let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else { return false };
        let mut cookie = Cookie {
            domain: host.to_string(),
            subdomains: false,
            path: "/".to_string(),
            secure: false,
            expires: 0,
            http_only: false,
            name: name.trim().to_string(),
            value: value.trim().to_string(),
        };
        // `Max-Age` wins over `Expires` when a line has both.
        let (mut max_age, mut expires) = (None, None);
        for part in parts {
            let (key, value) = part.split_once('=').map_or((part, ""), |(key, value)| (key.trim(), value.trim()));
            match key.to_ascii_lowercase().as_str() {
                "domain" => {
                    cookie.domain = value.trim_start_matches('.').to_string();
                    cookie.subdomains = true;
                }
                "path" => cookie.path = value.to_string(),
                "secure" => cookie.secure = true,
                "httponly" => cookie.http_only = true,
                "max-age" => max_age = value.parse::<i64>().ok(),
                "expires" => expires = http_date(value),
                _ => {}
            }
        }
        if !is_youtube(&cookie.domain) {
            return false;
        }
        let ends = max_age.map(|age| now + age).or(expires);
        if ends.is_some_and(|ends| ends <= now) {
            self.cookies.retain(|known| !known.is(&cookie));
        } else {
            cookie.expires = ends.unwrap_or(0);
            self.set(cookie);
        }
        true
    }
}

/// The cookie list a browser's DevTools `Storage.getCookies` answers with (its
/// `cookies` array), as the text of a Netscape cookie file that holds only
/// YouTube's cookies, by the same rule as a browser export. For the app's
/// sign-in view and the sign-in of `probe browser-sign-in`.
///
/// A cookie with a control character in any field is left out: a tab or a
/// line end would split its line in the file, and no real cookie has one. A
/// cookie that lasts as long as the browser session (`session`, or `expires`
/// -1) gets 0, as in a browser export.
pub(crate) fn netscape_from_devtools(cookies: &Value) -> String {
    let mut jar = Jar::default();
    for cookie in cookies.as_array().into_iter().flatten() {
        let text = |field: &str| cookie[field].as_str().unwrap_or_default();
        let flag = |field: &str| cookie[field].as_bool().unwrap_or(false);
        let (domain, path, name, value) = (text("domain"), text("path"), text("name"), text("value"));
        let breaks_a_line = [domain, path, name, value].iter().any(|field| field.chars().any(char::is_control));
        if !is_youtube(domain) || breaks_a_line {
            continue;
        }
        let expires = cookie["expires"].as_f64().unwrap_or(-1.0);
        jar.set(Cookie {
            domain: domain.trim_start_matches('.').to_string(),
            subdomains: domain.starts_with('.'),
            path: path.to_string(),
            secure: flag("secure"),
            expires: if flag("session") || expires <= 0.0 { 0 } else { expires as i64 },
            http_only: flag("httpOnly"),
            name: name.to_string(),
            value: value.to_string(),
        });
    }
    jar.to_netscape()
}

/// The date of a cookie's `Expires` in unix seconds, as in
/// `Tue, 28-Nov-2028 12:00:00 GMT`, with dashes or spaces. A date that cannot
/// be read is `None`: a cookie must not end because its date was misread.
fn http_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut day, mut month, mut year, mut clock) = (None, None, None, None);
    for word in text.split([' ', '-', ',']).filter(|word| !word.is_empty()) {
        if let Some((hours, rest)) = word.split_once(':') {
            let (minutes, seconds) = rest.split_once(':')?;
            let part = |text: &str| text.parse::<i64>().ok();
            clock = Some(part(hours)? * 3_600 + part(minutes)? * 60 + part(seconds)?);
        } else if let Ok(number) = word.parse::<i64>() {
            // A year of two digits is not guessed at.
            if word.len() <= 2 { day = Some(number) } else { year = Some(number) }
        } else if let Some(at) = MONTHS.iter().position(|name| word.to_ascii_lowercase().starts_with(name)) {
            month = Some(at as i64 + 1);
        }
    }
    Some(unix_date(year?, month?, day?)? + clock?)
}

/// The value of the `Authorization` header: one scheme for each cookie a
/// request can be signed with, as yt-dlp builds it. `None` when there is no
/// such cookie.
fn authorization(jar: &Jar, user_session_id: Option<&str>, timestamp: i64) -> Option<String> {
    let third_party = jar.value("__Secure-3PAPISID");
    let schemes = [
        ("SAPISIDHASH", jar.value("SAPISID").or(third_party)),
        ("SAPISID1PHASH", jar.value("__Secure-1PAPISID")),
        ("SAPISID3PHASH", third_party),
    ];
    let mut hashes = Vec::new();
    for (scheme, sapisid) in schemes {
        if let Some(sapisid) = sapisid {
            hashes.push(format!("{scheme} {}", sapisidhash(timestamp, sapisid, user_session_id)));
        }
    }
    (!hashes.is_empty()).then(|| hashes.join(" "))
}

/// A known user session id is hashed in, and the `_u` at the end says so.
fn sapisidhash(timestamp: i64, sapisid: &str, user_session_id: Option<&str>) -> String {
    let sha1 = |text: String| sha1_smol::Sha1::from(text).digest();
    match user_session_id {
        Some(user) => format!("{timestamp}_{}_u", sha1(format!("{user} {timestamp} {sapisid} {ORIGIN}"))),
        None => format!("{timestamp}_{}", sha1(format!("{timestamp} {sapisid} {ORIGIN}"))),
    }
}

/// What the home page says about whoever the cookies belong to. A signed
/// request needs it, and it is kept beside the cookies so that only a sign-in
/// has to ask for it.
pub(crate) struct Bootstrap {
    /// Which of the browser's signed-in accounts this is.
    session_index: String,
    user_session_id: Option<String>,
    /// Set when the user acts as a brand channel.
    delegated_session_id: Option<String>,
}

impl Bootstrap {
    /// For cookies whose home page has not been read: the browser's first
    /// account, and nothing else known.
    fn unknown() -> Self {
        Self { session_index: "0".to_string(), user_session_id: None, delegated_session_id: None }
    }

    fn to_json(&self) -> String {
        json!({
            "session_index": self.session_index,
            "user_session_id": self.user_session_id,
            "delegated_session_id": self.delegated_session_id
        })
        .to_string()
    }

    fn from_json(text: &str) -> Option<Self> {
        let stored: Value = serde_json::from_str(text).ok()?;
        let field = |name: &str| stored[name].as_str().map(str::to_string);
        Some(Self {
            session_index: field("session_index")?,
            user_session_id: field("user_session_id"),
            delegated_session_id: field("delegated_session_id"),
        })
    }
}

/// Reads the YouTube home page as it was served to the cookies of a sign-in.
/// Its `ytcfg.set({...})` blocks say whether YouTube took the cookies for a
/// signed-in user, and which.
pub(crate) fn parse_bootstrap(html: &str) -> Result<Bootstrap, String> {
    let (mut logged_in, mut session_index, mut datasync_id) = (None, None, None);
    let call = "ytcfg.set(";
    for (at, _) in html.match_indices("ytcfg.set({") {
        // The object ends where its JSON ends; what follows is script.
        let mut values = serde_json::Deserializer::from_str(&html[at + call.len()..]).into_iter::<Value>();
        let Some(Ok(config)) = values.next() else { continue };
        logged_in = logged_in.or(config["LOGGED_IN"].as_bool());
        session_index = session_index.or_else(|| match &config["SESSION_INDEX"] {
            Value::String(index) => Some(index.clone()),
            Value::Number(index) => Some(index.to_string()),
            _ => None,
        });
        datasync_id = datasync_id.or_else(|| config["DATASYNC_ID"].as_str().map(str::to_string));
    }
    match logged_in {
        Some(true) => {}
        Some(false) => return Err("YouTube did not accept this sign-in".to_string()),
        None => return Err("YouTube sent an unreadable answer".to_string()),
    }

    // `delegated||user` for a brand channel, `user||` for the user's own.
    let datasync_id = datasync_id.unwrap_or_default();
    let (first, second) = datasync_id.split_once("||").unwrap_or((&datasync_id, ""));
    let id = |text: &str| (!text.is_empty()).then(|| text.to_string());
    let (delegated_session_id, user_session_id) =
        if second.is_empty() { (None, id(first)) } else { (id(first), id(second)) };
    Ok(Bootstrap {
        session_index: session_index.unwrap_or_else(|| "0".to_string()),
        user_session_id,
        delegated_session_id,
    })
}

/// Whether `answer` is what YouTube shows someone who is not signed in: an
/// offer to sign in where the list would be. `items` is how many entries the
/// caller read from it; a page that has some is the user's own.
pub(crate) fn is_signed_out_page(answer: &Value, items: usize) -> bool {
    items == 0 && find(answer, "signInEndpoint").is_some()
}

/// What `client.rs` attaches to one signed request.
pub(crate) struct Credentials {
    /// Which sign-in these belong to. The answer's cookies go back with it,
    /// see [`Session::apply_response`].
    pub epoch: u64,
    /// The cookies for the host asked about, as one header value.
    pub cookies: String,
    pub authorization: String,
    pub auth_user: String,
    /// The brand channel the user acts as, when they do.
    pub page_id: Option<String>,
}

/// The session the app holds: Private, signed in, or signed in and ended.
///
/// Every method takes the lock, does its work and lets go; none is `async`,
/// so the lock is never held while a request is under way.
pub(crate) struct Session {
    inner: Mutex<Inner>,
}

struct Inner {
    state: SessionState,
    /// Goes up at every sign-in, sign-out and expiry. A request remembers the
    /// epoch it was signed in, and its answer is dropped when that has passed.
    epoch: u64,
    jar: Jar,
    bootstrap: Bootstrap,
    /// Where the session is stored; `None` for one that is not stored.
    folder: Option<PathBuf>,
}

impl Inner {
    fn expire(&mut self) {
        self.state = SessionState::Expired;
        self.epoch += 1;
        self.jar = Jar::default();
    }
}

impl Session {
    /// No session: Private.
    pub(crate) fn new() -> Self {
        Self::holding(SessionState::Private, Jar::default())
    }

    fn holding(state: SessionState, jar: Jar) -> Self {
        let inner = Inner { state, epoch: 0, jar, bootstrap: Bootstrap::unknown(), folder: None };
        Self { inner: Mutex::new(inner) }
    }

    /// The cookies of a browser export, as a session that is held in memory
    /// only. It is what the home page is asked with at sign-in; when YouTube
    /// accepts it, [`Session::adopt`] makes it the app's session.
    pub(crate) fn from_netscape(text: &str) -> Result<Self, String> {
        let jar = Jar::parse(text);
        if !jar.has_login() {
            return Err(NO_SIGN_IN.to_string());
        }
        Ok(Self::holding(SessionState::SignedIn, jar))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn state(&self) -> SessionState {
        self.lock().state
    }

    /// Completes a sign-in: `candidate`, whose home page gave `bootstrap`,
    /// becomes the session and is stored in `folder`. On an error nothing
    /// about the session in memory has changed.
    pub(crate) fn adopt(&self, candidate: Session, bootstrap: Bootstrap, folder: &Path) -> Result<(), String> {
        let candidate = candidate.inner.into_inner().unwrap_or_else(PoisonError::into_inner);
        let mut inner = self.lock();
        write_private(folder, COOKIE_FILE, &candidate.jar.to_netscape())
            .and_then(|()| write_private(folder, SIDECAR, &bootstrap.to_json()))
            .map_err(|_| "Could not save the YouTube session".to_string())?;
        *inner = Inner {
            state: SessionState::SignedIn,
            epoch: inner.epoch + 1,
            jar: candidate.jar,
            bootstrap,
            folder: Some(folder.to_path_buf()),
        };
        Ok(())
    }

    /// Picks up the session stored in `folder`, without asking YouTube
    /// anything. Without both files there is none, and nothing changes. A
    /// stored session whose sign-in cookies are gone is one that ended.
    pub(crate) fn load(&self, folder: &Path) -> SessionState {
        let cookies = std::fs::read_to_string(folder.join(COOKIE_FILE));
        let sidecar = std::fs::read_to_string(folder.join(SIDECAR)).ok().and_then(|text| Bootstrap::from_json(&text));
        let (Ok(cookies), Some(bootstrap)) = (cookies, sidecar) else { return self.state() };
        let jar = Jar::parse(&cookies);
        let mut inner = self.lock();
        *inner = Inner {
            state: SessionState::SignedIn,
            epoch: inner.epoch + 1,
            jar,
            bootstrap,
            folder: Some(folder.to_path_buf()),
        };
        if !inner.jar.has_login() {
            inner.expire();
        }
        inner.state
    }

    /// Back to Private: the cookies are dropped and the session folder is
    /// deleted. The session is gone from memory even when deleting fails.
    pub(crate) fn sign_out(&self) -> Result<(), String> {
        let mut inner = self.lock();
        let folder = inner.folder.take();
        *inner = Inner {
            state: SessionState::Private,
            epoch: inner.epoch + 1,
            jar: Jar::default(),
            bootstrap: Bootstrap::unknown(),
            folder: None,
        };
        let Some(folder) = folder else { return Ok(()) };
        delete_folder(&folder).map_err(|_| "Could not delete the YouTube session".to_string())
    }

    /// What a request to `host` is signed with. Only a signed-in session has
    /// anything to give: an expired one sends nothing.
    pub(crate) fn credentials(&self, host: &str, timestamp: i64) -> Result<Credentials, String> {
        let inner = self.lock();
        match inner.state {
            SessionState::SignedIn => {}
            SessionState::Private => return Err(NOT_SIGNED_IN.to_string()),
            SessionState::Expired => return Err(ENDED.to_string()),
        }
        let user_session_id = inner.bootstrap.user_session_id.as_deref();
        Ok(Credentials {
            epoch: inner.epoch,
            cookies: inner.jar.header(host),
            authorization: authorization(&inner.jar, user_session_id, timestamp).ok_or(NOT_SIGNED_IN)?,
            auth_user: inner.bootstrap.session_index.clone(),
            page_id: inner.bootstrap.delegated_session_id.clone(),
        })
    }

    /// Writes the signed-in session's cookies to `name` in `folder` as a
    /// Netscape cookie file that only the user can read: a copy for a helper
    /// program that has to ask YouTube as the user, which the caller deletes
    /// once the helper is done. Only a signed-in session has anything to
    /// write.
    pub(crate) fn export(&self, folder: &Path, name: &str) -> Result<PathBuf, String> {
        let inner = self.lock();
        match inner.state {
            SessionState::SignedIn => {}
            SessionState::Private => return Err(NOT_SIGNED_IN.to_string()),
            SessionState::Expired => return Err(ENDED.to_string()),
        }
        write_private(folder, name, &inner.jar.to_netscape())
            .map_err(|err| format!("Could not write the session for the helper: {err}"))?;
        Ok(folder.join(name))
    }

    /// Takes in the `Set-Cookie` lines of an answer from `host` to a request
    /// signed in `epoch`, and stores the result.
    ///
    /// The answer of a request made before a sign-out, or under another
    /// sign-in, is dropped: it must not bring the file back or put one
    /// account's cookies among another's. The file is written under the lock,
    /// so two answers at once are both in it afterwards.
    ///
    /// Returns whether this ended the session, which is when the answer took
    /// the sign-in cookies away.
    pub(crate) fn apply_response(&self, epoch: u64, host: &str, set_cookies: &[&str], now: i64) -> bool {
        let mut inner = self.lock();
        if inner.epoch != epoch || inner.state != SessionState::SignedIn {
            return false;
        }
        let mut changed = false;
        for line in set_cookies {
            changed |= inner.jar.apply(host, line, now);
        }
        if !changed {
            return false;
        }
        if let Some(folder) = &inner.folder {
            // When this fails the request it belongs to has still succeeded,
            // and memory is right; the next answer writes the file again.
            let _ = write_private(folder, COOKIE_FILE, &inner.jar.to_netscape());
        }
        if inner.jar.has_login() {
            return false;
        }
        inner.expire();
        true
    }

    /// Marks the session as ended, for a request signed in `epoch` that was
    /// answered with the page of someone signed out. The stored files stay:
    /// the next launch then meets the same answer, not a silent Private mode.
    /// Returns whether the session ended here.
    pub(crate) fn expire(&self, epoch: u64) -> bool {
        let mut inner = self.lock();
        if inner.epoch != epoch || inner.state != SessionState::SignedIn {
            return false;
        }
        inner.expire();
        true
    }
}

/// Writes `text` to `name` in `folder` by way of a temporary file beside it,
/// so that a reader never finds half a file. Only the user can read it.
fn write_private(folder: &Path, name: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let temporary = folder.join(format!("{name}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    // Windows renames a file only once it is closed.
    drop(file);
    std::fs::rename(&temporary, folder.join(name))
}

/// Deletes every file in `folder`, then the folder. It does not go into
/// folders below it: the path is the caller's, and a wrong one must not cost
/// a whole tree.
fn delete_folder(folder: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut deleted = Ok(());
    for entry in entries.flatten() {
        deleted = deleted.and(std::fs::remove_file(entry.path()));
    }
    deleted.and(std::fs::remove_dir(folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture_text;
    use std::sync::Barrier;

    /// A moment at which every cookie below is still good.
    const NOW: i64 = 1_800_000_000;

    const HOST: &str = "www.youtube.com";

    /// A cookie file as a browser extension exports it, with more in it than
    /// YouTube's cookies. Every value is made up.
    const EXPORT: &str = "# Netscape HTTP Cookie File\n\
# https://curl.se/docs/http-cookies.html\n\
\n\
.youtube.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tabcSAPISID\n\
.youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-1PAPISID\tabc1PAPISID\n\
.youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-3PAPISID\tabc3PAPISID\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\tLOGIN_INFO\tmade-up-login\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-1PSIDTS\tmade-up-old\n\
.google.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tgoogle-value\n\
#HttpOnly_.google.com\tTRUE\t/\tTRUE\t1859025600\tSID\tgoogle-sid\n\
.notyoutube.com\tTRUE\t/\tFALSE\t0\tLOGIN_INFO\timpostor\n\
example.org\tFALSE\t/\tFALSE\t0\tsession\telsewhere\n\
broken line\n\
.youtube.com\tTRUE\t/\n";

    /// What of [`EXPORT`] is YouTube's.
    const KEPT: &str = "# Netscape HTTP Cookie File\n\
.youtube.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tabcSAPISID\n\
.youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-1PAPISID\tabc1PAPISID\n\
.youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-3PAPISID\tabc3PAPISID\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\tLOGIN_INFO\tmade-up-login\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-1PSIDTS\tmade-up-old\n";

    /// The hashes of [`EXPORT`]'s cookies at 1700000000 for the user session
    /// id of [`bootstrap`], each from `printf '%s' '<text>' | sha1sum`.
    const SIGNED_AS_USER: &str = "SAPISIDHASH 1700000000_76eb457617531e62ee6dff13d5434dfbfb4dbfa5_u \
SAPISID1PHASH 1700000000_92fbf89a3e46b5fe292eda8d506b68c836bab468_u \
SAPISID3PHASH 1700000000_898be6c615e322770fcdc5dd5d0a8a799ff7f1d6_u";

    fn bootstrap() -> Bootstrap {
        Bootstrap {
            session_index: "0".into(),
            user_session_id: Some("112233445566778899001".into()),
            delegated_session_id: None,
        }
    }

    /// A folder of one test's own, removed when the test ends either way.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            let path = std::env::temp_dir().join(format!("unlisted-session-{}-{test}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        /// Where the session goes: a folder that does not exist yet.
        fn session(&self) -> PathBuf {
            self.0.join("session")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sign_in(session: &Session, cookies: &str, bootstrap: Bootstrap, folder: &Path) {
        let candidate = Session::from_netscape(cookies).expect("cookies with a sign-in");
        session.adopt(candidate, bootstrap, folder).expect("a stored session");
    }

    fn signed_in(folder: &Path) -> Session {
        let session = Session::new();
        sign_in(&session, EXPORT, bootstrap(), folder);
        session
    }

    fn credentials(session: &Session) -> Credentials {
        session.credentials(HOST, 1_700_000_000).expect("a signed-in session")
    }

    fn cookie_file(folder: &Path) -> String {
        std::fs::read_to_string(folder.join("cookies.txt")).expect("the session file")
    }

    /// The plan's vector, which is tubetui's too: a hash made outside this code.
    #[test]
    fn hashes_a_sapisid_as_the_web_client_does() {
        let jar = Jar::parse(".youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tabcSAPISID\n");
        assert_eq!(
            authorization(&jar, None, 1_700_000_000).as_deref(),
            Some("SAPISIDHASH 1700000000_b4d59c573190b5106be035dd4b3e304f7edd9c46")
        );
        assert_eq!(authorization(&Jar::default(), None, 1_700_000_000), None);
    }

    #[test]
    fn signs_with_every_sapisid_cookie_there_is() {
        let jar = Jar::parse(EXPORT);
        assert_eq!(
            authorization(&jar, None, 1_700_000_000).as_deref(),
            Some(
                "SAPISIDHASH 1700000000_b4d59c573190b5106be035dd4b3e304f7edd9c46 \
                 SAPISID1PHASH 1700000000_a7049afd80253bb5fcef253d3b795e707d39d52b \
                 SAPISID3PHASH 1700000000_e531d902fd936ee088fcaec453f3d3a788095e23"
            )
        );
        // A known user session id is hashed in, and each hash says so.
        assert_eq!(authorization(&jar, Some("112233445566778899001"), 1_700_000_000).as_deref(), Some(SIGNED_AS_USER));

        // Without `SAPISID` the third-party cookie stands in for it.
        let third_party = Jar::parse(".youtube.com\tTRUE\t/\tTRUE\t0\t__Secure-3PAPISID\tabcSAPISID\n");
        assert_eq!(
            authorization(&third_party, None, 1_700_000_000).as_deref(),
            Some(
                "SAPISIDHASH 1700000000_b4d59c573190b5106be035dd4b3e304f7edd9c46 \
                 SAPISID3PHASH 1700000000_b4d59c573190b5106be035dd4b3e304f7edd9c46"
            )
        );
    }

    #[test]
    fn keeps_youtube_cookies_only() {
        let jar = Jar::parse(EXPORT);
        assert_eq!(jar.to_netscape(), KEPT);
        // Not the cookie of the same name that belongs to google.com.
        assert_eq!(jar.value("SAPISID"), Some("abcSAPISID"));
        // The same file with Windows line ends.
        assert_eq!(Jar::parse(&EXPORT.replace('\n', "\r\n")).to_netscape(), KEPT);
    }

    #[test]
    fn a_domain_that_ends_in_youtube_com_is_not_youtube() {
        for domain in ["youtube.com", ".youtube.com", "www.youtube.com", "s.youtube.com"] {
            assert!(is_youtube(domain), "{domain}");
        }
        for domain in ["notyoutube.com", ".notyoutube.com", "youtube.com.example.org", "google.com", "com", ""] {
            assert!(!is_youtube(domain), "{domain}");
        }
    }

    #[test]
    fn sends_a_cookie_only_to_the_hosts_it_is_for() {
        let jar = Jar::parse(
            ".youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tabcSAPISID\n\
             www.youtube.com\tFALSE\t/\tTRUE\t0\tHOSTONLY\tw\n\
             music.youtube.com\tFALSE\t/\tTRUE\t0\tMUSIC\tm\n",
        );
        assert_eq!(jar.header("www.youtube.com"), "SAPISID=abcSAPISID; HOSTONLY=w");
        assert_eq!(jar.header("s.youtube.com"), "SAPISID=abcSAPISID");
    }

    #[test]
    fn refuses_input_without_a_sign_in() {
        let refused = |cookies: &str| Session::from_netscape(cookies).err();
        let without = |names: &[&str]| {
            let kept = EXPORT.lines().filter(|line| !names.iter().any(|name| line.contains(&format!("\t{name}\t"))));
            kept.collect::<Vec<_>>().join("\n")
        };
        assert!(refused(EXPORT).is_none());

        let error = Some("This file has no YouTube sign-in");
        assert_eq!(refused(&without(&["LOGIN_INFO"])).as_deref(), error);
        assert_eq!(refused(&without(&["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"])).as_deref(), error);
        assert_eq!(refused("").as_deref(), error);
        // A sign-in to Google that is not one to YouTube.
        assert_eq!(refused(&EXPORT.replace(".youtube.com", ".google.com")).as_deref(), error);

        // Any one of the three cookies a request can be signed with will do.
        assert!(refused(&without(&["SAPISID", "__Secure-1PAPISID"])).is_none());
        assert!(refused(&without(&["SAPISID", "__Secure-3PAPISID"])).is_none());
    }

    #[test]
    fn the_session_file_holds_youtube_cookies_only() {
        let folder = Folder::new("file");
        let session = signed_in(&folder.session());
        assert_eq!(session.state(), SessionState::SignedIn);
        assert_eq!(cookie_file(&folder.session()), KEPT);

        let sidecar = std::fs::read_to_string(folder.session().join("session.json")).expect("the sidecar");
        assert_eq!(
            serde_json::from_str::<Value>(&sidecar).expect("json"),
            json!({ "session_index": "0", "user_session_id": "112233445566778899001", "delegated_session_id": null })
        );

        // Nothing else is left there: no temporary file, no copy of the export.
        let mut names: Vec<String> = std::fs::read_dir(folder.session())
            .expect("the session folder")
            .map(|entry| entry.expect("an entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["cookies.txt", "session.json"]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                std::fs::metadata(folder.session().join("cookies.txt")).expect("the session file").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_signed_in_session_writes_a_private_copy_of_its_cookies_for_a_helper() {
        let folder = Folder::new("export");
        let session = signed_in(&folder.session());
        let copy = session.export(&folder.session(), "helper.txt").expect("a copy");
        assert_eq!(copy, folder.session().join("helper.txt"));
        assert_eq!(std::fs::read_to_string(&copy).expect("the copy"), KEPT);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).expect("the copy").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_session_that_is_not_signed_in_writes_no_copy() {
        let folder = Folder::new("export-private");
        let session = Session::new();
        assert_eq!(session.export(&folder.session(), "helper.txt").err().as_deref(), Some(NOT_SIGNED_IN));
        assert!(!folder.session().join("helper.txt").exists());
    }

    #[test]
    fn a_refreshed_cookie_replaces_the_stored_one_on_disk() {
        let folder = Folder::new("refresh");
        let session = signed_in(&folder.session());
        let epoch = credentials(&session).epoch;

        let line = "__Secure-1PSIDTS=made-up-new; Domain=.youtube.com; Expires=Sun, 06-Jun-2027 08:49:37 GMT; \
                    Path=/; Secure; HttpOnly; Priority=HIGH; SameParty";
        // A cookie for another site is not taken in, whoever sends it.
        let foreign = "NID=made-up; Domain=.google.com; Path=/; Secure";
        assert!(!session.apply_response(epoch, HOST, &[line, foreign], NOW));

        let expected =
            KEPT.replace("1859025600\t__Secure-1PSIDTS\tmade-up-old", "1812271777\t__Secure-1PSIDTS\tmade-up-new");
        assert_eq!(cookie_file(&folder.session()), expected);
        let sent = credentials(&session).cookies;
        assert!(sent.contains("__Secure-1PSIDTS=made-up-new"), "{sent}");
        assert!(!sent.contains("made-up-old"), "{sent}");
        assert_eq!(session.state(), SessionState::SignedIn);
    }

    #[test]
    fn a_late_answer_does_not_recreate_the_file_after_sign_out() {
        let folder = Folder::new("late-sign-out");
        let session = signed_in(&folder.session());
        let epoch = credentials(&session).epoch;

        session.sign_out().expect("signed out");
        assert!(!folder.session().exists());

        assert!(!session.apply_response(
            epoch,
            HOST,
            &["__Secure-1PSIDTS=made-up-late; Domain=.youtube.com; Path=/"],
            NOW
        ));
        assert!(!folder.session().exists());
        assert_eq!(session.state(), SessionState::Private);
    }

    #[test]
    fn a_late_answer_does_not_reach_the_next_sign_in() {
        let folder = Folder::new("late-next");
        let session = signed_in(&folder.session());
        let first = credentials(&session).epoch;

        // Someone else signs in. Their cookies have the same names.
        let theirs = EXPORT.replace("made-up-", "second-");
        sign_in(&session, &theirs, bootstrap(), &folder.session());
        let second = credentials(&session).epoch;
        assert_ne!(first, second);

        let late = "__Secure-1PSIDTS=made-up-late; Domain=.youtube.com; Path=/";
        assert!(!session.apply_response(first, HOST, &[late], NOW));
        assert_eq!(cookie_file(&folder.session()), KEPT.replace("made-up-", "second-"));
        assert!(!credentials(&session).cookies.contains("made-up-late"));

        // Nor can the first account's answer end the second one's session.
        assert!(!session.expire(first));
        assert_eq!(session.state(), SessionState::SignedIn);
    }

    #[test]
    fn two_answers_at_once_both_reach_the_file() {
        let folder = Folder::new("at-once");
        let session = signed_in(&folder.session());
        let epoch = credentials(&session).epoch;

        let lines = [
            "__Secure-1PSIDTS=made-up-first; Domain=.youtube.com; Path=/; Secure; HttpOnly",
            "__Secure-3PSIDTS=made-up-second; Domain=.youtube.com; Path=/; Secure; HttpOnly",
        ];
        let (start, session_ref) = (Barrier::new(lines.len()), &session);
        std::thread::scope(|scope| {
            for line in lines {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    session_ref.apply_response(epoch, HOST, &[line], NOW);
                });
            }
        });

        let file = cookie_file(&folder.session());
        assert!(file.contains("\t__Secure-1PSIDTS\tmade-up-first\n"), "{file}");
        assert!(file.contains("\t__Secure-3PSIDTS\tmade-up-second\n"), "{file}");
        assert_eq!(file.lines().count(), KEPT.lines().count() + 1);
    }

    /// The page is written by hand in the shape of the one YouTube shows
    /// someone who is not signed in where their subscriptions would be.
    #[test]
    fn a_sign_in_page_ends_the_session() {
        let page = json!({ "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
            "sectionListRenderer": { "contents": [{ "itemSectionRenderer": { "contents": [{ "backgroundPromoRenderer": {
                "title": { "simpleText": "Don't miss new videos" },
                "button": { "buttonRenderer": { "navigationEndpoint": { "signInEndpoint": { "nextEndpoint": {} } } } }
            } }] } }] }
        } } }] } } });
        assert!(is_signed_out_page(&page, 0));
        // A page with entries is the user's own, whatever else is on it.
        assert!(!is_signed_out_page(&page, 3));
        // An empty list that offers no sign-in is only empty.
        assert!(!is_signed_out_page(&json!({ "contents": {} }), 0));

        let folder = Folder::new("ended");
        let session = signed_in(&folder.session());
        let epoch = credentials(&session).epoch;
        assert!(session.expire(epoch));
        assert_eq!(session.state(), SessionState::Expired);
        // An expired session gives a request nothing to carry.
        assert_eq!(session.credentials(HOST, NOW).err().as_deref(), Some("Your YouTube session ended. Sign in again."));
        // And an answer to a request from before changes nothing any more.
        assert!(!session.apply_response(
            epoch,
            HOST,
            &["__Secure-1PSIDTS=made-up-late; Domain=.youtube.com; Path=/"],
            NOW
        ));
        assert_eq!(cookie_file(&folder.session()), KEPT);
    }

    #[test]
    fn losing_login_info_ends_the_session() {
        let folder = Folder::new("login-gone");
        let session = signed_in(&folder.session());
        let epoch = credentials(&session).epoch;

        let gone = "LOGIN_INFO=; Domain=.youtube.com; Expires=Mon, 01-Jan-1990 00:00:00 GMT; Path=/; Secure; HttpOnly";
        assert!(session.apply_response(epoch, HOST, &[gone], NOW));
        assert_eq!(session.state(), SessionState::Expired);
        assert!(session.credentials(HOST, NOW).is_err());
        assert!(!cookie_file(&folder.session()).contains("LOGIN_INFO"));

        // The next launch finds a session that ended, not no session.
        assert_eq!(Session::new().load(&folder.session()), SessionState::Expired);
    }

    #[test]
    fn reads_what_a_set_cookie_line_says() {
        let mut jar = Jar::parse(KEPT);
        // No `Domain`: for the host that answered only. `Max-Age` counts from now.
        assert!(jar.apply(HOST, "YSC=made-up; Path=/; Secure; HttpOnly; Max-Age=3600", NOW));
        assert!(jar.to_netscape().ends_with("#HttpOnly_www.youtube.com\tFALSE\t/\tTRUE\t1800003600\tYSC\tmade-up\n"));
        // No date at all: it lasts as long as the browser session.
        assert!(jar.apply(HOST, "PREF=f6=40000000; Domain=youtube.com", NOW));
        assert!(jar.to_netscape().ends_with(".youtube.com\tTRUE\t/\tFALSE\t0\tPREF\tf6=40000000\n"));
        // `Max-Age=0` takes a cookie away.
        assert!(jar.apply(HOST, "PREF=; Domain=youtube.com; Max-Age=0", NOW));
        assert!(jar.apply(HOST, "YSC=; Max-Age=0", NOW));
        assert_eq!(jar.to_netscape(), KEPT);
        // Neither a cookie nor ours to keep.
        assert!(!jar.apply(HOST, "Secure", NOW));
        assert!(!jar.apply("example.org", "YSC=made-up; Path=/", NOW));
        assert_eq!(jar.to_netscape(), KEPT);
    }

    /// Expected values are from `date -u -d '<date>' +%s`.
    #[test]
    fn reads_cookie_dates() {
        assert_eq!(http_date("Tue, 28-Nov-2028 12:00:00 GMT"), Some(1_859_025_600));
        assert_eq!(http_date("Sun, 06 Jun 2027 08:49:37 GMT"), Some(1_812_271_777));
        assert_eq!(http_date("Mon, 01-Jan-1990 00:00:00 GMT"), Some(631_152_000));
        // A date that cannot be read is no date, never one in the past.
        assert_eq!(http_date("Tue, 28-Nov-28 12:00:00 GMT"), None);
        assert_eq!(http_date("soon"), None);
    }

    #[test]
    fn sign_out_leaves_no_file() {
        let folder = Folder::new("sign-out");
        let session = signed_in(&folder.session());
        // Whatever else was put beside the session goes with it.
        std::fs::write(folder.session().join("export.txt"), "left behind").expect("a file");

        session.sign_out().expect("signed out");
        assert!(!folder.session().exists());
        assert_eq!(session.state(), SessionState::Private);
        assert_eq!(session.credentials(HOST, NOW).err().as_deref(), Some("Not signed in to YouTube"));
        // Signing out with nothing left to delete is not a failure.
        assert!(session.sign_out().is_ok());
    }

    /// Nothing in `load` can reach the network: it reads two files.
    #[test]
    fn loads_a_stored_session_without_asking_youtube() {
        let folder = Folder::new("load");
        let brand = Bootstrap {
            session_index: "1".into(),
            user_session_id: Some("112233445566778899001".into()),
            delegated_session_id: Some("109000000000000000002".into()),
        };
        sign_in(&Session::new(), EXPORT, brand, &folder.session());

        let session = Session::new();
        assert_eq!(session.state(), SessionState::Private);
        assert_eq!(session.load(&folder.session()), SessionState::SignedIn);
        assert_eq!(session.state(), SessionState::SignedIn);

        let loaded = credentials(&session);
        assert_eq!(
            loaded.cookies,
            "SAPISID=abcSAPISID; __Secure-1PAPISID=abc1PAPISID; __Secure-3PAPISID=abc3PAPISID; \
             LOGIN_INFO=made-up-login; __Secure-1PSIDTS=made-up-old"
        );
        assert_eq!(loaded.authorization, SIGNED_AS_USER);
        assert_eq!(loaded.auth_user, "1");
        assert_eq!(loaded.page_id.as_deref(), Some("109000000000000000002"));

        // A loaded session keeps its file up to date like one just signed in.
        session.apply_response(loaded.epoch, HOST, &["__Secure-1PSIDTS=made-up-new; Domain=.youtube.com; Path=/"], NOW);
        assert!(cookie_file(&folder.session()).contains("\t__Secure-1PSIDTS\tmade-up-new\n"));

        // Half a session is none, and so is no folder.
        std::fs::remove_file(folder.session().join("session.json")).expect("the sidecar");
        assert_eq!(Session::new().load(&folder.session()), SessionState::Private);
        assert_eq!(Session::new().load(&folder.0.join("missing")), SessionState::Private);
    }

    /// The page is written by hand, with made-up ids.
    #[test]
    fn reads_the_bootstrap_values_from_the_home_page() {
        let html = fixture_text("bootstrap.html");
        let found = parse_bootstrap(&html).expect("a signed-in page");
        assert_eq!(found.session_index, "0");
        assert_eq!(found.user_session_id.as_deref(), Some("108000000000000000001"));
        assert_eq!(found.delegated_session_id, None);

        // A brand channel: its own id comes first, the user's second.
        let brand = html.replace("108000000000000000001||", "109000000000000000002||108000000000000000001");
        let found = parse_bootstrap(&brand).expect("a signed-in page");
        assert_eq!(found.user_session_id.as_deref(), Some("108000000000000000001"));
        assert_eq!(found.delegated_session_id.as_deref(), Some("109000000000000000002"));

        // The second of the browser's accounts, with the index as a number.
        let second = html.replace(r#""SESSION_INDEX":"0""#, r#""SESSION_INDEX":1"#);
        assert_eq!(parse_bootstrap(&second).expect("a signed-in page").session_index, "1");

        // Cookies YouTube no longer accepts get the page of someone signed out.
        let signed_out = html.replace(r#""LOGGED_IN":true"#, r#""LOGGED_IN":false"#);
        assert_eq!(parse_bootstrap(&signed_out).err().as_deref(), Some("YouTube did not accept this sign-in"));
        assert_eq!(parse_bootstrap("<html></html>").err().as_deref(), Some("YouTube sent an unreadable answer"));
    }

    /// One cookie of a `Storage.getCookies` answer, written by hand in the
    /// shape DevTools gives it. Every value is made up.
    fn devtools_cookie(domain: &str, name: &str, value: &str, expires: f64, session: bool, http_only: bool) -> Value {
        json!({
            "name": name, "value": value, "domain": domain, "path": "/", "expires": expires,
            "size": name.len() + value.len(), "httpOnly": http_only, "secure": true, "session": session,
            "sameSite": "None", "priority": "High", "sourceScheme": "Secure", "sourcePort": 443
        })
    }

    /// A browser just signed in to YouTube through Google: YouTube's sign-in
    /// cookies, two that last the browser session, and other sites' cookies,
    /// look-alikes of YouTube's domain among them.
    fn devtools_sign_in() -> Vec<Value> {
        let lasting =
            |domain: &str, name: &str, value: &str| devtools_cookie(domain, name, value, 1859025600.25, false, false);
        vec![
            lasting(".youtube.com", "SAPISID", "fake-sapisid"),
            lasting(".youtube.com", "__Secure-1PAPISID", "fake-1papisid"),
            lasting(".youtube.com", "__Secure-3PAPISID", "fake-3papisid"),
            devtools_cookie(".youtube.com", "LOGIN_INFO", "fake-login-info", 1859025600.0, false, true),
            devtools_cookie("www.youtube.com", "YSC", "fake-ysc", -1.0, true, true),
            // Marked as lasting the browser session, whatever its date says.
            devtools_cookie(".youtube.com", "PREF", "fake-pref", 1859025600.0, true, false),
            lasting(".google.com", "SAPISID", "fake-google-sapisid"),
            lasting("accounts.google.com", "LSID", "fake-lsid"),
            lasting(".notyoutube.com", "LOGIN_INFO", "fake-impostor"),
            lasting("youtube.com.evil.example", "LOGIN_INFO", "fake-evil"),
        ]
    }

    #[test]
    fn a_devtools_cookie_list_becomes_a_youtube_sign_in() {
        let text = netscape_from_devtools(&Value::Array(devtools_sign_in()));
        assert_eq!(
            text,
            "# Netscape HTTP Cookie File\n\
             .youtube.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tfake-sapisid\n\
             .youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-1PAPISID\tfake-1papisid\n\
             .youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-3PAPISID\tfake-3papisid\n\
             #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\tLOGIN_INFO\tfake-login-info\n\
             #HttpOnly_www.youtube.com\tFALSE\t/\tTRUE\t0\tYSC\tfake-ysc\n\
             .youtube.com\tTRUE\t/\tTRUE\t0\tPREF\tfake-pref\n"
        );
        assert!(Session::from_netscape(&text).is_ok());

        // Stored and loaded again, the session-long cookies are still sent.
        let folder = Folder::new("devtools");
        sign_in(&Session::new(), &text, bootstrap(), &folder.session());
        let session = Session::new();
        assert_eq!(session.load(&folder.session()), SessionState::SignedIn);
        assert_eq!(
            credentials(&session).cookies,
            "SAPISID=fake-sapisid; __Secure-1PAPISID=fake-1papisid; __Secure-3PAPISID=fake-3papisid; \
             LOGIN_INFO=fake-login-info; YSC=fake-ysc; PREF=fake-pref"
        );
    }

    #[test]
    fn a_devtools_cookie_list_without_a_login_is_not_a_sign_in() {
        let mut cookies = devtools_sign_in();
        cookies.retain(|cookie| cookie["name"] != "LOGIN_INFO");
        let text = netscape_from_devtools(&Value::Array(cookies));
        assert_eq!(text.lines().count(), 6);
        assert_eq!(Session::from_netscape(&text).err().as_deref(), Some("This file has no YouTube sign-in"));

        // Before the sign-in: Google's cookies only, or none at all.
        let google = vec![devtools_cookie(".google.com", "LOGIN_INFO", "fake", 1859025600.0, false, true)];
        assert_eq!(netscape_from_devtools(&Value::Array(google)), "# Netscape HTTP Cookie File\n");
        assert_eq!(netscape_from_devtools(&json!([])), "# Netscape HTTP Cookie File\n");
        assert_eq!(netscape_from_devtools(&json!(null)), "# Netscape HTTP Cookie File\n");
    }

    /// A value with a line end in it could otherwise add a line of its own to
    /// the file: here, a `LOGIN_INFO` that YouTube never set.
    #[test]
    fn a_control_character_cannot_break_a_cookie_line() {
        let cookie = |name: &str, value: &str| devtools_cookie(".youtube.com", name, value, 1859025600.0, false, false);
        let cookies = json!([
            cookie("SAPISID", "fake-sapisid"),
            cookie("NID", "fake\n.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tfake-injected"),
            cookie("TAB", "fake\tvalue"),
            cookie("CR", "fake\rvalue"),
            cookie("NAME\tWITH_TAB", "fake"),
            devtools_cookie(".youtube.com\n", "LOGIN_INFO", "fake", 1859025600.0, false, false),
        ]);
        let text = netscape_from_devtools(&cookies);
        assert_eq!(
            text,
            "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tfake-sapisid\n"
        );
        assert!(Session::from_netscape(&text).is_err());
    }

    /// What can be printed ends up in a log sooner or later.
    #[test]
    fn nothing_here_can_be_printed_or_serialized() {
        let source = include_str!("session.rs");
        let code = &source[..source.find("#[cfg(test)]").expect("the tests")];
        for word in ["Debug", "Display", "Serialize"] {
            assert!(!code.contains(word), "{word}");
        }
    }
}
