//! Browser authorization for AI summary providers. A sign-in is kept in the
//! local database, as typed API keys are, so that it lasts from one launch
//! to the next; never in the synced file or in logs.

use crate::db;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{Client, Url};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

const OPENAI_ISSUER: &str = "https://auth.openai.com";
const OPENAI_TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const OPENAI_API: &str = "https://api.openai.com/v1";
const CHATGPT_SCOPE: &str = "chatgpt.tokens.use.direct";
/// OpenAI's token endpoint refused the grant itself (HTTP 400 or 401): the
/// refresh token, or the client it was issued to, no longer works.
const DECLINED: &str = "OpenAI declined the session. Sign in with ChatGPT again.";

/// The settings a sign-in is kept in. Neither is synced: the synced file
/// carries only the settings `db::SYNCED_SETTINGS` names.
const CHATGPT_SETTING: &str = "ai_chatgpt_sign_in";
const CHATGPT_IN_USE_SETTING: &str = "ai_chatgpt_in_use";
const OPENROUTER_SETTING: &str = "ai_openrouter_sign_in";

/// What a ChatGPT sign-in keeps between launches: enough to ask OpenAI for
/// a fresh access token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedChatGpt {
    pub email: String,
    pub client_id: String,
    pub refresh_token: String,
}

/// Without the refresh token, which is never printed.
impl std::fmt::Debug for SavedChatGpt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedChatGpt")
            .field("email", &self.email)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

/// The ChatGPT sign-in kept from an earlier launch.
pub fn saved_chatgpt(conn: &Connection) -> Option<SavedChatGpt> {
    db::get_setting(conn, CHATGPT_SETTING).and_then(|saved| serde_json::from_str(&saved).ok())
}

/// Keeps a ChatGPT sign-in for the next launch, or forgets it with `None`.
pub fn save_chatgpt(conn: &Connection, saved: Option<&SavedChatGpt>) -> rusqlite::Result<()> {
    let value = saved
        .and_then(|saved| serde_json::to_string(saved).ok())
        .unwrap_or_default();
    db::set_setting(conn, CHATGPT_SETTING, &value)
}

/// Whether the ChatGPT sign-in was the one in use rather than a saved API
/// key. A sign-in starts in use.
pub fn chatgpt_in_use(conn: &Connection) -> bool {
    db::get_setting(conn, CHATGPT_IN_USE_SETTING).as_deref() != Some("0")
}

pub fn save_chatgpt_in_use(conn: &Connection, in_use: bool) -> rusqlite::Result<()> {
    db::set_setting(conn, CHATGPT_IN_USE_SETTING, if in_use { "1" } else { "0" })
}

/// The key an OpenRouter sign-in gave, kept from an earlier launch.
pub fn saved_openrouter_key(conn: &Connection) -> Option<String> {
    db::get_setting(conn, OPENROUTER_SETTING).filter(|key| !key.is_empty())
}

/// Keeps the key an OpenRouter sign-in gave for the next launch, or forgets
/// it with `None`.
pub fn save_openrouter_key(conn: &Connection, key: Option<&str>) -> rusqlite::Result<()> {
    db::set_setting(conn, OPENROUTER_SETTING, key.unwrap_or_default())
}

pub async fn openrouter_sign_in(open_browser: impl FnOnce(String)) -> Result<String, String> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| "Could not start the OpenRouter sign-in callback.")?;
    let address = listener
        .local_addr()
        .map_err(|_| "Could not read the callback address.")?;
    let route = format!("/oauth/{}", uuid::Uuid::new_v4().simple());
    let callback = format!("http://{address}{route}");
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut auth = reqwest::Url::parse("https://openrouter.ai/auth")
        .map_err(|_| "The OpenRouter sign-in address is invalid.")?;
    auth.query_pairs_mut()
        .append_pair("callback_url", &callback)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("key_label", "UnlistD");
    open_browser(auth.into());

    let (socket, callback) = wait_for_callback(listener, &route, None).await?;
    let code = required_query(&callback, "code")?;
    let client = auth_client()?;
    let result = async {
        let response = client
            .post("https://openrouter.ai/api/v1/auth/keys")
            .json(&serde_json::json!({
                "code": code,
                "code_verifier": verifier,
                "code_challenge_method": "S256",
            }))
            .send()
            .await
            .map_err(|_| "Could not reach OpenRouter to finish signing in.")?;
        if !response.status().is_success() {
            return Err("OpenRouter declined the authorization code.");
        }
        let value: Value = response
            .json()
            .await
            .map_err(|_| "OpenRouter returned an invalid response.")?;
        value["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .map(str::to_string)
            .ok_or("OpenRouter did not return a key.")
    }
    .await;
    finish_callback(socket, result.is_ok()).await;
    result.map_err(str::to_string)
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    id_token: Option<String>,
    scope: Option<String>,
    expires_in: u32,
}

/// An authenticated ChatGPT connection.
pub struct ChatGptSession {
    pub email: String,
    /// Tells sign-ins apart, even two of one account, so that word about a
    /// sign-in replaced or disconnected since is not taken for the one in
    /// place.
    id: Uuid,
    client_id: String,
    tokens: tokio::sync::Mutex<(Tokens, Instant)>,
    /// Told what to keep of this sign-in for the next launch: the refresh
    /// token OpenAI hands out in place of the one before, which then no
    /// longer works, or nothing once OpenAI no longer accepts the sign-in.
    on_change: Option<Box<dyn Fn(Option<SavedChatGpt>) + Send + Sync>>,
}

impl ChatGptSession {
    /// A sign-in kept from an earlier launch. Its access token is not kept,
    /// so the first request asks for a fresh one.
    pub fn restore(saved: SavedChatGpt) -> Self {
        let tokens = Tokens {
            access_token: String::new(),
            refresh_token: saved.refresh_token,
            id_token: None,
            scope: None,
            expires_in: 0,
        };
        ChatGptSession {
            email: saved.email,
            id: Uuid::new_v4(),
            client_id: saved.client_id,
            tokens: tokio::sync::Mutex::new((tokens, Instant::now())),
            on_change: None,
        }
    }

    /// Calls `keep` with what to keep of this sign-in each time a refresh
    /// changes it: see the `on_change` field.
    pub fn on_change(mut self, keep: impl Fn(Option<SavedChatGpt>) + Send + Sync + 'static) -> Self {
        self.on_change = Some(Box::new(keep));
        self
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    /// What to keep for the next launch, while no refresh is under way.
    pub fn saved(&self) -> Option<SavedChatGpt> {
        let tokens = self.tokens.try_lock().ok()?;
        Some(self.to_save(&tokens.0))
    }

    fn to_save(&self, tokens: &Tokens) -> SavedChatGpt {
        SavedChatGpt {
            email: self.email.clone(),
            client_id: self.client_id.clone(),
            refresh_token: tokens.refresh_token.clone(),
        }
    }

    fn tell(&self, kept: Option<SavedChatGpt>) {
        if let Some(on_change) = &self.on_change {
            on_change(kept);
        }
    }

    /// Refresh once when the access token reaches expiry. Serializing the
    /// refresh exchange prevents concurrent requests using the same rotating token.
    pub async fn access_token(&self) -> Result<String, String> {
        let mut session = self.tokens.lock().await;
        if session.1 > Instant::now() + Duration::from_secs(30) {
            return Ok(session.0.access_token.clone());
        }

        let refreshed = exchange(&[
            ("grant_type", "refresh_token"),
            ("client_id", &self.client_id),
            ("refresh_token", &session.0.refresh_token),
            ("resource", OPENAI_API),
        ])
        .await;
        self.take_refresh(&mut session, refreshed)
    }

    /// Puts in place what a refresh returned. OpenAI declining the refresh
    /// token, or no longer granting plan usage, ends the sign-in; a failure
    /// a later try may get past, such as no connection, changes nothing.
    fn take_refresh(
        &self,
        session: &mut (Tokens, Instant),
        refreshed: Result<Tokens, String>,
    ) -> Result<String, String> {
        let refreshed = match refreshed {
            Ok(tokens) if has_plan_scope(&tokens, true) => tokens,
            Ok(_) => {
                self.tell(None);
                return Err("The account no longer grants ChatGPT plan usage.".into());
            }
            Err(error) => {
                if error == DECLINED {
                    self.tell(None);
                }
                return Err(error);
            }
        };
        let expiry = Instant::now() + Duration::from_secs(u64::from(refreshed.expires_in));
        *session = (refreshed, expiry);
        self.tell(Some(self.to_save(&session.0)));
        Ok(session.0.access_token.clone())
    }

    pub async fn revoke(&self) -> Result<(), String> {
        let session = self.tokens.lock().await;
        let response = auth_client()?
            .post("https://auth.openai.com/api/accounts/oauth/revoke")
            .form(&[
                ("token", session.0.refresh_token.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", &self.client_id),
            ])
            .send()
            .await
            .map_err(|_| "Could not reach OpenAI to revoke the session.")?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err("OpenAI could not revoke the session. You can remove access from your ChatGPT account.".into())
        }
    }
}

/// Register this desktop client and authorize requests under the user's ChatGPT plan.
pub async fn chatgpt_sign_in(
    host: &str,
    open_browser: impl FnOnce(String),
) -> Result<ChatGptSession, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| "Could not start the ChatGPT sign-in callback.")?;
    const ROUTE: &str = "/auth/callback";
    let address = listener
        .local_addr()
        .map_err(|_| "Could not read the callback address.")?;
    let callback = format!("http://{address}{ROUTE}");
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let state = Uuid::new_v4().to_string();
    let nonce = Uuid::new_v4().to_string();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut auth = Url::parse("https://auth.openai.com/api/accounts/authorize")
        .map_err(|_| "The ChatGPT sign-in address is invalid.")?;
    auth.query_pairs_mut().extend_pairs([
        ("client_id", "dynamic_agent_client"),
        ("agent_name_hint", "UnlistD"),
        ("ext_agent_host_id", host),
        ("response_type", "code"),
        ("redirect_uri", &callback),
        (
            "scope",
            "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
        ),
        ("resource", OPENAI_API),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    open_browser(auth.into());
    let (socket, result) = wait_for_callback(listener, ROUTE, Some(&state)).await?;
    let session = async {
        if result.query_pairs().any(|(name, _)| name == "error") {
            return Err("ChatGPT authorization was declined.".into());
        }
        let code = required_query(&result, "code")?;
        let client_id = required_query(&result, "client_id")?;
        if !client_id.starts_with("oaiapp_") {
            return Err("OpenAI did not issue a client ID.".into());
        }
        let tokens = exchange(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", &code),
            ("code_verifier", &verifier),
            ("redirect_uri", &callback),
            ("resource", OPENAI_API),
        ])
        .await?;
        if !has_plan_scope(&tokens, false) {
            return Err("The account did not grant ChatGPT plan usage.".into());
        }
        let id_token = tokens
            .id_token
            .as_deref()
            .ok_or("OpenAI did not return an ID token.")?;
        let email = validate_openai_identity(id_token, &client_id, &nonce).await?;
        let expiry = Instant::now() + Duration::from_secs(u64::from(tokens.expires_in));
        Ok(ChatGptSession {
            email,
            id: Uuid::new_v4(),
            client_id,
            tokens: tokio::sync::Mutex::new((tokens, expiry)),
            on_change: None,
        })
    }
    .await;
    finish_callback(socket, session.is_ok()).await;
    session
}

fn has_plan_scope(tokens: &Tokens, refresh: bool) -> bool {
    tokens.scope.as_deref().map_or(refresh, |scope| {
        scope
            .split_ascii_whitespace()
            .any(|scope| scope == CHATGPT_SCOPE)
    })
}

async fn exchange(fields: &[(&str, &str)]) -> Result<Tokens, String> {
    let response = auth_client()?
        .post(OPENAI_TOKEN)
        .form(fields)
        .send()
        .await
        .map_err(|_| "Could not reach OpenAI to authorize this session.")?;
    let status = response.status();
    if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(DECLINED.into());
    }
    if !status.is_success() {
        return Err("OpenAI could not authorize this session right now. Try again in a moment.".into());
    }
    let tokens: Tokens = response
        .json()
        .await
        .map_err(|_| "OpenAI returned incomplete credentials.")?;
    if tokens.access_token.is_empty() || tokens.refresh_token.is_empty() || tokens.expires_in == 0 {
        return Err("OpenAI returned incomplete credentials.".into());
    }
    Ok(tokens)
}

async fn validate_openai_identity(
    token: &str,
    client: &str,
    nonce: &str,
) -> Result<String, String> {
    const INVALID: &str = "OpenAI returned an invalid identity token.";
    let (signed, signature) = token.rsplit_once('.').ok_or(INVALID)?;
    let (header, claims) = signed.split_once('.').ok_or(INVALID)?;
    let decode = |field| URL_SAFE_NO_PAD.decode(field).map_err(|_| INVALID);
    let header = serde_json::from_slice::<Value>(&decode(header)?).map_err(|_| INVALID)?;
    let kid = header["kid"].as_str().ok_or(INVALID)?;
    if header["alg"] != "RS256" {
        return Err(INVALID.into());
    }
    let keys = auth_client()?
        .get("https://auth.openai.com/.well-known/jwks.json")
        .send()
        .await
        .map_err(|_| "Could not verify the OpenAI identity.")?
        .error_for_status()
        .map_err(|_| "Could not verify the OpenAI identity.")?
        .json::<Value>()
        .await
        .map_err(|_| "Could not verify the OpenAI identity.")?;
    let key = keys["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|key| key["kid"] == kid && key["kty"] == "RSA")
        .ok_or(INVALID)?;
    let n = decode(key["n"].as_str().ok_or(INVALID)?)?;
    let e = decode(key["e"].as_str().ok_or(INVALID)?)?;
    ring::signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            signed.as_bytes(),
            &decode(signature)?,
        )
        .map_err(|_| INVALID)?;

    let claims = serde_json::from_slice::<Value>(&decode(claims)?).map_err(|_| INVALID)?;
    let audience = claims["aud"] == client
        || claims["aud"]
            .as_array()
            .is_some_and(|values| values.len() == 1 && values[0] == client);
    if claims["iss"] != OPENAI_ISSUER
        || !audience
        || claims["nonce"] != nonce
        || claims["exp"]
            .as_i64()
            .is_none_or(|exp| exp <= chrono::Utc::now().timestamp())
        || claims["sub"].as_str().is_none_or(str::is_empty)
    {
        return Err(INVALID.into());
    }
    Ok(claims["email"]
        .as_str()
        .unwrap_or("ChatGPT account")
        .to_string())
}

fn auth_client() -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not start the authorization connection.".into())
}

fn required_query(url: &Url, key: &str) -> Result<String, String> {
    let mut values = url.query_pairs().filter(|(name, _)| name == key);
    let value = values
        .next()
        .and_then(|(_, value)| (!value.is_empty()).then(|| value.into_owned()));
    if values.next().is_some() {
        return Err("The authorization callback contained repeated fields.".into());
    }
    value.ok_or_else(|| "The authorization callback was incomplete.".into())
}

async fn wait_for_callback(
    listener: TcpListener,
    route: &str,
    state: Option<&str>,
) -> Result<(TcpStream, Url), String> {
    tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            let (mut socket, _) = listener
                .accept()
                .await
                .map_err(|_| "Could not read the sign-in callback.")?;
            let mut line = String::new();
            let read = tokio::time::timeout(
                Duration::from_secs(2),
                BufReader::new(&mut socket).take(4096).read_line(&mut line),
            )
            .await;
            if matches!(read, Ok(Ok(_))) {
                if let Some(url) = callback_url(&line, route, state) {
                    return Ok((socket, url));
                }
            }
            let _ = socket.try_write(
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
        }
    })
    .await
    .map_err(|_| "Sign-in timed out.".to_string())?
}

fn callback_url(line: &str, route: &str, state: Option<&str>) -> Option<Url> {
    let mut fields = line.split_ascii_whitespace();
    if !line.ends_with('\n') || fields.next()? != "GET" {
        return None;
    }
    let target = fields.next()?;
    let (path, _) = target.split_once('?')?;
    if path != route {
        return None;
    }
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if let Some(expected) = state {
        if required_query(&url, "state").ok()?.as_str() != expected {
            return None;
        }
    }
    Some(url)
}

async fn finish_callback(mut socket: TcpStream, accepted: bool) {
    let message = if accepted {
        "Connected. Return to UnlistD."
    } else {
        "Sign-in failed. Return to UnlistD."
    };
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}", message.len());
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.write_all(reply.as_bytes())).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("open");
        crate::db::init(&conn).expect("init");
        conn
    }

    fn signed_in() -> SavedChatGpt {
        SavedChatGpt {
            email: "viewer@example.com".to_string(),
            client_id: "oaiapp_test".to_string(),
            refresh_token: "refresh-1".to_string(),
        }
    }

    #[test]
    fn a_chatgpt_sign_in_is_there_at_the_next_launch() {
        let conn = memory_db();

        save_chatgpt(&conn, Some(&signed_in())).unwrap();

        assert_eq!(saved_chatgpt(&conn), Some(signed_in()));
    }

    #[test]
    fn a_disconnected_chatgpt_sign_in_is_gone_at_the_next_launch() {
        let conn = memory_db();
        save_chatgpt(&conn, Some(&signed_in())).unwrap();

        save_chatgpt(&conn, None).unwrap();

        assert_eq!(saved_chatgpt(&conn), None);
    }

    #[test]
    fn an_openrouter_sign_in_is_there_at_the_next_launch() {
        let conn = memory_db();

        save_openrouter_key(&conn, Some("sk-or-v1-test")).unwrap();

        assert_eq!(saved_openrouter_key(&conn).as_deref(), Some("sk-or-v1-test"));
    }

    #[test]
    fn a_disconnected_openrouter_sign_in_is_gone_at_the_next_launch() {
        let conn = memory_db();
        save_openrouter_key(&conn, Some("sk-or-v1-test")).unwrap();

        save_openrouter_key(&conn, None).unwrap();

        assert_eq!(saved_openrouter_key(&conn), None);
    }

    #[test]
    fn a_chatgpt_sign_in_set_aside_for_an_api_key_stays_aside_at_the_next_launch() {
        let conn = memory_db();
        assert!(chatgpt_in_use(&conn));

        save_chatgpt_in_use(&conn, false).unwrap();

        assert!(!chatgpt_in_use(&conn));
    }

    #[test]
    fn sign_ins_are_never_in_the_synced_file() {
        assert!(!crate::db::SYNCED_SETTINGS.contains(&CHATGPT_SETTING));
        assert!(!crate::db::SYNCED_SETTINGS.contains(&CHATGPT_IN_USE_SETTING));
        assert!(!crate::db::SYNCED_SETTINGS.contains(&OPENROUTER_SETTING));
    }

    #[test]
    fn a_restored_chatgpt_sign_in_asks_for_a_fresh_token_first() {
        let session = ChatGptSession::restore(signed_in());

        assert_eq!(session.email, "viewer@example.com");
        assert_eq!(session.saved(), Some(signed_in()));
        let (_, expiry) = &*session.tokens.try_lock().expect("unlocked");
        assert!(*expiry <= Instant::now());
    }

    type Told = std::sync::Arc<std::sync::Mutex<Vec<Option<SavedChatGpt>>>>;

    /// The sign-in, and everything it tells its owner to keep.
    fn with_owner(session: ChatGptSession) -> (ChatGptSession, Told) {
        let told = Told::default();
        let heard = told.clone();
        (session.on_change(move |kept| heard.lock().unwrap().push(kept)), told)
    }

    fn refreshed(scope: Option<&str>) -> Tokens {
        Tokens {
            access_token: "access-2".to_string(),
            refresh_token: "refresh-2".to_string(),
            id_token: None,
            scope: scope.map(str::to_string),
            expires_in: 3600,
        }
    }

    /// A refresh that got `answer` from OpenAI.
    fn refresh(session: &ChatGptSession, answer: Result<Tokens, String>) -> Result<String, String> {
        let mut tokens = session.tokens.try_lock().expect("unlocked");
        session.take_refresh(&mut tokens, answer)
    }

    #[test]
    fn a_refresh_keeps_the_refresh_token_openai_replaced_the_old_one_with() {
        let (session, told) = with_owner(ChatGptSession::restore(signed_in()));

        assert_eq!(refresh(&session, Ok(refreshed(None))), Ok("access-2".to_string()));

        let kept = SavedChatGpt { refresh_token: "refresh-2".to_string(), ..signed_in() };
        assert_eq!(*told.lock().unwrap(), vec![Some(kept.clone())]);
        assert_eq!(session.saved(), Some(kept));
    }

    #[test]
    fn a_chatgpt_sign_in_openai_declines_is_forgotten() {
        let (session, told) = with_owner(ChatGptSession::restore(signed_in()));

        assert_eq!(refresh(&session, Err(DECLINED.to_string())), Err(DECLINED.to_string()));

        assert_eq!(*told.lock().unwrap(), vec![None]);
    }

    #[test]
    fn a_chatgpt_sign_in_without_plan_usage_is_forgotten() {
        let (session, told) = with_owner(ChatGptSession::restore(signed_in()));

        assert!(refresh(&session, Ok(refreshed(Some("openid email")))).is_err());

        assert_eq!(*told.lock().unwrap(), vec![None]);
    }

    #[test]
    fn a_chatgpt_sign_in_is_kept_while_openai_cannot_be_reached() {
        let (session, told) = with_owner(ChatGptSession::restore(signed_in()));

        let unreachable = "Could not reach OpenAI to authorize this session.".to_string();
        assert!(refresh(&session, Err(unreachable)).is_err());

        assert!(told.lock().unwrap().is_empty());
        assert_eq!(session.saved(), Some(signed_in()));
    }

    #[test]
    fn two_chatgpt_sign_ins_are_told_apart_even_for_one_account() {
        let first = ChatGptSession::restore(signed_in());
        let second = ChatGptSession::restore(signed_in());

        assert_ne!(first.id(), second.id());
    }

    #[test]
    fn a_kept_chatgpt_sign_in_never_prints_its_refresh_token() {
        assert!(!format!("{:?}", signed_in()).contains("refresh-1"));
    }

    #[test]
    fn callback_requires_the_exact_route_and_matching_state() {
        let route = "/auth/callback";
        assert!(callback_url(
            "GET /auth/callback?code=abc&state=expected HTTP/1.1\r\n",
            route,
            Some("expected")
        )
        .is_some());
        assert!(callback_url(
            "GET /auth/callback?code=abc&state=other HTTP/1.1\r\n",
            route,
            Some("expected")
        )
        .is_none());
        assert!(callback_url(
            "GET /auth/callback?state=expected&state=other HTTP/1.1\r\n",
            route,
            Some("expected")
        )
        .is_none());
        assert!(callback_url(
            "GET /other?state=expected HTTP/1.1\r\n",
            route,
            Some("expected")
        )
        .is_none());
    }
}
