//! Signing in to YouTube inside Unlisted's own window.
//!
//! The Account card opens Google's sign-in page in an Edge WebView2 placed
//! over the content area. The view has a profile folder of its own inside the
//! session folder, never the user's Edge profile. Once the view's cookies hold
//! a YouTube sign-in, they go to [`unlisted_youtube::YouTube::sign_in`], which
//! keeps youtube.com's cookies only, and the view and its profile folder are
//! removed.
//!
//! Nothing here prints, logs or formats a cookie: [`ViewCookie`] cannot be
//! printed, and the errors say what failed without what was read.

use unlisted_youtube::{SessionState, browser_sign_in};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Google's sign-in for YouTube. A completed sign-in continues to YouTube's
/// home page, in the view.
pub const SIGN_IN_URL: &str =
    "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fwww.youtube.com%2F";

/// The address whose cookies are read: the one the session is used for.
const COOKIE_URL: &str = "https://www.youtube.com";

/// How often the view's cookies are read.
pub const POLL: Duration = Duration::from_secs(2);
/// How long after the first sign-in is seen the cookies are read once more,
/// while YouTube's home page loads and sets what it sets.
pub const SETTLE: Duration = Duration::from_secs(3);
/// The view closes when no sign-in has appeared in this time.
pub const LIMIT: Duration = Duration::from_secs(10 * 60);

/// The name of the view's profile folder inside the session folder.
const PROFILE: &str = "view-profile";

/// `%LOCALAPPDATA%\Unlisted\session`, which does not roam. Sign-in is refused
/// when `LOCALAPPDATA` is not an absolute folder: a relative one would put the
/// session wherever the app happened to start.
pub fn session_folder(local_app_data: Option<&OsStr>) -> Result<PathBuf, String> {
    match local_app_data.map(Path::new) {
        Some(base) if base.is_absolute() => Ok(base.join("Unlisted").join("session")),
        _ => Err("Signing in needs a per-user folder for the session (LOCALAPPDATA), and this \
                  Windows account has none."
            .to_string()),
    }
}

/// The sign-in view's own browser profile.
pub fn view_profile(session: &Path) -> PathBuf {
    session.join(PROFILE)
}

/// Deletes the view's profile folder and everything in it. Any path other
/// than the profile folder directly inside `session` is refused: this deletes
/// a whole tree, so a wrong path must not reach it.
///
/// The session folder goes too when nothing else is in it: the view made it,
/// and a sign-in that did not happen leaves no trace. A stored session keeps
/// it, since `remove_dir` deletes empty folders only.
pub fn remove_view_profile(session: &Path, profile: &Path) -> Result<(), String> {
    is_view_profile(session, profile)?;
    delete(profile)?;
    let _ = std::fs::remove_dir(session);
    Ok(())
}

fn is_view_profile(session: &Path, profile: &Path) -> Result<(), String> {
    if !session.is_absolute() || profile.parent() != Some(session) || profile.file_name() != Some(OsStr::new(PROFILE))
    {
        return Err(format!("Refused to delete {}: it is not the sign-in view's profile folder.", profile.display()));
    }
    Ok(())
}

fn delete(profile: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(profile) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(format!(
            "Could not delete {}. It holds the signed-in browser profile of the sign-in view: \
             delete it by hand.",
            profile.display()
        )),
    }
}

/// [`remove_view_profile`], tried for about five seconds: WebView2's
/// processes let go of their files a little after the view is closed. It
/// sleeps, so it runs off the UI thread, or at launch and exit.
pub fn remove_view_profile_patiently(session: &Path, profile: &Path) -> Result<(), String> {
    is_view_profile(session, profile)?;
    for _ in 0..20 {
        if delete(profile).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    remove_view_profile(session, profile)
}

/// One cookie of the view, with the fields a browser's DevTools gives it.
/// The domain is as WebView2 has it, with its leading dot: that dot is what
/// says the hosts under the domain get the cookie too.
pub struct ViewCookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    /// Unix seconds; -1 for a cookie that lasts the browser session.
    pub expires: f64,
    pub session: bool,
    pub secure: bool,
    pub http_only: bool,
}

/// The view's cookies in the shape of a DevTools `Storage.getCookies` list,
/// which the core turns into a cookie file.
fn devtools_list(cookies: &[ViewCookie]) -> Value {
    let list = cookies.iter().map(|cookie| {
        json!({
            "name": cookie.name, "value": cookie.value, "domain": cookie.domain, "path": cookie.path,
            "expires": cookie.expires, "session": cookie.session, "secure": cookie.secure,
            "httpOnly": cookie.http_only,
        })
    });
    Value::Array(list.collect())
}

/// The view's cookies as the text of a Netscape cookie file with YouTube's
/// cookies only.
pub fn cookies_txt(cookies: &[ViewCookie]) -> String {
    browser_sign_in::cookies_txt(&devtools_list(cookies))
}

/// The host and path of an address, for a timing line: the query of a
/// sign-in page can carry things that belong to the person.
pub fn page_label(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    rest[..end].to_string()
}

/// What the Account card says and offers.
pub struct AccountCard {
    pub mode: &'static str,
    pub lines: Vec<&'static str>,
    /// The label of the button that opens the sign-in view.
    pub sign_in: Option<&'static str>,
    pub sign_out: bool,
}

/// What signing in brings into the library, and the promise that it only adds.
const IMPORTS: &str = "While you are signed in, Unlisted brings your subscriptions, Watch later, liked \
                       videos, playlists and watch history into its library: after you sign in, then \
                       at launch once twelve hours have passed. It only adds. Nothing you have here is \
                       changed or removed, and nothing you removed here comes back.";

const STAYS_VALID: &str = "Signing out deletes the session from this computer. It stays valid at Google \
                           until you remove it from the devices listed in your Google account.";

pub fn account_card(state: SessionState, available: bool) -> AccountCard {
    if !available {
        return AccountCard {
            mode: "Private",
            lines: vec!["Signing in to YouTube is not available on this platform yet."],
            sign_in: None,
            sign_out: false,
        };
    }
    match state {
        SessionState::Private => AccountCard {
            mode: "Private",
            lines: vec![
                "Signing in is optional. Without it Unlisted works as it does now, and nothing it \
                 sends says who you are.",
                "While you are signed in, Google sees what you watch.",
                "Using your Google account with a third-party app such as Unlisted carries a risk \
                 to that account: Google may restrict an account it sees used this way.",
                "Google's sign-in page opens inside Unlisted. Once you are signed in, Unlisted reads \
                 the YouTube cookies from that page and keeps them on this computer only.",
                IMPORTS,
            ],
            sign_in: Some("Sign in to YouTube"),
            sign_out: false,
        },
        SessionState::SignedIn => AccountCard {
            mode: "Signed in",
            lines: vec![IMPORTS, STAYS_VALID],
            sign_in: None,
            sign_out: true,
        },
        SessionState::Expired => AccountCard {
            mode: "Signed in, but the session has expired",
            lines: vec!["YouTube no longer accepts this session. Sign in again, or sign out.", IMPORTS, STAYS_VALID],
            sign_in: Some("Sign in again"),
            sign_out: true,
        },
    }
}

#[cfg(windows)]
pub use view::View;

/// The WebView2 itself. It is created and driven on the UI thread: WebView2
/// calls back through the window's message loop.
#[cfg(windows)]
mod view {
    use super::{COOKIE_URL, SIGN_IN_URL, ViewCookie};
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::mpsc;
    use webview2_com::GetCookiesCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_2, ICoreWebView2Cookie, ICoreWebView2CookieList};
    use windows_core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::raw_window_handle::HasWindowHandle;
    use wry::{PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

    pub struct View {
        webview: WebView,
        // The view was built with it; it lives as long as the view.
        _context: WebContext,
        /// The page the view last finished loading, until it is taken.
        loaded: Rc<RefCell<Option<String>>>,
    }

    /// A rectangle of the parent window's client area in physical pixels:
    /// left, top, width, height.
    fn rect([x, y, width, height]: [i32; 4]) -> Rect {
        Rect {
            position: PhysicalPosition::new(x, y).into(),
            size: PhysicalSize::new(width.max(1) as u32, height.max(1) as u32).into(),
        }
    }

    impl View {
        /// A view on the sign-in page, as a child of `parent` at `bounds`,
        /// with `profile` as its user data folder. The user agent is
        /// WebView2's own.
        pub fn open(parent: &impl HasWindowHandle, bounds: [i32; 4], profile: &Path) -> Result<View, String> {
            std::fs::create_dir_all(profile).map_err(|_| format!("Could not create {}", profile.display()))?;
            let mut context = WebContext::new(Some(profile.to_path_buf()));
            let loaded = Rc::new(RefCell::new(None));
            let seen = loaded.clone();
            let webview = WebViewBuilder::new_with_web_context(&mut context)
                .with_url(SIGN_IN_URL)
                .with_bounds(rect(bounds))
                .with_focused(true)
                .with_on_page_load_handler(move |event, url| {
                    if matches!(event, PageLoadEvent::Finished) {
                        *seen.borrow_mut() = Some(url);
                    }
                })
                .build_as_child(parent)
                .map_err(|error| error.to_string())?;
            Ok(View { webview, _context: context, loaded })
        }

        pub fn set_bounds(&self, bounds: [i32; 4]) {
            let _ = self.webview.set_bounds(rect(bounds));
        }

        /// The address of the page that finished loading since the last call.
        pub fn take_loaded(&self) -> Option<String> {
            self.loaded.borrow_mut().take()
        }

        /// Gives the keyboard back to the app's window, before the view goes.
        pub fn release_focus(&self) {
            let _ = self.webview.focus_parent();
        }

        /// The cookies WebView2 would send to www.youtube.com. It waits for
        /// the answer while the window's messages keep flowing.
        pub fn cookies(&self) -> Result<Vec<ViewCookie>, String> {
            let failed = |error: windows_core::Error| format!("Could not read the sign-in view's cookies ({error})");
            let webview = self.webview.webview().cast::<ICoreWebView2_2>().map_err(failed)?;
            let manager = unsafe { webview.CookieManager() }.map_err(failed)?;
            let (sender, receiver) = mpsc::channel();
            GetCookiesCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    let uri = HSTRING::from(COOKIE_URL);
                    unsafe { manager.GetCookies(PCWSTR::from_raw(uri.as_ptr()), &handler) }?;
                    Ok(())
                }),
                Box::new(move |result, list| {
                    result?;
                    let _ = sender.send(list.map(|list| unsafe { read_list(&list) }).unwrap_or_default());
                    Ok(())
                }),
            )
            .map_err(|error| format!("Could not read the sign-in view's cookies ({error})"))?;
            receiver.recv().map_err(|_| "The sign-in view gave no cookies".to_string())
        }
    }

    /// The cookies of a list. One that cannot be read is left out.
    unsafe fn read_list(list: &ICoreWebView2CookieList) -> Vec<ViewCookie> {
        let mut count = 0;
        if unsafe { list.Count(&mut count) }.is_err() {
            return Vec::new();
        }
        (0..count)
            .filter_map(|index| unsafe { list.GetValueAtIndex(index) }.ok())
            .filter_map(|cookie| unsafe { read_cookie(&cookie) }.ok())
            .collect()
    }

    unsafe fn read_cookie(cookie: &ICoreWebView2Cookie) -> windows_core::Result<ViewCookie> {
        let text = |read: &dyn Fn(*mut PWSTR) -> windows_core::Result<()>| {
            let mut value = PWSTR::null();
            read(&mut value).map(|()| webview2_com::take_pwstr(value))
        };
        let flag = |read: &dyn Fn(*mut BOOL) -> windows_core::Result<()>| {
            let mut value = BOOL::default();
            read(&mut value).map(|()| value.as_bool())
        };
        let mut expires = 0.0;
        unsafe {
            cookie.Expires(&mut expires)?;
            Ok(ViewCookie {
                domain: text(&|out| cookie.Domain(out))?,
                path: text(&|out| cookie.Path(out))?,
                name: text(&|out| cookie.Name(out))?,
                value: text(&|out| cookie.Value(out))?,
                expires,
                session: flag(&|out| cookie.IsSession(out))?,
                secure: flag(&|out| cookie.IsSecure(out))?,
                http_only: flag(&|out| cookie.IsHttpOnly(out))?,
            })
        }
    }
}

/// On other platforms there is no view, and the card offers no sign-in.
#[cfg(not(windows))]
pub struct View;

#[cfg(not(windows))]
impl View {
    pub fn open<P>(_parent: &P, _bounds: [i32; 4], _profile: &Path) -> Result<View, String> {
        Err("Signing in to YouTube is not available on this platform yet.".to_string())
    }
    pub fn set_bounds(&self, _bounds: [i32; 4]) {}
    pub fn take_loaded(&self) -> Option<String> {
        None
    }
    pub fn release_focus(&self) {}
    pub fn cookies(&self) -> Result<Vec<ViewCookie>, String> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    const BASE: &str = r"C:\Users\someone\AppData\Local";
    #[cfg(not(windows))]
    const BASE: &str = "/home/someone/.local";

    #[test]
    fn the_session_folder_is_under_an_absolute_local_app_data() {
        let folder = session_folder(Some(OsStr::new(BASE))).expect("an absolute folder");
        assert_eq!(folder, Path::new(BASE).join("Unlisted").join("session"));
    }

    #[test]
    fn sign_in_is_refused_without_an_absolute_local_app_data() {
        let refusal = "Signing in needs a per-user folder for the session (LOCALAPPDATA), and this \
                       Windows account has none.";
        assert_eq!(session_folder(None).err().as_deref(), Some(refusal));
        assert_eq!(session_folder(Some(OsStr::new(""))).err().as_deref(), Some(refusal));
        assert_eq!(session_folder(Some(OsStr::new(r"AppData\Local"))).err().as_deref(), Some(refusal));
        assert_eq!(session_folder(Some(OsStr::new("relative"))).err().as_deref(), Some(refusal));
    }

    #[test]
    fn the_view_profile_is_a_direct_child_of_the_session_folder() {
        let session = Path::new(BASE).join("Unlisted").join("session");
        let profile = view_profile(&session);
        assert_eq!(profile.parent(), Some(session.as_path()));
        assert_eq!(profile.file_name(), Some(OsStr::new("view-profile")));
    }

    #[test]
    fn removing_the_profile_refuses_any_other_folder() {
        let session = Path::new(BASE).join("Unlisted").join("session");
        // Each is refused before anything is deleted.
        let refused = |path: &Path| remove_view_profile(&session, path).is_err();
        assert!(refused(&session));
        assert!(refused(Path::new(BASE)));
        assert!(refused(&session.join("view-profile").join("EBWebView")));
        assert!(refused(&session.join("cookies.txt")));
        assert!(refused(&session.join("other-profile")));
        assert!(refused(&Path::new(BASE).join("view-profile")));
        // A relative session folder could be anywhere.
        assert!(remove_view_profile(Path::new("session"), Path::new(r"session\view-profile")).is_err());
    }

    #[test]
    fn removing_the_profile_deletes_it_and_what_is_in_it() {
        let session = std::env::temp_dir().join(format!("unlisted-signin-test-{}", std::process::id())).join("session");
        let profile = view_profile(&session);
        std::fs::create_dir_all(profile.join("EBWebView").join("Default")).expect("folders");
        std::fs::write(profile.join("EBWebView").join("Default").join("Cookies"), "fake").expect("a file");
        std::fs::write(session.join("cookies.txt"), "fake").expect("a file");

        assert!(remove_view_profile(&session, &profile).is_ok());
        assert!(!profile.exists());
        // The session beside it is untouched.
        assert!(session.join("cookies.txt").exists());
        // Gone already is not an error.
        assert!(remove_view_profile(&session, &profile).is_ok());

        // With no session stored, the folder the view made goes as well.
        std::fs::remove_file(session.join("cookies.txt")).expect("the fake file");
        std::fs::create_dir_all(profile.join("EBWebView")).expect("folders");
        assert!(remove_view_profile(&session, &profile).is_ok());
        assert!(!session.exists());
        let _ = std::fs::remove_dir_all(session.parent().expect("the test folder"));
    }

    /// One cookie as WebView2 reports it. Every value is made up.
    fn cookie(domain: &str, name: &str, value: &str, expires: f64, session: bool) -> ViewCookie {
        ViewCookie {
            domain: domain.to_string(),
            path: "/".to_string(),
            name: name.to_string(),
            value: value.to_string(),
            expires,
            session,
            secure: true,
            http_only: name == "LOGIN_INFO",
        }
    }

    #[test]
    fn a_full_fake_login_in_the_view_becomes_a_sign_in() {
        let cookies = [
            cookie(".youtube.com", "SAPISID", "fake-sapisid", 1859025600.0, false),
            cookie(".youtube.com", "__Secure-3PAPISID", "fake-3papisid", 1859025600.0, false),
            cookie(".youtube.com", "LOGIN_INFO", "fake-login-info", 1859025600.0, false),
            // A session cookie, for www.youtube.com alone.
            cookie("www.youtube.com", "YSC", "fake-ysc", -1.0, true),
            cookie(".google.com", "SAPISID", "fake-google-sapisid", 1859025600.0, false),
            cookie("accounts.google.com", "LSID", "fake-lsid", 1859025600.0, false),
            cookie(".notyoutube.com", "LOGIN_INFO", "fake-impostor", 1859025600.0, false),
            cookie("youtube.com.evil.example", "LOGIN_INFO", "fake-evil", 1859025600.0, false),
        ];
        let text = cookies_txt(&cookies);
        assert_eq!(
            text,
            "# Netscape HTTP Cookie File\n\
             .youtube.com\tTRUE\t/\tTRUE\t1859025600\tSAPISID\tfake-sapisid\n\
             .youtube.com\tTRUE\t/\tTRUE\t1859025600\t__Secure-3PAPISID\tfake-3papisid\n\
             #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1859025600\tLOGIN_INFO\tfake-login-info\n\
             www.youtube.com\tFALSE\t/\tTRUE\t0\tYSC\tfake-ysc\n"
        );
        assert!(browser_sign_in::is_sign_in(&text));
    }

    #[test]
    fn the_view_before_a_sign_in_is_not_a_sign_in() {
        let cookies = [
            cookie(".youtube.com", "SAPISID", "fake-sapisid", 1859025600.0, false),
            cookie("www.youtube.com", "YSC", "fake-ysc", -1.0, true),
            cookie(".google.com", "LOGIN_INFO", "fake-google-login", 1859025600.0, false),
        ];
        assert!(!browser_sign_in::is_sign_in(&cookies_txt(&cookies)));
        assert!(!browser_sign_in::is_sign_in(&cookies_txt(&[])));
    }

    #[test]
    fn a_page_is_named_by_its_host_and_path_only() {
        assert_eq!(
            page_label("https://accounts.google.com/v3/signin/identifier?continue=x&flowName=GlifWebSignIn"),
            "accounts.google.com/v3/signin/identifier"
        );
        assert_eq!(page_label("https://www.youtube.com/#fragment"), "www.youtube.com/");
        assert_eq!(page_label("https://www.youtube.com"), "www.youtube.com");
        assert_eq!(page_label("about:blank"), "about:blank");
    }

    #[test]
    fn the_card_states_the_risks_before_the_sign_in_button() {
        let card = account_card(SessionState::Private, true);
        assert_eq!(card.mode, "Private");
        assert_eq!(card.sign_in, Some("Sign in to YouTube"));
        assert!(!card.sign_out);
        let text = card.lines.join(" ");
        for statement in [
            "Signing in is optional.",
            "While you are signed in, Google sees what you watch.",
            "carries a risk to that account",
            "Unlisted reads the YouTube cookies from that page",
            "It only adds.",
        ] {
            assert!(text.contains(statement), "{statement}");
        }
    }

    #[test]
    fn a_signed_in_card_offers_sign_out_and_says_what_it_leaves_at_google() {
        let card = account_card(SessionState::SignedIn, true);
        assert_eq!(card.mode, "Signed in");
        assert_eq!(card.sign_in, None);
        assert!(card.sign_out);
        assert!(card.lines.join(" ").contains(
            "It stays valid at Google until you remove it from the devices listed in your Google account."
        ));
    }

    #[test]
    fn an_expired_card_offers_both_ways_out() {
        let card = account_card(SessionState::Expired, true);
        assert_eq!(card.mode, "Signed in, but the session has expired");
        assert_eq!(card.sign_in, Some("Sign in again"));
        assert!(card.sign_out);
    }

    /// The cookies pass through here. What can be printed ends up in a log
    /// sooner or later.
    #[test]
    fn nothing_here_can_print_or_serialize_a_cookie() {
        let source = include_str!("signin.rs");
        let code = &source[..source.find("#[cfg(test)]").expect("the tests")];
        for word in ["Debug", "Serialize", "println!", "eprintln!", "dbg!", "log::"] {
            assert!(!code.contains(word), "{word}");
        }
    }

    #[test]
    fn elsewhere_the_card_offers_no_sign_in() {
        let card = account_card(SessionState::Private, false);
        assert_eq!(card.lines, vec!["Signing in to YouTube is not available on this platform yet."]);
        assert_eq!(card.sign_in, None);
        assert!(!card.sign_out);
    }
}
