//! AI summaries for long videos.
//!
//! This is one of only two features that send content to a third party (the
//! other is SponsorBlock). It is off by default and only runs when the
//! user presses the button. The provider, model and key all belong to the user:
//! OpenAI, OpenRouter, Groq, or anything else that speaks OpenAI's chat
//! completions, including a local server.
//!
//! What the two added providers' own documentation says, read on 2026-12-01:
//!
//! - OpenRouter: `POST https://openrouter.ai/api/v1/chat/completions` with
//!   `Authorization: Bearer <key>`; model ids name the vendor, as in
//!   `openai/gpt-4o-mini`; the text is `choices[0].message.content`; an error
//!   is `{"error": {"code", "message"}}`, and 402 means the account is out of
//!   credit. The `HTTP-Referer` and `X-OpenRouter-Title` headers only list an
//!   app on openrouter.ai and are optional, so none is sent.
//! - Groq: `POST https://api.groq.com/openai/v1/chat/completions` with
//!   `Authorization: Bearer <key>`; `temperature` is 0 to 2; the fields it
//!   refuses (`logprobs`, `logit_bias`, `top_logprobs`, `messages[].name`, `n`
//!   other than 1) are not sent here.
//! - Both, like OpenAI, mark `max_tokens` deprecated in favour of
//!   `max_completion_tokens`.

use crate::db;
use rusqlite::Connection;
use unlisted_youtube::YouTube;
use serde_json::Value;
use std::time::Duration;

/// The setting that names the provider in use.
pub const PROVIDER_SETTING: &str = "ai_provider";

/// Whose API a summary is asked of. All of them speak OpenAI's chat
/// completions; they differ in the address, the model names and the key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    OpenAi,
    OpenRouter,
    Groq,
    /// Any other OpenAI-compatible endpoint, typed in by the user.
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 4] = [Self::OpenAi, Self::OpenRouter, Self::Groq, Self::Custom];

    /// The name the provider is stored under.
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
            Self::Groq => "groq",
            Self::Custom => "custom",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|provider| provider.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::OpenRouter => "OpenRouter",
            Self::Groq => "Groq",
            Self::Custom => "Custom",
        }
    }

    /// The address requests go to; `None` for `Custom`, whose address the
    /// user types.
    pub fn endpoint(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("https://api.openai.com/v1"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Self::Groq => Some("https://api.groq.com/openai/v1"),
            Self::Custom => None,
        }
    }

    /// The model a provider starts with, until the user names another.
    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenAi | Self::Custom => "gpt-4o-mini",
            Self::OpenRouter => "openai/gpt-4o-mini",
            Self::Groq => "llama-3.3-70b-versatile",
        }
    }

    /// How a key of this provider begins, as the hint of an empty key field.
    pub fn key_hint(self) -> &'static str {
        match self {
            Self::OpenAi | Self::Custom => "sk-…",
            Self::OpenRouter => "sk-or-v1-…",
            Self::Groq => "gsk_…",
        }
    }

    /// The note under the key field: where the provider hands out keys, and
    /// where a key is kept and sent. Whole sentences, so there is nothing to
    /// format each frame.
    pub fn key_note(self) -> &'static str {
        match self {
            Self::OpenAi => "Get your OpenAI key at platform.openai.com/api-keys. Each provider keeps its own key, so switching never sends one provider another's. Keys are stored locally in Unlisted's database, never in the synced file.",
            Self::OpenRouter => "Get your OpenRouter key at openrouter.ai/settings/keys. Each provider keeps its own key, so switching never sends one provider another's. Keys are stored locally in Unlisted's database, never in the synced file.",
            Self::Groq => "Get your Groq key at console.groq.com/keys. Each provider keeps its own key, so switching never sends one provider another's. Keys are stored locally in Unlisted's database, never in the synced file.",
            Self::Custom => "Any OpenAI-compatible API works, including a local server. The key is stored locally in Unlisted's database, never in the synced file, and is sent only to the endpoint above.",
        }
    }

    /// The setting that holds this provider's key. Each provider has its own,
    /// so choosing another provider never sends it a key that is not its own.
    /// `Custom` keeps the names from before there were providers.
    pub fn key_setting(self) -> &'static str {
        match self {
            Self::OpenAi => "ai_openai_key",
            Self::OpenRouter => "ai_openrouter_key",
            Self::Groq => "ai_groq_key",
            Self::Custom => "ai_key",
        }
    }

    /// The setting that holds the model chosen for this provider.
    pub fn model_setting(self) -> &'static str {
        match self {
            Self::OpenAi => "ai_openai_model",
            Self::OpenRouter => "ai_openrouter_model",
            Self::Groq => "ai_groq_model",
            Self::Custom => "ai_model",
        }
    }

    /// The request field that caps the answer's length. The three named
    /// providers document `max_tokens` as deprecated; a custom endpoint may
    /// be an older local server that knows only that one.
    fn token_limit_field(self) -> &'static str {
        match self {
            Self::Custom => "max_tokens",
            Self::OpenAi | Self::OpenRouter | Self::Groq => "max_completion_tokens",
        }
    }
}

/// The provider in use. A missing or unknown value reads as the default.
pub fn stored_provider(conn: &Connection) -> Provider {
    db::get_setting(conn, PROVIDER_SETTING).and_then(|id| Provider::from_id(&id)).unwrap_or_default()
}

/// The model chosen for a provider, or the one it starts with.
pub fn stored_model(conn: &Connection, provider: Provider) -> String {
    db::get_setting(conn, provider.model_setting())
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| provider.default_model().to_string())
}

/// A provider's key, or an empty string when none is stored.
pub fn stored_key(conn: &Connection, provider: Provider) -> String {
    db::get_setting(conn, provider.key_setting()).unwrap_or_default()
}

/// Sorts the settings of a build from before there were providers, once.
///
/// That build had one endpoint, one model and one key. With OpenAI's endpoint
/// (or none stored) they become OpenAI's, and the old key setting is emptied
/// so that it is not sent to a custom endpoint typed in later. With any other
/// endpoint they stay where they are, as the custom provider's.
pub fn migrate_settings(conn: &Connection) -> rusqlite::Result<()> {
    if db::get_setting(conn, PROVIDER_SETTING).is_some() {
        return Ok(());
    }
    let openai = Provider::OpenAi;
    let endpoint = db::get_setting(conn, "ai_endpoint");
    let was_openai = endpoint
        .as_deref()
        .map(|endpoint| endpoint.trim().trim_end_matches('/'))
        .is_none_or(|endpoint| endpoint.is_empty() || Some(endpoint) == openai.endpoint());
    if !was_openai {
        return db::set_setting(conn, PROVIDER_SETTING, Provider::Custom.id());
    }
    if let Some(key) = db::get_setting(conn, "ai_key").filter(|key| !key.is_empty()) {
        db::set_setting(conn, openai.key_setting(), &key)?;
        db::set_setting(conn, "ai_key", "")?;
    }
    if let Some(model) = db::get_setting(conn, "ai_model").filter(|model| !model.trim().is_empty()) {
        db::set_setting(conn, openai.model_setting(), &model)?;
    }
    db::set_setting(conn, PROVIDER_SETTING, openai.id())
}

#[derive(Clone, Debug)]
pub struct SummaryConfig {
    pub provider: Provider,
    /// The address of a `Custom` provider; the others have their own.
    pub endpoint: String,
    pub model: String,
    pub key: String,
}

impl SummaryConfig {
    /// The address requests go to, without a trailing slash.
    fn base(&self) -> &str {
        self.provider.endpoint().unwrap_or(&self.endpoint).trim().trim_end_matches('/')
    }
}

const SYSTEM_PROMPT: &str = "\
You help someone watch long video-game walkthroughs, playthroughs and commentary \
videos. You get only the caption transcript, with timestamps like [12:34].

Write a compact, spoiler-aware guide:
1. A two-sentence overview of what the video covers.
2. An ordered list of the 5-9 main beats, each starting with its [timestamp].
3. \"Worth knowing\": collectibles, tough fights, missable items, backtracking, \
or commentary worth hearing. Skip this section if the transcript has none.
4. \"Skip to\": one or two timestamps where the good part starts.

Use only what the transcript says. If something is unclear, say so instead of \
inventing it. No preamble, no closing pleasantries.";

pub async fn summarize(
    youtube: &YouTube,
    config: &SummaryConfig,
    video_id: &str,
    title: &str,
    channel: &str,
) -> Result<String, String> {
    let transcript = youtube.transcript(video_id).await?;
    let transcript = clip(&transcript, 60_000);
    complete(
        config,
        serde_json::json!([
            {"role": "system", "content": SYSTEM_PROMPT},
            {
                "role": "user",
                "content": format!(
                    "Title: {title}\nChannel: {channel}\n\nTranscript:\n{transcript}"
                )
            }
        ]),
        900,
    )
    .await
}

/// A one-line round trip used by Settings → Test connection. It verifies the
/// endpoint, model and key without needing a video or captions.
pub async fn test(config: &SummaryConfig) -> Result<String, String> {
    let content = complete(
        config,
        serde_json::json!([
            {"role": "user", "content": "Reply with exactly: OK"}
        ]),
        TEST_TOKENS,
    )
    .await?;
    Ok(content.trim().to_string())
}

/// The cap on the test's answer. A model that reasons first spends from the
/// same allowance, and with only a few tokens it would answer nothing.
const TEST_TOKENS: u32 = 256;

/// The request for one completion. Only fields every provider accepts.
fn request_body(config: &SummaryConfig, messages: Value, max_tokens: u32) -> Value {
    let mut body = serde_json::json!({
        "model": config.model,
        "temperature": 0.3,
        "messages": messages,
    });
    body[config.provider.token_limit_field()] = max_tokens.into();
    body
}

/// What a refused request says to the user: what the status means, and the
/// provider's own words when it sent any, which name a wrong model or an
/// exhausted quota better than the status does.
fn failure(status: u16, body: &str) -> String {
    let hint = match status {
        401 | 403 => "The API key was rejected.",
        402 => "The account has no credit left.",
        404 => "The endpoint or model was not found.",
        429 => "The AI endpoint is rate limiting this key.",
        _ => "The AI endpoint returned an error.",
    };
    let said = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"]["message"].as_str().map(|message| clip_line(message, 200)))
        .filter(|message| !message.is_empty());
    match said {
        Some(said) => format!("{hint} (HTTP {status}: {said})"),
        None => format!("{hint} (HTTP {status})"),
    }
}

/// A message on one line, cut to `max` characters.
fn clip_line(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max).collect();
    cut.push('…');
    cut
}

async fn complete(
    config: &SummaryConfig,
    messages: Value,
    max_tokens: u32,
) -> Result<String, String> {
    let endpoint = config.base();
    if endpoint.is_empty() {
        return Err("Set an API endpoint in Settings → AI summaries.".into());
    }

    let body = request_body(config, messages, max_tokens);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(150))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .post(format!("{endpoint}/chat/completions"))
        .bearer_auth(config.key.trim())
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Could not reach the AI endpoint: {e}"))?;

    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(failure(status.as_u16(), &text));
    }

    let value: Value = serde_json::from_str(&text)
        .map_err(|_| "The AI endpoint returned a non-JSON response.".to_string())?;
    value
        .get("choices")
        .and_then(|choices| choices.get(0))
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(|content| content.as_str())
        .map(|content| content.trim().to_string())
        .filter(|content| !content.is_empty())
        .ok_or_else(|| "The AI endpoint returned an empty summary.".to_string())
}

fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[transcript truncated]", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_on_a_character_boundary() {
        let text = "aé".repeat(10);
        let clipped = clip(&text, 5);
        assert!(clipped.starts_with("aéa"));
        assert!(clipped.ends_with("[transcript truncated]"));
    }

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        db::init(&conn).expect("init");
        conn
    }

    fn config(provider: Provider) -> SummaryConfig {
        SummaryConfig {
            provider,
            endpoint: "http://localhost:8080/v1/".into(),
            model: provider.default_model().into(),
            key: "key".into(),
        }
    }

    #[test]
    fn each_named_provider_has_its_documented_address() {
        assert_eq!(config(Provider::OpenAi).base(), "https://api.openai.com/v1");
        assert_eq!(config(Provider::OpenRouter).base(), "https://openrouter.ai/api/v1");
        assert_eq!(config(Provider::Groq).base(), "https://api.groq.com/openai/v1");
    }

    #[test]
    fn a_custom_provider_uses_the_typed_address_without_its_trailing_slash() {
        assert_eq!(config(Provider::Custom).base(), "http://localhost:8080/v1");
    }

    #[test]
    fn a_provider_id_round_trips_and_an_unknown_one_is_refused() {
        for provider in Provider::ALL {
            assert_eq!(Provider::from_id(provider.id()), Some(provider));
        }
        assert_eq!(Provider::from_id("mistral"), None);
    }

    #[test]
    fn no_two_providers_share_a_key_or_a_model_setting() {
        for (index, one) in Provider::ALL.iter().enumerate() {
            for other in &Provider::ALL[index + 1..] {
                assert_ne!(one.key_setting(), other.key_setting());
                assert_ne!(one.model_setting(), other.model_setting());
            }
        }
    }

    #[test]
    fn named_providers_cap_the_answer_with_the_field_their_docs_name() {
        for provider in [Provider::OpenAi, Provider::OpenRouter, Provider::Groq] {
            let body = request_body(&config(provider), serde_json::json!([]), 900);
            assert_eq!(body["max_completion_tokens"], 900);
            assert!(body.get("max_tokens").is_none());
        }
    }

    #[test]
    fn a_custom_endpoint_gets_the_older_token_field() {
        let body = request_body(&config(Provider::Custom), serde_json::json!([]), 900);
        assert_eq!(body["max_tokens"], 900);
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn a_request_names_the_model_and_sends_nothing_groq_refuses() {
        let body = request_body(&config(Provider::Groq), serde_json::json!([]), 1);
        assert_eq!(body["model"], "llama-3.3-70b-versatile");
        for refused in ["logprobs", "logit_bias", "top_logprobs", "n"] {
            assert!(body.get(refused).is_none());
        }
    }

    #[test]
    fn a_refusal_carries_the_providers_own_message() {
        let body = r#"{"error":{"code":402,"message":"Insufficient credits.\nAdd more."}}"#;
        assert_eq!(failure(402, body), "The account has no credit left. (HTTP 402: Insufficient credits. Add more.)");
    }

    #[test]
    fn a_refusal_without_a_readable_body_keeps_to_the_status() {
        assert_eq!(failure(401, "<html>"), "The API key was rejected. (HTTP 401)");
        assert_eq!(failure(500, r#"{"error":"down"}"#), "The AI endpoint returned an error. (HTTP 500)");
    }

    #[test]
    fn a_long_provider_message_is_cut() {
        let cut = clip_line(&"x".repeat(300), 200);
        assert_eq!(cut.chars().count(), 201);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn settings_from_before_providers_with_openais_endpoint_become_openais() {
        let conn = memory_db();
        db::set_setting(&conn, "ai_endpoint", "https://api.openai.com/v1/").unwrap();
        db::set_setting(&conn, "ai_model", "gpt-4o").unwrap();
        db::set_setting(&conn, "ai_key", "sk-old").unwrap();
        migrate_settings(&conn).unwrap();
        assert_eq!(stored_provider(&conn), Provider::OpenAi);
        assert_eq!(stored_key(&conn, Provider::OpenAi), "sk-old");
        assert_eq!(stored_model(&conn, Provider::OpenAi), "gpt-4o");
        // The key is not left where a custom endpoint would be sent it.
        assert_eq!(stored_key(&conn, Provider::Custom), "");
    }

    #[test]
    fn settings_from_before_providers_with_another_endpoint_stay_custom() {
        let conn = memory_db();
        db::set_setting(&conn, "ai_endpoint", "http://localhost:11434/v1").unwrap();
        db::set_setting(&conn, "ai_model", "llama3").unwrap();
        db::set_setting(&conn, "ai_key", "local").unwrap();
        migrate_settings(&conn).unwrap();
        assert_eq!(stored_provider(&conn), Provider::Custom);
        assert_eq!(stored_key(&conn, Provider::Custom), "local");
        assert_eq!(stored_model(&conn, Provider::Custom), "llama3");
        assert_eq!(stored_key(&conn, Provider::OpenAi), "");
    }

    #[test]
    fn a_fresh_install_starts_on_openai_with_its_default_model_and_no_key() {
        let conn = memory_db();
        migrate_settings(&conn).unwrap();
        assert_eq!(stored_provider(&conn), Provider::OpenAi);
        assert_eq!(stored_model(&conn, Provider::OpenAi), "gpt-4o-mini");
        assert_eq!(stored_key(&conn, Provider::OpenAi), "");
    }

    #[test]
    fn sorting_the_old_settings_happens_once() {
        let conn = memory_db();
        migrate_settings(&conn).unwrap();
        db::set_setting(&conn, PROVIDER_SETTING, Provider::Groq.id()).unwrap();
        db::set_setting(&conn, "ai_key", "custom-key").unwrap();
        migrate_settings(&conn).unwrap();
        assert_eq!(stored_provider(&conn), Provider::Groq);
        assert_eq!(stored_key(&conn, Provider::Custom), "custom-key");
    }

    #[test]
    fn an_unknown_stored_provider_reads_as_the_default() {
        let conn = memory_db();
        db::set_setting(&conn, PROVIDER_SETTING, "mistral").unwrap();
        assert_eq!(stored_provider(&conn), Provider::OpenAi);
    }
}
