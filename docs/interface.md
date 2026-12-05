# Interface

How UnlistD looks and what each page does. [Back to the README](../README.md)

Drawn by egui itself: no HTML, no CSS, no icon font. The default look is a
quiet black workspace: the canvas and the sidebar are black, one raised plane
holds cards, fields and menus, hairlines separate them, and a single blue marks
the primary action, keyboard focus, links and the progress of what is playing.
A chosen tab or chip is a neutral fill, so the blue always means "this is the
action". Buttons change under the pointer and while held, and a control with
keyboard focus shows a ring. **Color theme** in Settings > Interface also has
**Classic** (the earlier blue-grey and red), **OLED black** and **YouTube
dark**. Every colour, radius, type size and button lives in `src/theme.rs`.

Icons are bundled [Lucide 0.468.0](https://github.com/lucide-icons/lucide/tree/f12b0de177fbc2a6795e99be065887e72b237123) glyphs ([license](assets/lucide/LICENSE)), and the type is Inter. The layout is a sidebar
with navigation, your subscriptions and what is playing now; a top bar with
search and sync state; and a scrolling content area.

### Icon skins

Player and status icons can be replaced without rebuilding. A skin is a folder
under the app data directory:

- macOS: `~/Library/Application Support/UnlistD/skins/`
- Windows: `%APPDATA%\UnlistD\skins\`
- Linux: `~/.local/share/unlistd/skins/`

Each folder contains `skin.json` and white-on-transparent PNG masks. Pick it in
Settings → Interface → Icon skin, then use **Rescan skins** after adding or
editing one. `UNLISTD_SKINS_DIR` points at a portable skins folder and
`UNLISTD_ICON_SKIN=<name>` forces a skin for one launch. Missing entries fall
back to the bundled Lucide glyphs.

On macOS the dropdown also offers **SF Symbols (macOS)**. That mode asks AppKit
for Apple's system symbols at runtime, so no SF Symbols files are stored in the
app or the skin pack. It is intentionally not available on Windows, where Apple
does not license the symbols; use Reel there.

| Area | What it does |
| --- | --- |
| Search | Channels and videos, live suggestions as you type, and recommended searches from the channels you watch most |
| Subscriptions | Latest uploads plus a Continue watching shelf with resume points; your own tabs of chosen channels; channels can be hidden from the main feed without unsubscribing |
| Podcasts | A search that finds only podcasts, the podcasts you follow (apart from subscriptions), and their newest episodes |
| Channel | Banner, avatar, subscriber count, subscribe toggle, full upload list, and a Podcasts tab when the channel has podcasts |
| Watch | Player overlay, description, chapters, next-part button, comments, notes, AI summary, and Up next |
| Saved and Playlists | A save button on every video; local playlists with watched progress, YouTube playlist search, and a queue that survives restarts |
| Notes | A Markdown note and tags for any video, gathered on one page; notes stay on this device |
| History | Resume points, per-item progress, remove and clear |
| Downloads | Videos saved to disk: progress, cancel, retry, open |
| Statistics | Total/weekly watch time, videos opened, streak, 30-day chart, top channels |
| Settings | Six tabs: Playback (with SponsorBlock), Interface, Views, Account, Library (history, import and export, sync, local data) and AI summaries |

Settings > Interface has two optional transitions: the sidebar can reveal itself
when the pointer touches the left edge (the top-bar button then pins it open),
and opening a video can grow the clicked thumbnail into the player instead of
cutting to the new page. Animation speed (Slow / Normal / Fast) scales both the
sidebar slide and the video open/close transitions; Normal is the default and
Reset returns to it. The top bar and the window buttons hide until the pointer
touches the top edge of the window; "Keep the top bar and window buttons pinned"
in the same card keeps them shown. Channel pages load their next page as you approach the end
of the grid, so there is no button to press.

Settings > Views leaves parts of pages out: Up next, the description and the
comments on the watch page, and the titles under search results. Comments are
not asked for while they are switched off. Each switch acts at once and is
synced with the other interface preferences.

### Subscriptions tabs and hidden channels

The Subscriptions page has a tab row: **All**, then tabs you make with **+**.
A tab holds the channels you pick for it and shows only their newest videos;
**Edit tab** renames it, moves it, deletes it and picks its channels. A channel
does not have to be a subscription to be in a tab: **Add to tab** on any
channel's page puts it in one, and such a channel stays out of **All**.

A subscription can be left out of **All** without unsubscribing: untick it
under **Edit feed**, or press **Hide from feed** on its page. It stays in the
sidebar and in its tabs, and ticking it or **Show in feed** brings it back.
Tabs and hidden channels are part of sync and of the library file.

### Podcasts

A podcast on YouTube is a playlist its owner marked as one. The Podcasts page
has its own search, which lists podcasts only; **Follow** keeps one in
**Following**, apart from your channel subscriptions, and **New episodes** shows
the newest episodes of everything followed. Opening a podcast shows its cover,
description and episodes, and its channel's name leads to the channel's
Podcasts tab. Nothing is written to YouTube, and it works without signing in.

### Keep playing while you browse

A playing video keeps playing when you open another page. Settings > Playback >
"When you browse away from a playing video" chooses where its picture goes:

- **Mini player** (the default): a small picture in the corner of the window
  that can be dragged, with play/pause, back to the video, pop out and close.
- **Sound only**: no picture; the video is heard.
- **Pop-out window**: the picture moves to its own window.

The **Pop out** button of the player puts the picture in its own window at any
time. That window shows its controls under the pointer, among them a pin that
keeps it above every other window; Settings has switches for "on top" and for a
window without a border, which is then moved by dragging the picture.

**Now playing** sits at the bottom of the sidebar while something plays: the
title and the channel, play/pause and stop under the pointer, and a click
returns to the video.

### AI summaries

Off until you turn them on in Settings > AI summaries. **Summarize** on a video
sends its caption text, title and channel name to the provider you chose:
**OpenAI**, **OpenRouter**, **Groq**, or **Custom** for any other
OpenAI-compatible endpoint, a local server included. Each provider keeps its
own key and model, so choosing another provider never sends it a key that is
not its own. Keys stay in the local database and are never synced.

Under **Summarize** is a chat with the video. Ask for anything: a checklist of
the steps, every tool it mentions, a translation, an answer to a question, and
then follow up. **Ask** (or Ctrl+Enter) sends the whole conversation with the
transcript, since the provider remembers nothing between requests. Each
video's chat is kept in the local database, so it is there when you come back;
**Clear** deletes it. Chats, like summaries and notes, stay on this device and
are never synced or exported. A chat is only ever sent back to the provider it was
asked of, and with Custom to the same address: switch either and the earlier
turns stay on screen but are not
sent to the new one. A long chat sends its latest turns, up to 40,000
characters, with the transcript.

**Browse models** in Settings lists what the provider offers, with a search.
OpenRouter's list shows each model's context and price per million tokens and
needs no key; OpenAI's, Groq's and a custom endpoint's need the key. A click
puts the model in the Model field.

| Provider | Starts with |
| --- | --- |
| OpenAI | `gpt-6-luna` |
| OpenRouter | `openai/gpt-6-luna` |
| Groq | `openai/gpt-oss-120b` (Groq shut `llama-3.3-70b-versatile` down in August 2026; a saved choice of it reads as this) |
| Custom | `gpt-6-luna`, until you name the model your server runs |

Current models think before they answer and refuse a `temperature`, so none is
sent to OpenAI, OpenRouter or Groq, and each answer may use up to 8,000 tokens,
thinking included. Up to 150,000 characters of transcript go with a request.


## Light appearance and video windows

Choose **UnlistD Light** under **Settings → Interface → Color theme**.
Playback uses the single surface selected under **When you browse away from a
playing video**. Drag the mini player's top-left corner or the pop-out's
bottom-right corner to resize it at 16:9.
