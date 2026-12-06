<p align="center">
  <img src="assets/brand/unlistd.svg" width="112" height="112" alt="The UnlistD logo: a list with one line missing and a blue play mark in its place">
</p>

<h1 align="center">UnlistD</h1>

<p align="center">
  <strong>Watch YouTube. Stay unlisted.</strong><br>
  A native desktop client for Windows, written in Rust.<br>
  No browser engine, no account, no telemetry. Your library lives on your own machine.
</p>

<p align="center">
  <img alt="Windows 10 and 11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-346bf1?style=flat-square">
  <img alt="Rust 1.92 or newer" src="https://img.shields.io/badge/Rust-1.92%2B-346bf1?style=flat-square">
  <img alt="Licence: AGPL-3.0-only" src="https://img.shields.io/badge/licence-AGPL--3.0--only-346bf1?style=flat-square">
</p>

<p align="center">
  <a href="#what-it-does">What it does</a> ·
  <a href="#install">Install</a> ·
  <a href="#what-it-sends-and-to-whom">Privacy</a> ·
  <a href="#documentation">Documentation</a> ·
  <a href="#credits">Credits</a>
</p>

<p align="center">
  <img src="docs/screenshots/subscriptions.png" width="900" alt="The Subscriptions page: a Continue watching shelf above the newest uploads from followed channels">
</p>

On YouTube, an unlisted video plays for whoever has the link and appears on no
list. UnlistD does the same for the person watching: you see everything, and
you are on nobody's list.

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>Native</h3>
      egui draws the whole interface and libmpv plays the video. There is no
      browser engine behind it, and a video starts about a second after the
      click.
    </td>
    <td width="33%" valign="top">
      <h3>Private</h3>
      It works without an account and reports nothing to anyone. Every request
      it makes is listed <a href="#what-it-sends-and-to-whom">below</a>.
    </td>
    <td width="33%" valign="top">
      <h3>Yours</h3>
      Subscriptions, playlists, history and notes live in one local database.
      Sync copies it to a cloud folder you already have, with no server in
      between, and never to anyone else.
    </td>
  </tr>
</table>

## What it does

| Part | What you get |
| --- | --- |
| **Subscriptions** | The newest uploads from the channels you follow, a Continue watching shelf, your own tabs of chosen channels, and channels you can hide from the main feed without unsubscribing. |
| **Search** | Videos, channels and playlists, with suggestions as you type. |
| **Podcasts** | A search that finds only podcasts, the ones you follow kept apart from subscriptions, and their newest episodes. |
| **Watching** | Chapters, a next-part button, comments, Up next, a sleep timer, and quality up to 2160p. |
| **Keep playing** | Leave the page and the video carries on: a mini player in the corner, its own window that can stay on top, or sound only. |
| **Cast** | Play a video on a Chromecast or a TV with Google Cast on your network. The player turns into its remote: play, pause, seek, volume, speed and quality. |
| **SponsorBlock** | Skips sponsor segments by default, without telling the service which video you are watching. |
| **Saved, playlists, queue** | A save button on every video, local playlists with watched progress, and a queue that survives a restart. |
| **Notes** | A Markdown note and tags for any video, gathered on one page. |
| **Downloads** | Save a video to disk, two at a time, with progress, cancel and retry. |
| **AI summaries and questions** | Off until you turn them on. Summarize a video, or chat with it: ask for anything in your own words and follow up, with each video's conversation kept on your machine. Your own key for OpenAI, OpenRouter, Groq or any compatible endpoint, a local one included, with a model picker for each. |
| **History and statistics** | Resume points, watch time by day and by channel, and a streak. |
| **Sync** | One file in Google Drive, OneDrive, iCloud Drive, Dropbox or nine other providers, a plain folder, WebDAV, or rclone. |
| **Your account, if you want it** | Sign in once and UnlistD copies your subscriptions, playlists, Watch later, Liked videos and history into the local library. It never writes anything back. |

<p align="center">
  <img src="docs/screenshots/watch.png" width="49%" alt="The watch page: the player with its controls, the description, chapters and Up next">
  <img src="docs/screenshots/settings.png" width="49%" alt="The Settings page with its six tabs, open on Playback">
</p>

## Install

UnlistD runs on 64-bit Windows 10 and 11.

No release has been published yet, so for now it is built from source. You need
Rust from rustup (`stable-x86_64-pc-windows-gnu`) and one folder holding MinGW,
libmpv and yt-dlp; [Building](docs/building.md#build-on-windows) says where to
get each.

```powershell
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps build
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps run
```

When a release is tagged, the workflow attaches an installer
(`UnlistD-<version>-windows-x64-setup.exe`) that installs for the current user
without an administrator prompt and adds a Start menu entry, and a zip of the
same files. Both are unsigned, so Windows may show SmartScreen: **More info**,
then **Run anyway**.

Two helpers are optional. Put `ffmpeg.exe` next to the program, or on `PATH`,
to turn on downloads. Install [Streamlink](https://streamlink.github.io/) for
steadier live streams.

> UnlistD was called RustTube until December 2026. A copy that was installed
> under the old name moves its library, settings and sign-in to the new folders
> the first time UnlistD starts, and sync picks up the old sync file; see
> [Moving from RustTube](docs/sync.md#moving-from-rusttube).

## What it sends, and to whom

There is no UnlistD account, no telemetry and no server of its own. This is
everything that leaves your machine:

| To | What | When |
| --- | --- | --- |
| **YouTube** | Searches, pages, feeds, thumbnails and streams, asked for without an account. One request for YouTube's home page at launch, for the anonymous visitor value the player request carries. | Always |
| **GitHub** | One request a day for the newest release. | Until you turn it off in Settings |
| **SponsorBlock** | Four characters of a hash of the video ID and the category names. Never the ID itself. | Until you turn it off |
| **An AI provider** | The caption text, title and channel of a video you ask it to summarize. | Only after you enable it and add a key |
| **Your sync target** | The library snapshot, written into your own cloud folder, WebDAV server or rclone remote. | While sync is on. Until you have saved a sync setting of your own, each launch looks for the folders of cloud clients on the machine, and if it finds exactly one provider it turns sync on for it. Saving **Off** in Settings ends that |
| **Your network** | An mDNS question, "which Google Cast devices are here?". | While the Cast menu is open, and half a minute after |
| **The device you cast to** | The title, the channel name, and where on this computer to fetch the video and its thumbnail. The device fetches both from UnlistD, never from YouTube. | Only while you cast |

Signing in to YouTube is optional. It is the one place a web view is used
(Google's own sign-in page), and while you are signed in, the requests that
read your account carry its cookies. There is one more use of them: when
YouTube refuses to play anything without a sign-in, a video you open is asked
for with your account, by giving yt-dlp a private copy of the cookies that is
deleted when it has run. A setting turns that off. Nothing is ever written to
YouTube: no likes, no comments, no subscriptions, and what you watch is not
reported to the account's history. [Signing in](docs/account.md) has the
details.

## Documentation

| Page | What is in it |
| --- | --- |
| [Interface](docs/interface.md) | The pages, the four colour themes, icon skins, feed tabs, podcasts, keep playing, AI summaries |
| [Playback](docs/playback.md) | How a video is found and started, live streams, chapters, SponsorBlock, downloads, gamepads, keyboard shortcuts |
| [Data and sync](docs/sync.md) | Where the library lives, cloud sync and its merge rules, Google Takeout, import and export |
| [Signing in](docs/account.md) | What signing in does and reads, and what happens when YouTube asks for a sign-in before it plays anything |
| [Building](docs/building.md) | Building on Windows, the release workflow, updates, the source layout, the tests |
| [Known limitations](docs/limitations.md) | What it does not do, or does not do well yet |

## Status

Windows is where UnlistD is developed and tested. The code
also builds for macOS, but the features that came with the direct YouTube core
have not been run on a Mac, and signing in is Windows-only.

UnlistD talks to endpoints YouTube does not document and changes without
notice. When YouTube reshapes a page, that page shows an error until UnlistD
is updated; playback usually keeps working.

## Licence

UnlistD is distributed under the GNU Affero General Public License, version 3
only. The text is in [LICENSE](LICENSE), and [NOTICE](NOTICE) says which parts
came from where.

## Credits

UnlistD stands on other people's work.

**Where the code came from**

- [RustTube](https://github.com/throwin5s/RustTube) by throwin5s is the app
  UnlistD was forked from. Its embedded player, local library, cloud sync and
  statistics are the base everything here is built on.
- [tubetui](https://github.com/polblancoo/tubetui) by polblancoo is where the
  YouTube request and the response parsers in `crates/youtube` were ported
  from. [NOTICE](NOTICE) lists the files.

**Read to learn how YouTube answers**

- [yt-dlp](https://github.com/yt-dlp/yt-dlp), for how a session is carried and
  which client YouTube serves streams to.
- [NewPipe Extractor](https://github.com/TeamNewPipe/NewPipeExtractor) and
  [FreeTube](https://github.com/FreeTubeApp/FreeTube), for channel feeds,
  Google Takeout files and how gently to fetch.
- [YouTube.js](https://github.com/LuanRT/YouTube.js) and
  [ytmusicapi](https://github.com/sigma67/ytmusicapi), for the shape of
  account requests.

**What it runs on**

- [mpv](https://mpv.io/) plays every video, through libmpv.
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) finds a stream when YouTube's own
  answer is refused, and does the downloads.
- [egui and eframe](https://github.com/emilk/egui) draw the interface.
- [SQLite](https://sqlite.org/), through
  [rusqlite](https://github.com/rusqlite/rusqlite), holds the library.
- [SponsorBlock](https://sponsor.ajay.app/) knows where the sponsor segments
  are.
- [rclone](https://rclone.org/), [Streamlink](https://streamlink.github.io/)
  and [FFmpeg](https://ffmpeg.org/) are the optional helpers.
- [wry](https://github.com/tauri-apps/wry) and Microsoft Edge WebView2 show
  Google's sign-in page.
- [Lucide](https://lucide.dev/) drew the icons and
  [Inter](https://rsms.me/inter/) is the typeface.
- [Inno Setup](https://jrsoftware.org/isinfo.php) builds the installer.

**Where the ideas came from**

- [FreeTube](https://github.com/FreeTubeApp/FreeTube), for showing that a
  private YouTube client can be a pleasure to use.
- [Spotifast](https://github.com/crmne/spotifast), for the way it is built:
  egui for the interface and no browser engine.
- The look borrows from T3 Code's dark interface and from Apple's Human
  Interface Guidelines.
