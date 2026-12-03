//! The rules behind the Markdown notes: tags, the one-line excerpt the Notes
//! page shows, which links a note may open, when an edit is saved, and how the
//! Notes page narrows its list. Plain functions, so they are tested without a
//! window.

use std::borrow::Cow;
use std::time::Duration;

use pulldown_cmark::{Event, Options, Parser, Tag};

/// How long the editor waits after the last keystroke before it saves. Long
/// enough not to write on every letter, short enough that a crash loses little.
pub const AUTOSAVE_DELAY: Duration = Duration::from_millis(1000);

/// A tag is a few words; anything longer is cut here so a pasted paragraph
/// cannot become a chip as wide as the window.
pub const TAG_MAX_CHARS: usize = 40;

/// How many characters of a note the Notes page shows under a title.
pub const EXCERPT_CHARS: usize = 120;

/// The Markdown extensions a note is read with: the editor's toolbar talks
/// about checkboxes, and tables and strikethrough are what people paste.
pub fn markdown_options() -> Options {
    Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES
}

// ------------------------------------------------------------------------ tags

/// Tags as they are kept: trimmed, inner runs of spaces made one, cut at
/// `TAG_MAX_CHARS`, empty ones dropped, and the first spelling of a tag kept
/// when it comes again in another case. The order they were added in stays.
pub fn normalize_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = clean_tag(tag);
        if tag.is_empty() {
            continue;
        }
        if !out.iter().any(|kept| kept.to_lowercase() == tag.to_lowercase()) {
            out.push(tag);
        }
    }
    out
}

fn clean_tag(tag: &str) -> String {
    let joined = tag.split_whitespace().collect::<Vec<_>>().join(" ");
    // A leading '#' is how people type tags elsewhere; the chip shows the word.
    let joined = joined.trim_start_matches('#').trim();
    joined.chars().take(TAG_MAX_CHARS).collect::<String>().trim_end().to_string()
}

/// Adds what was typed in the tag field. Commas split it, so "rust, egui"
/// adds two. Returns whether the list changed.
pub fn add_tags(tags: &mut Vec<String>, typed: &str) -> bool {
    let before = tags.len();
    let merged = normalize_tags(tags.iter().map(String::as_str).chain(typed.split(',')));
    *tags = merged;
    tags.len() != before
}

/// Tags as the database keeps them: a JSON list, so a tag may hold a comma.
pub fn tags_to_db(tags: &[String]) -> String {
    serde_json::to_string(tags).unwrap_or_else(|_| "[]".to_string())
}

/// Reads the database's tag list. Something unreadable is no tags, not an
/// error: the note itself is still there to show.
pub fn tags_from_db(stored: &str) -> Vec<String> {
    let list: Vec<String> = serde_json::from_str(stored).unwrap_or_default();
    normalize_tags(list.iter().map(String::as_str))
}

// --------------------------------------------------------------------- excerpt

/// The note's first line with words in it, without its Markdown marks, cut at
/// `max_chars` with an ellipsis. Empty for a note with no words.
pub fn excerpt(body: &str, max_chars: usize) -> String {
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim();
        // A fenced block's fence lines carry no words; the code inside does.
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        let text = if in_fence {
            trimmed.to_string()
        } else {
            plain_text(trimmed)
        };
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            return cut(&text, max_chars);
        }
    }
    String::new()
}

/// The words of one line of Markdown: emphasis, headings, list and quote marks
/// and link targets dropped, link and image text kept.
fn plain_text(line: &str) -> String {
    let mut out = String::new();
    for event in Parser::new_ext(line, markdown_options()) {
        match event {
            Event::Text(text) | Event::Code(text) => out.push_str(&text),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {}
        }
    }
    out
}

fn cut(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

// --------------------------------------------------------------------- preview

/// The note as the preview reads it: every image turned into a plain link to
/// it, so a note never makes the app load a picture from disk or the web. The
/// note itself is not changed; this is only what is drawn.
pub fn without_images(body: &str) -> Cow<'_, str> {
    let mut bangs = Vec::new();
    for (event, range) in Parser::new_ext(body, markdown_options()).into_offset_iter() {
        if let Event::Start(Tag::Image { .. }) = event {
            // An image's source starts with the '!' of `![alt](src)` or
            // `![alt][ref]`; without it the same text is a link.
            if body[range.clone()].starts_with('!') {
                bangs.push(range.start);
            }
        }
    }
    if bangs.is_empty() {
        return Cow::Borrowed(body);
    }
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    for at in bangs {
        out.push_str(&body[from..at]);
        from = at + 1;
    }
    out.push_str(&body[from..]);
    Cow::Owned(out)
}

// ----------------------------------------------------------------------- links

/// What a click on a link in a note does.
#[derive(Debug, PartialEq)]
pub enum LinkAction {
    /// An ordinary web page: the system browser opens it.
    Browser,
    /// A YouTube video: Unlisted opens it, at the time the link names if any.
    InApp { video_id: String, seconds: Option<f64> },
    /// Anything that is not http or https (`file:`, `javascript:`, custom
    /// schemes, relative paths): nothing happens.
    Refused,
}

/// Sorts a link from a note. Only http and https are ever handed on.
pub fn classify_link(link: &str) -> LinkAction {
    let Ok(url) = reqwest::Url::parse(link.trim()) else {
        return LinkAction::Refused;
    };
    if url.scheme() != "http" && url.scheme() != "https" {
        return LinkAction::Refused;
    }
    match youtube_video(&url) {
        Some((video_id, seconds)) => LinkAction::InApp { video_id, seconds },
        None => LinkAction::Browser,
    }
}

/// The video and start time of a YouTube watch link: `youtube.com/watch?v=`,
/// `youtu.be/<id>`, `/shorts/<id>` and `/live/<id>`, with `t=` or `start=`.
fn youtube_video(url: &reqwest::Url) -> Option<(String, Option<f64>)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let mut segments = url.path_segments()?.filter(|segment| !segment.is_empty());
    let id = match host {
        "youtu.be" => segments.next()?.to_string(),
        "youtube.com" | "m.youtube.com" | "music.youtube.com" => match segments.next()? {
            "watch" => url.query_pairs().find(|(key, _)| key == "v")?.1.into_owned(),
            "shorts" | "live" | "embed" => segments.next()?.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    if !unlisted_youtube::is_video_id(&id) {
        return None;
    }
    let seconds = url
        .query_pairs()
        .find(|(key, _)| key == "t" || key == "start")
        .and_then(|(_, value)| parse_start(&value))
        // A `#t=90` fragment is the older form of the same link.
        .or_else(|| url.fragment().and_then(|f| f.strip_prefix("t=")).and_then(parse_start));
    Some((id, seconds))
}

/// `90`, `90s`, `1m30s` or `1h2m3s`, as seconds.
fn parse_start(value: &str) -> Option<f64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds as f64);
    }
    let mut total = 0u64;
    let mut number = String::new();
    let mut any = false;
    for ch in value.chars() {
        if ch.is_ascii_digit() {
            number.push(ch);
            continue;
        }
        let amount: u64 = number.parse().ok()?;
        number.clear();
        total += match ch {
            'h' => amount * 3600,
            'm' => amount * 60,
            's' => amount,
            _ => return None,
        };
        any = true;
    }
    (any && number.is_empty()).then_some(total as f64)
}

// -------------------------------------------------------------------- autosave

/// Whether the editor should write the note now: when there is something
/// unsaved and either the typing has paused for `AUTOSAVE_DELAY` or the note
/// is being left (another video, another page, the app closing).
pub fn should_save(dirty: bool, idle: Duration, leaving: bool) -> bool {
    dirty && (leaving || idle >= AUTOSAVE_DELAY)
}

// ---------------------------------------------------------------------- filter

/// What the Notes page searches one row by, lowercased once when the list is
/// read rather than on every frame.
pub fn search_text(title: &str, channel: &str, body: &str, tags: &[String]) -> String {
    let mut text = String::with_capacity(title.len() + channel.len() + body.len() + 16);
    for part in [title, channel, body] {
        text.push_str(&part.to_lowercase());
        text.push('\n');
    }
    for tag in tags {
        text.push_str(&tag.to_lowercase());
        text.push('\n');
    }
    text
}

/// Whether a row stays in the list: every word of the search is somewhere in
/// its text, and it carries every selected tag (more tags narrow).
pub fn matches(search_text: &str, tags: &[String], query: &str, selected_tags: &[String]) -> bool {
    let query = query.to_lowercase();
    let words_match = query.split_whitespace().all(|word| search_text.contains(word));
    let tags_match = selected_tags
        .iter()
        .all(|wanted| tags.iter().any(|tag| tag.eq_ignore_ascii_case(wanted)));
    words_match && tags_match
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| tag.to_string()).collect()
    }

    #[test]
    fn tags_are_trimmed_deduplicated_ignoring_case_and_keep_their_order() {
        assert_eq!(
            normalize_tags(["  rust ", "Egui", "", "RUST", "boss   fights", "#guide", "egui"]),
            owned(&["rust", "Egui", "boss fights", "guide"])
        );
    }

    #[test]
    fn a_long_tag_is_cut_to_a_few_words() {
        let long = "word ".repeat(30);
        let tags = normalize_tags([long.as_str()]);
        assert_eq!(tags.len(), 1);
        assert!(tags[0].chars().count() <= TAG_MAX_CHARS);
        assert!(!tags[0].ends_with(' '));
    }

    #[test]
    fn typing_tags_with_commas_adds_each_once() {
        let mut tags = owned(&["rust"]);
        assert!(add_tags(&mut tags, "egui, Rust ,  guide"));
        assert_eq!(tags, owned(&["rust", "egui", "guide"]));
        assert!(!add_tags(&mut tags, " , RUST"));
        assert_eq!(tags, owned(&["rust", "egui", "guide"]));
    }

    #[test]
    fn tags_survive_the_database_and_bad_rows_read_as_none() {
        let tags = owned(&["a, b", "c"]);
        assert_eq!(tags_from_db(&tags_to_db(&tags)), tags);
        assert!(tags_from_db("not json").is_empty());
        assert!(tags_from_db("").is_empty());
    }

    #[test]
    fn the_excerpt_is_the_first_line_with_words_without_markdown_marks() {
        assert_eq!(excerpt("\n\n# Boss *guide*\nmore", 80), "Boss guide");
        assert_eq!(excerpt("- [ ] **buy** the `map`", 80), "buy the map");
        assert_eq!(excerpt("> see [the wiki](https://example.com) first", 80), "see the wiki first");
        assert_eq!(excerpt("1. step one", 80), "step one");
        assert_eq!(excerpt("```rust\nfn main() {}\n```", 80), "fn main() {}");
        assert_eq!(excerpt("---\n\n   \nText after a rule", 80), "Text after a rule");
        assert_eq!(excerpt("  \n\n", 80), "");
    }

    #[test]
    fn the_excerpt_is_cut_with_an_ellipsis() {
        let text = excerpt("one two three four five six", 12);
        assert_eq!(text, "one two thr…");
        assert_eq!(text.chars().count(), 12);
    }

    #[test]
    fn images_in_a_note_are_drawn_as_links() {
        assert_eq!(
            without_images("See ![the map](https://example.com/map.png) here"),
            "See [the map](https://example.com/map.png) here"
        );
        assert_eq!(
            without_images("![a](x.png) and ![b][ref]\n\n[ref]: file:///c.png"),
            "[a](x.png) and [b][ref]\n\n[ref]: file:///c.png"
        );
        // Code is left as it was written.
        assert!(matches!(without_images("`![a](x.png)`"), Cow::Borrowed(_)));
        assert!(matches!(without_images("No pictures"), Cow::Borrowed(_)));
    }

    #[test]
    fn web_links_open_in_the_browser_and_other_schemes_are_refused() {
        assert_eq!(classify_link("https://example.com/page"), LinkAction::Browser);
        assert_eq!(classify_link("http://example.com"), LinkAction::Browser);
        assert_eq!(classify_link("https://www.youtube.com/@channel"), LinkAction::Browser);
        for link in [
            "file:///C:/Windows/notepad.exe",
            "javascript:alert(1)",
            "steam://run/1",
            "mailto:a@example.com",
            "relative/page.md",
            "#heading",
            "",
        ] {
            assert_eq!(classify_link(link), LinkAction::Refused, "{link:?}");
        }
    }

    #[test]
    fn youtube_links_open_in_the_app_at_their_time() {
        let at = |id: &str, seconds: Option<f64>| LinkAction::InApp { video_id: id.into(), seconds };
        assert_eq!(classify_link("https://www.youtube.com/watch?v=jNQXAC9IVRw&t=42"), at("jNQXAC9IVRw", Some(42.0)));
        assert_eq!(classify_link("https://youtu.be/jNQXAC9IVRw?t=1m30s"), at("jNQXAC9IVRw", Some(90.0)));
        assert_eq!(classify_link("https://m.youtube.com/watch?t=1h2m3s&v=jNQXAC9IVRw"), at("jNQXAC9IVRw", Some(3723.0)));
        assert_eq!(classify_link("https://youtube.com/watch?v=jNQXAC9IVRw"), at("jNQXAC9IVRw", None));
        assert_eq!(classify_link("https://www.youtube.com/shorts/jNQXAC9IVRw"), at("jNQXAC9IVRw", None));
        assert_eq!(classify_link("https://www.youtube.com/watch?v=jNQXAC9IVRw#t=15"), at("jNQXAC9IVRw", Some(15.0)));
        // Not a video id, or a time that is not one: the link still opens,
        // without the time, or in the browser.
        assert_eq!(classify_link("https://www.youtube.com/watch?v=short"), LinkAction::Browser);
        assert_eq!(classify_link("https://youtu.be/jNQXAC9IVRw?t=soon"), at("jNQXAC9IVRw", None));
        assert_eq!(classify_link("https://notyoutube.com/watch?v=jNQXAC9IVRw"), LinkAction::Browser);
    }

    #[test]
    fn a_note_saves_after_a_pause_or_when_it_is_left() {
        let pause = AUTOSAVE_DELAY;
        assert!(!should_save(false, pause * 5, true), "nothing to save");
        assert!(!should_save(true, pause / 2, false), "still typing");
        assert!(should_save(true, pause, false));
        assert!(should_save(true, Duration::ZERO, true), "leaving saves at once");
    }

    #[test]
    fn the_filter_finds_text_title_channel_and_tag() {
        let tags = owned(&["Boss", "guide"]);
        let text = search_text("Hollow Knight run", "Fireb0rn", "Key behind the **waterfall**", &tags);
        assert!(matches(&text, &tags, "", &[]));
        assert!(matches(&text, &tags, "waterfall", &[]));
        assert!(matches(&text, &tags, "HOLLOW", &[]));
        assert!(matches(&text, &tags, "fireb0rn", &[]));
        assert!(matches(&text, &tags, "boss", &[]));
        assert!(matches(&text, &tags, "knight key", &[]), "every word, in any order");
        assert!(!matches(&text, &tags, "silksong", &[]));
    }

    #[test]
    fn selected_tags_narrow_the_list() {
        let both = owned(&["boss", "guide"]);
        let one = owned(&["boss"]);
        let text_both = search_text("a", "", "", &both);
        let text_one = search_text("b", "", "", &one);
        let boss = owned(&["Boss"]);
        assert!(matches(&text_both, &both, "", &boss));
        assert!(matches(&text_one, &one, "", &boss));
        let boss_guide = owned(&["boss", "guide"]);
        assert!(matches(&text_both, &both, "", &boss_guide));
        assert!(!matches(&text_one, &one, "", &boss_guide));
    }
}
