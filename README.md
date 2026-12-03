# RustTube

A native desktop YouTube client written entirely in Rust, in the spirit of
[FreeTube](https://github.com/freetubeapp/freetube) but built the way
[Spotifast](https://github.com/crmne/spotifast) is: **egui for the interface, no
browser engine anywhere**. Subscriptions, watch history and watch-time
statistics live in local SQLite and sync between machines through cloud storage
you already own.

No Google account, no RustTube account, no telemetry, no webview, no server of
its own. Privacy is structural: the only outbound requests are the metadata and
stream lookups against YouTube, plus the updater's public
GitHub release check — no identifiers, no analytics, and the update check can be
turned off in Settings. Two features talk to a third party: SponsorBlock, on
unless you turn it off (four characters of a hash of the video ID and the
category names, never the ID itself), and AI summaries, off until you enable
them (the caption text, title and channel to the endpoint you configure).

## Interface

Drawn by egui itself: no HTML, no CSS, no icon font. The default look is a
quiet black workspace: the canvas and the sidebar are black, one raised plane
holds cards, fields and menus, hairlines separate them, and a single blue marks
the primary action, keyboard focus, links and the progress of what is playing.
A chosen tab or chip is a neutral fill, so the blue always means "this is the
action". Buttons change under the pointer and while held, and a control with
keyboard focus shows a ring. Settings > Interface > Appearance also has
**Classic** (the earlier blue-grey and red), **OLED black** and **YouTube
dark**. Every colour, radius, type size and button lives in `src/theme.rs`.

Icons are bundled [Lucide 0.468.0](https://github.com/lucide-icons/lucide/tree/f12b0de177fbc2a6795e99be065887e72b237123) glyphs ([license](assets/lucide/LICENSE)), and the type is Inter. The layout is a sidebar
with navigation, your subscriptions and what is playing now; a top bar with
search and sync state; and a scrolling content area.

### Icon skins

Player and status icons can be replaced without rebuilding. A skin is a folder
under the app data directory:

- macOS: `~/Library/Application Support/RustTube/skins/`
- Windows: `%APPDATA%\RustTube\skins\`
- Linux: `~/.local/share/rusttube/skins/`

Each folder contains `skin.json` and white-on-transparent PNG masks. Pick it in
Settings → Interface → Icon skin, then use **Rescan skins** after adding or
editing one. `RUSTTUBE_SKINS_DIR` points at a portable skins folder and
`RUSTTUBE_ICON_SKIN=<name>` forces a skin for one launch. Missing entries fall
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
| Watch | Player overlay, chapters, next-part button, notes, AI summary, and Up next |
| Saved and Playlists | A save button on every video; local playlists with watched progress, YouTube playlist search, and a queue that survives restarts |
| Notes | A Markdown note and tags for any video, gathered on one page |
| History | Resume points, per-item progress, remove and clear |
| Statistics | Total/weekly watch time, videos opened, streak, 30-day chart, top channels |
| Settings | Playback defaults, interface and gamepad, history, SponsorBlock, AI, cloud sync, local data |

Settings > Interface has two optional transitions: the sidebar can reveal itself
when the pointer touches the left edge (the top-bar button then pins it open),
and opening a video can grow the clicked thumbnail into the player instead of
cutting to the new page. Animation speed (Slow / Normal / Fast) scales both the
sidebar slide and the video open/close transitions; Normal is the default and
Reset returns to it. The top bar and the window buttons hide until the pointer
touches the top edge of the window; "Keep the top bar and window buttons pinned"
in the same card keeps them shown. Channel pages load their next page as you approach the end
of the grid, so there is no button to press.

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

## Playback

egui cannot decode video, so by default RustTube links **libmpv** and renders its
frames inside the app window through an OpenGL paint callback. Settings >
Playback can instead open the stream in a normal **mpv** window. Both modes use
mpv for decoding and yt-dlp for resolution; the external mode talks to mpv over
its IPC socket so history, resume points and watch time keep working.

Starting a video is kept fast deliberately:

- **One long-lived player.** The embedded libmpv instance stays alive for the
  whole session, so loading a video is a single `loadfile` command — no process
  spawn, no socket handshake. External mode likewise keeps one mpv process warm;
  stopping returns it to idle instead of tearing it down.
- **One HLS variant, cached.** `src/stream.rs` first asks YouTube's visionOS
  InnerTube player response for the HLS master playlist (typically ~0.1–0.2 s),
  then picks the best variant at or below the selected quality and hands *that*
  to mpv. If YouTube refuses that response, the existing `yt-dlp` path resolves
  the same master instead. Auto uses 1080p; 2160p, 1440p, 1080p, 720p, 480p and
  360p can be chosen from the player or Settings. Under that cap it takes the
  tallest stream, at 60 fps before 30, in H.264 before VP9, and never an HDR
  stream while an SDR one exists. Opening one variant instead
  of the master skips subtitle playlists and ffmpeg's variant probing: measured
  **~1.0 s click-to-first-frame**, against ~7 s when mpv resolves YouTube
  itself. Streams are cached per video and quality, and changing quality while
  playing reloads the same position and pause state.
- **Prefetch on hover.** Resting the pointer on a card for 140 ms starts the
  resolution, so a click usually finds the URL already waiting. Resting on a
  video in any list, rows included, also loads its page details, which are kept
  for five minutes and answer the click from memory.
- **Immediate feedback.** The player bar appears the moment you click and shows
  "Starting…" until mpv reports a real position, so the app never looks stuck.

Why HLS rather than the direct DASH URLs `yt-dlp -g` prints: YouTube now answers
403 to those unless the client carries a PO token, which mpv does not. ffmpeg
fetching HLS segments is accepted, so playback goes through that path. If a
video has no HLS manifest at all, the resolver falls back to the Android
client's muxed stream (360p, but still fetched successfully), and then to mpv's
own yt-dlp hook.

Playback state arrives through libmpv's event loop, which observes `time-pos`,
`duration`, `pause` and `eof-reached`. That drives the UI *and* the statistics
honestly — watch time only accrues while mpv reports playing. The video surface
itself is clickable, and its overlay has a slim seek bar with a hover timestamp,
play/pause, 10-second skips, mute, fullscreen and a **Playback settings** menu
for volume, quality and speed. The bookmark menu saves videos or adds them to a
playlist. The wide-player toggle lives in Settings > Playback. Speed, mute and quality
persist in the settings table. When YouTube's watch page cannot be read or has
no description, RustTube asks the bundled yt-dlp for public metadata without
interrupting playback.

Hover previews use a separate muted, looping libmpv instance. After 140 ms the
stream is prefetched; after 700 ms the thumbnail plays from 10% of its duration
(clamped to 5–30 seconds) with a small **Preview** badge. They work in the card
grid, the related rail and History, stop when the pointer leaves the thumbnail,
and stay on the poster for live items. Settings > Playback can disable them.

**Hardware decoding** in Settings > Playback says whether the graphics card may
decode video in the built-in player and in previews: **Auto** lets it, **Off**
decodes on the processor, for a machine where the picture goes black or
stutters. The choice stays on the device and applies at once.

On Windows, Auto copies each decoded frame back from the graphics card
(`hwdec=auto-copy`). Checked on one machine (Core i9-13900KS, RTX 4090,
2026-11-29) with a 4K 60 fps video played for a minute at 1080p and at 2160p,
Auto and Off were equally smooth: one to three dropped frames either way, none
skipped by the decoder, no black or broken picture. Auto used a little more
processor time at 1080p and a little less at 2160p, so on a fast processor the
two differ little; a slower one should gain more from Auto at 1440p and above.

Live streams play through the same built-in path, with no resume point, chapters
or SponsorBlock lookup, and a stream that has not started shows when it is
scheduled instead of trying to play. When
[Streamlink](https://streamlink.github.io/) is installed (on `PATH` or next to
the exe), RustTube asks it for the URL of a live stream you open and falls back
to the built-in path if it has none within 8 seconds; it is run with
`--no-config`, so its own cookies and headers are never sent. **Use Streamlink
for live streams when installed** in Settings > Playback turns that off.

### Chapters, queue and sleep timer

A description with leading timestamps becomes a clickable chapter list under the
video; **N** jumps to the next chapter. When the related list has the following
part or episode from the same channel, the title row gets a **Next** button. The
queue is saved locally and survives restarts. The player settings menu has a
sleep timer: 15, 30 or 60 minutes, or stop at the end of the video (**T** cycles
it).

### SponsorBlock

On by default; Settings turns it off. RustTube asks the public SponsorBlock API
(`sponsor.ajay.app`) which ranges in the current video are skippable and jumps
over the categories you choose. The lookup does not name the video: it sends
the first four characters of the SHA-256 of the video ID and picks its own
video out of every answer that shares them. No account, history or watch
position is sent. The player menu lists the segments it found.
Mute and highlight submissions are ignored; only `skip` actions are used.

### Downloads

Right-click a video card, or open the bookmark menu on the watch page, and
choose **Download**. The **Downloads** page lists every entry, newest first,
with its progress, speed and time left. Two downloads run at once and the rest
wait. An entry can be cancelled while it waits or runs, retried after a
failure, and opened or shown in its folder once it is saved. Removing an entry
from the list never deletes the saved file.

Downloads need `ffmpeg`: YouTube serves picture and sound as separate files,
and ffmpeg joins them. Put `ffmpeg.exe` next to `RustTube.exe` or install it on
`PATH`; without it the Download entry is disabled and says so.

Files go to `Videos\RustTube` in your user folder on Windows and
`Movies/RustTube` on macOS, named after the video's title. **Change folder…**
on the Downloads page picks another place; the choice stays on this device. The
picture is capped at the quality you have set: H.264 with AAC in
an MP4 up to 1080p, VP9 or AV1 above that. Live and upcoming videos cannot be
downloaded.

Closing RustTube stops running downloads. They are listed as interrupted the
next time, and **Retry** continues from what was already fetched. Downloads are
anonymous: `yt-dlp` is never given cookies or an account.

### Gamepads

With a standard gamepad connected, **A** plays/pauses, **X** mutes, **Y**
fullscreen, the D-pad seeks and changes volume, and the triggers change speed.
Gamepad input only applies while a video is open and can be disabled in
Settings → Interface.

### Keyboard shortcuts

Shortcuts are ignored while a text field has the keyboard.

| Key | Action |
| --- | --- |
| Space, K | Play/pause |
| J, L | Seek 10 seconds |
| Left, Right | Seek 5 seconds |
| Up, Down | Volume ±5 |
| M | Mute/unmute |
| O, P | Speed down/up |
| F | Fullscreen (the player bar has the same button) |
| N | Next chapter |
| T | Cycle the sleep timer |
| Esc | Leave fullscreen |

## Run it

Requirements:

- Rust 1.85+
- **libmpv** development files (the embedded player is linked at build time)
  - macOS: `brew install mpv`
  - Windows: a prebuilt libmpv, with `LIBMPV_DIR` pointing at the folder that
    contains `libmpv.dll.a`
- **mpv** on PATH for Settings > Playback > Separate MPV window (a path can be
  set there instead; macOS auto-detects Homebrew locations)
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) on `PATH`, or shipped next to the
  binary (`brew install yt-dlp` / `winget install yt-dlp` for development)

```bash
cargo run            # debug
cargo test           # unit + two-device sync tests
cargo build --release
```

### Build on Windows

`scripts/build-windows.ps1` builds, tests and runs with the GNU toolchain, the
same target the release uses. It needs Rust from rustup
(`stable-x86_64-pc-windows-gnu`) and one folder holding what cargo cannot fetch:

| Folder | Contents | From |
| --- | --- | --- |
| `mingw64\bin` | MinGW-w64 gcc | [WinLibs](https://winlibs.com) or MSYS2 |
| `libmpv` | `libmpv.dll.a`, `libmpv-2.dll` | the non-v3 `mpv-dev-x86_64` package in the [mpv-player-windows](https://sourceforge.net/projects/mpv-player-windows/files/libmpv/) `libmpv` folder |
| `yt-dlp` | `yt-dlp.exe` | [yt-dlp releases](https://github.com/yt-dlp/yt-dlp/releases) |
| `mpv` (optional) | `mpv.exe` | the same project's `64bit` folder; needed for the separate-window mode and the opt-in playback tests |

```powershell
.\scripts\build-windows.ps1 -Deps C:\rusttube-deps build
.\scripts\build-windows.ps1 -Deps C:\rusttube-deps test
.\scripts\build-windows.ps1 -Deps C:\rusttube-deps run -Sandbox
```

The script sets `PATH` and `LIBMPV_DIR` for its own process and changes nothing
on the machine. `run` copies `libmpv-2.dll`, `yt-dlp.exe` and
`WebView2Loader.dll` beside the exe. The last is the loader of the sign-in
view's WebView2: a GNU build links it as a DLL, where an MSVC build links it
in, and `rusttube.exe` does not start without it. The `webview2-com-sys` crate
ships it, and the build puts a copy under
`target\x86_64-pc-windows-gnu\<profile>\build`, where `run` finds it. A
Windows release zip needs it beside the exe as well.
Use `-Sandbox` for test launches: it points the app at a throwaway profile,
because a first launch on a machine with exactly one cloud client signed in
turns on cloud sync and writes into that cloud folder.

Every pull request, and every push to `main`, runs the same build and the full
test suite on a Windows runner (`.github/workflows/ci.yml`). The workflow can
also be started by hand for any branch, which additionally checks that the
macOS build still compiles.

### Cold-start benchmark

The cold-start proof is a repo script rather than a set of shell incantations.
It builds the debug binary, launches a **fresh process for every run** (so the
stream cache and hover prefetch are cold), autoplays the fixed
`dQw4w9WgXcQ` search result, reads the app's
`click → first frame` timing, and prints the mean/median/min/max:

```bash
./scripts/cold-start.sh              # current direct-InnerTube path, 5 runs
./scripts/cold-start.sh --legacy     # old yt-dlp client path, for the ~3.2 s before-style number
./scripts/cold-start.sh --fallback   # current yt-dlp fallback, with InnerTube disabled
./scripts/cold-start.sh --runs 10    # increase the sample size
```

It needs a desktop session, network access, and `yt-dlp` on `PATH` (or next to
the binary). The app is killed as soon as the first-frame line appears; raw
logs are kept in a temporary directory printed at the end. `--no-build` reuses
`target/debug/rusttube` and skips the build step.

macOS and Windows are both supported: the GL renderer has a Cocoa/OpenGL and a
WGL implementation, and the app looks for a bundled `yt-dlp` before falling
back to `PATH`.

## Releases

Pushing a `v*` tag (or running the Release workflow manually) builds both
platforms on GitHub Actions and attaches:

- `RustTube-<version>-macos-arm64.zip` — `RustTube.app` with libmpv and yt-dlp
  bundled into `Contents/Frameworks` and `Contents/MacOS`
- `RustTube-<version>-windows-x64.zip` — `RustTube.exe` with `libmpv-2.dll` and
  `yt-dlp.exe` alongside it
- `RustTube-<version>-windows-x64-setup.exe` — an installer of the same files.
  It installs for the current user into `%LOCALAPPDATA%\Programs\RustTube`
  without an administrator prompt, adds RustTube to the Start menu (and to the
  desktop if you tick that), and lists it under Windows' installed apps, where
  it can be uninstalled. Uninstalling leaves your library in
  `%APPDATA%\RustTube`. The installer is built from `installer/rusttube.iss`
  with [Inno Setup](https://jrsoftware.org/isinfo.php).

All three are unsigned. macOS needs right-click → Open the first time (or
`xattr -dr com.apple.quarantine RustTube.app`); Windows may show SmartScreen,
where More info → Run anyway works. App data stays local
(`%APPDATA%\RustTube` on Windows, `~/Library/Application Support/RustTube` on
macOS).

### Updates

Released builds update themselves. Once a day RustTube asks GitHub for the
newest release and, when it is newer, shows an **Update** button in the top bar
and in Settings > Library > Local data.

- **macOS:** `Update & restart` replaces the whole `RustTube.app` bundle —
  Frameworks, libmpv and the bundled `yt-dlp` included — checks the download
  against the SHA-256 digest GitHub publishes for that asset, and relaunches
  into the new build. It needs to be running from an `.app` bundle; a loose
  `cargo run` binary only ever reports that a release exists.
- **Windows:** `Update & restart` downloads and unpacks the release for you.
  After RustTube closes, an update helper replaces the program files in the
  existing folder and reopens `RustTube.exe`. Run the packaged `RustTube.exe`
  from a folder you can write to; no manual download or replacement is needed.
  An installed copy updates the same way, in the folder it was installed to.


On both platforms, your library and settings stay in the separate data folder
listed below.

Settings > Library > Local data has **Check for updates automatically** (on by default)
and a manual check. Publishing a release is just tagging: the workflow attaches
both platform zips and the updater matches them by name. Set
`RUSTTUBE_NO_UPDATE=1` to skip the check entirely.

The check asks GitHub without an account, so it only sees releases while the
repository is public. While it is private, Settings says that GitHub shows no
published release, and new versions have to be installed by hand.

## Data and sync

| Platform | Location |
| --- | --- |
| macOS | `~/Library/Application Support/RustTube/rusttube.db` |
| Windows | `%APPDATA%\RustTube\rusttube.db` |

### Cloud sync

Settings → Library → Cross-device sync writes **one** `rusttube-sync.json` snapshot into a
cloud folder you already have, or any WebDAV collection. Your provider's own
client moves the file; RustTube only merges it. There is no RustTube account and
no server in between.

Pick **Cloud account** and RustTube lists the clients it finds signed in on this
machine: **Google Drive, OneDrive, iCloud Drive, Dropbox, Box, pCloud, Proton
Drive, Nextcloud, MEGA, Tresorit, Yandex Disk, Jottacloud and Koofr**. It
never asks for a password — signing in to the provider's desktop app is the whole
setup — and it stores the *provider*, not a path, so the same choice means
`RustTube/rusttube-sync.json` inside that account on macOS and Windows alike.

Because no path is stored, a second machine set to the same provider picks up the
same file wherever that client mounts it (`~/Library/CloudStorage/…` on macOS, a
drive letter on Windows). On a fresh install with exactly one cloud client
signed in, RustTube adopts it automatically on first launch and syncs; otherwise
it is one click in Settings. **Sync automatically** runs a merge on launch and
every five minutes after that, always pull → merge → push.

Folder mode still works for a network share or anything else that syncs, and
WebDAV covers Nextcloud/ownCloud-style servers.

**MEGA without a desktop client** uses rclone: pick **rclone** and run the
bundled wizard once per machine (`rclone config` → new remote → choose MEGA →
email, password and 2FA code). RustTube lists the remotes rclone already has as
clickable chips and stores the path (e.g. `MegaRustTube:RustTube`) itself, so
there is nothing to retype or install, and it never stores your MEGA password.

### Merge rules

- **Subscriptions and history**: per-record last-write-wins on `updated_at`
  (unix milliseconds). Deleting writes a tombstone, so a delete on your laptop
  cannot be resurrected by an older record from your desktop.
- **Watch time**: stored per `(day, device, channel)` and each device only ever
  raises its own counters, so merging takes `max()` per row instead of summing.
  Syncing twice, or from three machines, cannot inflate your watch time.
- Every sync is *pull → merge → push merged snapshot*, so devices converge on
  the union of both. Unknown newer snapshot versions are refused, not
  overwritten.

### Import and export

Settings → Library has three buttons. Each opens a file dialog and acts at once.

**Import from Google Takeout** follows the channels you are subscribed to on
YouTube. At [takeout.google.com](https://takeout.google.com) select **YouTube
and YouTube Music** with subscriptions included, and export as **zip**. Give
RustTube the zip as it arrived, or the `subscriptions.csv` inside it; the
export can be in any language. The zip is read in memory and nothing is
unpacked to disk. Channels you already follow are left as they are, a channel
you had unsubscribed from is followed again, and the result reads like
"220 added, 30 already subscribed". The same button is on the Subscriptions
page while it is empty. Watch history and playlists from Takeout are not
imported.

**Export library** writes your subscriptions, history, watch time, saved
videos, playlists, recent searches and synced preferences to one JSON file,
the same snapshot cloud sync uses. **Import library** reads such a file and merges it by the
rules above. It adds to what is already here instead of replacing it, and it
cannot bring back something you deleted after the backup was made.

### Credentials

The WebDAV password is stored locally in the app database, never in the synced
snapshot. Use provider app passwords; a future version should move this to the
OS keychain. rclone keeps its own credentials in `rclone.conf`, outside
RustTube — the app only stores the remote path.

### When YouTube asks for a sign-in before it plays anything

YouTube sometimes refuses every anonymous request from a network until the
viewer signs in ("Sign in to confirm you're not a bot"). Nothing anonymous gets
past that, so RustTube does not keep trying: hovers and previews stop asking
for streams for half an hour, which also lets the refusal lift sooner.

If you are signed in (below), a video you open is then asked for with your
account: yt-dlp is given a private copy of the session's cookies, which is
deleted as soon as it has run. Only a video you open is asked for this way,
never a hover, a preview or a download, and nothing is written to your account.
**Play as me when YouTube asks for a sign-in** in Settings → Account turns this
off. YouTube does not support using an account outside its own apps and can
restrict one that is. If you are not signed in, the message says so and points
to Settings → Account.

### Signing in

Signing in is optional; RustTube works without an account. On Windows,
Settings → Account has a **Sign in to YouTube** button, after plain statements
of what signing in means: while you are signed in Google sees what you watch,
and using a Google account with a third-party app carries a risk to that
account.

The button opens Google's own sign-in page inside the RustTube window, in a
Microsoft Edge WebView2 (the runtime comes with Windows 10 and 11). You sign in
there as you would in a browser. When the page has gone on to YouTube's home
page, RustTube reads the view's YouTube cookies, checks them with one request
to YouTube, and keeps only YouTube's cookies in
`%LOCALAPPDATA%\RustTube\session` (`cookies.txt` and `session.json`), which
does not roam. The view had a browser profile of its own in that folder,
never your Edge profile; it is deleted as soon as the view closes. Cancel, or
leave the page, to stop; the page also closes after 10 minutes without a
sign-in.

The session is not part of cloud sync, the library export or the settings.
**Sign out** on the same card deletes it from this computer. The session stays
valid at Google until you remove it from the devices listed in your Google
account.

While you are signed in, RustTube imports the account into its own library:

- **Subscriptions**: every channel the account follows, into Subscriptions. A
  channel you follow already keeps its row; only a missing name or picture is
  filled in.
- **Watch later**: into Saved, in Watch later's order.
- **Liked videos**: into a playlist named "Liked videos".
- **Your playlists**: each into a playlist of the same name. Playlists of
  other people that the account only saved are left out.
- **Watch history**: into History, dated to the day YouTube lists each video
  under (the import's time when that day cannot be read), with no position to
  resume from.

The import runs right after you sign in, at launch once twelve hours have
passed since the last one that finished, and from **Import from YouTube now**
on the Account card. Only one runs at a time, and it starts after the window
has drawn. It reads up to 5,000 videos of each playlist (Watch later and
Liked videos included) and the latest 2,000 entries of the history; the result
line says when a cap cut a list short, and which step failed and why.

The import only adds. Nothing in the library is changed or removed, and
nothing you removed in RustTube comes back: an unsubscribed channel, a deleted
playlist, a video taken out of Saved, a playlist or History stays removed. An
imported playlist gets an id made from its YouTube id (`yt-<id>`), so a later
import adds to it instead of making a copy. The import only reads the account;
it never changes anything on YouTube, and what it reads is sent nowhere but
into the library. Once there it is ordinary library data, so cloud sync and
the library export carry it like everything else.

## Layout

```
src/main.rs    window bootstrap
src/app.rs     the egui interface: routing, views, async message pump
src/app/away.rs the mini player, the pop-out window and Now playing
src/pip.rs     where a playing video's picture goes away from its page
src/theme.rs   palette and appearances, type, buttons, painted icons, formatters
src/embed.rs   libmpv instance, OpenGL FBO renderer, egui paint callback
src/player.rs  separate mpv process, IPC commands and playback snapshots
src/stream.rs  InnerTube/yt-dlp stream resolution, memory cache, deduplicated prefetch
crates/youtube direct YouTube client: search, watch pages, channels, playlists,
               podcasts, captions, chapters and next-part matching
src/db.rs      SQLite schema, watch writes, continue-watching, merge logic
src/summary.rs AI summaries: OpenAI, OpenRouter, Groq or a custom endpoint
src/sponsor.rs SponsorBlock segment lookup by hash prefix, and skipping
src/sync.rs    folder + WebDAV backends, sync orchestration
src/downloads.rs yt-dlp download arguments, progress parsing, queue order, workers
src/tools.rs   finding helper programs, and ending one with everything it started
src/signin.rs  the Account card's wording, the sign-in view (WebView2) and its
               profile folder
```

Metadata comes from YouTube directly, through `crates/youtube`: anonymous
requests to the endpoints YouTube's own apps use, with no account and no
cookies. No other server sits in between.

## Known limitations

- Metadata comes from endpoints YouTube does not document and changes without
  notice. A page YouTube has reshaped shows an error until RustTube is updated.
  Playback still works when detail calls fail.
- No Google account features (likes, comments, subscribing on YouTube). Local
  playlists and the saved queue cover watching order; YouTube playlists can be
  searched and played but not edited.
- SponsorBlock only works when the community has segments for that video. AI summaries need your own key for OpenAI, OpenRouter, Groq or another OpenAI-compatible endpoint.
- Quality is capped at 1080p by default (`DEFAULT_MAX_HEIGHT` in
  `src/stream.rs`). 1440p and 2160p are available when selected explicitly.
- Sync is a single snapshot file. Two devices writing at the same instant can
  lose the loser's newest record until the next sync; per-record merges make
  that window small and non-destructive.
- Tombstones are kept forever; they are tiny.
- Titles in Korean, Chinese or Japanese show as boxes: the bundled Inter font
  has no glyphs for them, and no CJK font is embedded.
- Pinned to egui/eframe 0.32 because eframe 0.36 changed the `App` trait to
  `ui(&mut Ui)`; upgrading is a mechanical port of `update` → `ui`.

## Verification

`cargo test` covers payload parsing, HTML/entity cleanup, path expansion, URL
building, InnerTube → HLS stream parsing against captured fixtures, chapter
parsing, next-part matching, SponsorBlock segment filtering, merge semantics
(tombstones, stale records, idempotent stats) and a two-device folder sync round
trip.

These opt-in tests need the outside world:

```bash
cargo test mpv_plays_a_video_quickly -- --ignored --nocapture # real playback
cargo test forced_innertube_failure_plays_through_the_ytdlp_fallback -- --ignored --nocapture
cargo test -p rusttube-youtube -- --ignored --nocapture # real metadata
```
