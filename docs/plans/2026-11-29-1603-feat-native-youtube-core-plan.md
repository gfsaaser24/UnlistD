---
title: Native YouTube Core - Plan
type: feat
date: 2026-11-29
deepened: 2026-11-29
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# Native YouTube Core - Plan

## Goal Capsule

- **Objective:** Someone on Windows can search, browse, subscribe and watch YouTube in RustTube without any third-party server in between and without an account, and can switch on their own YouTube account to get their real feed, history, likes and playlists.
- **Means:** Replace the Invidious/Piped client with a direct InnerTube module (KTD1, KTD2), keep everything else the app already does, and add account features behind an opt-in sign-in (KTD8, KTD9, KTD19).
- **Authority:** The Product Contract owns behavior. Key Technical Decisions own mechanism. A unit overrides neither. Where this plan and the user's original request disagree, the request wins and the plan gets corrected.
- **Execution profile:** Six phases in the user's build order. Each phase ends with a build, test run and launch on the Windows desktop (Verification Contract).
- **Stop conditions:** Stop and ask before anything that uses the user's real Google account (signing in, reading a browser profile, capturing account responses), before pushing to any branch other than the feature branch, and when a gate decided with the user's account fails (U20, U9, and history reporting in U11). Outcomes that need a hand on the mouse are collected into one checklist per phase and handed to the user while work continues.
- **Finishing:** The executor commits per unit on `t3/native-youtube-core`. The user decides when to open a pull request and when to tag a release.

---

## Product Contract

### Summary

RustTube stops asking public Invidious and Piped servers for video information and asks YouTube directly. It gains two modes. Private is the default: no sign-in, a local subscription list that can be filled from a Google Takeout export, and a cached feed built from public channel feeds. Signed in is a switch in Settings: the user supplies their YouTube session, and the app shows their home feed, subscriptions, history, likes and playlists and can act on them. Comments, a download queue, live-stream support, faster starts and smarter quality defaults come with it.

### Problem Frame

The app's metadata depends on four public instances that YouTube rate-limits and blocks. On the user's Windows desktop today the watch-page detail call ends in `HTTP 403` from the last instance in the chain, so descriptions, related videos and likes are missing while playback itself still works. The subscriptions feed only ever loads the alphabetically first 12 channels. Nothing in the app can use a YouTube account, so the user's real subscriptions, history and playlists are out of reach. YouTube's Trending page, which the app still links to, was retired in July 2025.

The app was written for macOS and Windows but had only been released, never developed, on the user's Windows machine. Nothing ran its 99 tests, or its 6 opt-in network tests, on a push.

### Key Decisions

- **Two modes with a hard line between them.** Private sends no cookie anywhere. Signed in is opt-in and reversible. Governs R5, R10, R15, R16, R17.
- **Trending is removed, not replaced.** YouTube's `FEtrending` returns HTTP 400. Governs R8.
- **Local data stays local while signed in.** Mode chooses which source a page shows. It never copies one source into the other. Governs R17, R21, R31.
- **The account is used for feeds, actions and history reporting only.** Streams, downloads, comments, search and prefetch are anonymous in both modes. The one signed request on the watch path is the history report of R18, which the user can turn off. Account restrictions are tied to request volume, and bulk downloading under an account is the reported cause. Governs R5, R16, R18, R25.
- **Streamlink is used when installed, never bundled.** The user asked for Streamlink. Research found its YouTube plugin covers live only, through one client, and the portable build is 85 MB. Governs R26.
- **Sign-in on Chrome and Edge goes through a dedicated sign-in window.** No tool can read Chrome or Edge cookies on Windows any more. Governs R14.

### Requirements

**Platform**

- R1. The app builds, passes its tests and opens a window on Windows 10 and 11 x64 by following a recipe in the repository.
- R2. Every pull request, and every push to `main`, builds the app and runs its tests on a Windows runner, and runs the core module's tests on Linux. The repository is private, so branch pushes without a pull request do not spend runner minutes.
- R3. The self-updater installs releases of this fork only.

**Metadata from YouTube**

- R4. Search, search suggestions, watch pages, channel pages, playlists and transcripts come from YouTube directly. No request goes to an Invidious or Piped instance, and the instance setting is gone.
- R5. In Private mode no cookie, account identifier or sign-in state is attached to any request the app or its helper programs make, whatever the user's own yt-dlp configuration says.
- R6. Search returns videos, channels and playlists and loads more results on demand.
- R7. A channel page shows the channel header and its uploads and loads older uploads on demand.
- R8. The Trending page, its sidebar entry and its region setting are removed.
- R9. When YouTube changes the shape of one item, that item is skipped and the rest of the page still shows. When a whole page cannot be read, the page shows a readable error with a retry.

**Private mode**

- R10. Private is the default mode on a fresh install and after sign-out.
- R11. Subscriptions can be imported from a Google Takeout export, given as the zip or as `subscriptions.csv`, in any export language. Channels already subscribed are left alone, and the import reports how many were added.
- R12. The Subscriptions page shows the newest videos and live streams across every local subscription. It shows the cached feed immediately at launch and refreshes in the background.
- R13. The library (subscriptions, history, saved videos, playlists) can be exported to one file and imported from one.

**Signed-in mode**

- R14. On Windows the user can sign in three ways: importing a `cookies.txt` file, reading a Firefox profile, or signing in through a dedicated Chrome or Edge window. A way is offered only if a session obtained through it still works a day later.
- R15. Sign-in is opt-in. Before it completes, the app states that Google will see what is watched, that using an account with a third-party client carries a risk to the account, and, for the browser window, that RustTube reads the YouTube cookies from it.
- R16. Session cookies never leave the device through the app: they are not in the sync file, the library export, logs, error messages or command lines, and they are sent only to YouTube's own API.
- R17. While signed in, the start page is the YouTube home feed, the Subscriptions page is the YouTube subscriptions feed, and the sidebar lists the account's channels.
- R18. While signed in, the account's YouTube watch history can be browsed, and videos watched in the app are added to it unless the user turns that off.
- R19. While signed in, the user can like, dislike or clear their rating on a video, and the watch page shows the current rating.
- R20. While signed in, the user can open the account's playlists, Watch later and Liked videos, add the current video to a playlist or Watch later, and remove it.
- R21. While signed in, the subscribe button subscribes and unsubscribes on YouTube and does not change the local list.
- R22. When the session stops working, the app says so, offers to sign in again, and keeps every Private feature working. It never falls back to the local list silently. Signing out deletes the stored cookies.

**Watch page**

- R23. Comments appear under the video: top comments first, more on demand, replies on demand.
- R24. Chapters come from YouTube's chapter data and fall back to timestamps in the description.
- R25. Videos can be queued for download from the watch page and from any video card. The queue shows progress, allows cancel, survives a restart, and opens the finished file or its folder. Downloading needs `ffmpeg` on the machine; without it the Download action says so.
- R26. Live streams play. They resolve through Streamlink when it is installed and through the built-in path otherwise. An upcoming stream shows when it starts instead of failing.

**Speed and quality**

- R27. Resting the pointer on a video in any list starts loading its stream and its page details.
- R28. Playback starts without waiting for page details, from every list in the app.
- R29. The stream choice takes the tallest picture under the user's resolution cap, at 60 fps when that height offers it, in a codec the machine's hardware can decode. It never picks an HDR variant by itself.
- R30. SponsorBlock is on by default, and its lookup does not reveal the exact video to the SponsorBlock server.

**Continuity**

- R31. Upgrading keeps the existing database, settings, saved queue and sync file working. The sync file format does not change.
- R32. The README and in-app text describe both modes and state what leaves the machine in each. Private is described as "no account, no cookies", not as hiding the user from YouTube.
- R33. Code ported from tubetui is credited and marked with its licence.

### Success Criteria

- Click to first frame on the Windows desktop stays at or under the measured baseline of about 0.7 s for a cached stream and about 1 s cold.
- A search answers in under 1.5 s on a normal connection.
- With 300 imported subscriptions, the Subscriptions page shows cached videos in the first frame after launch, and a full background refresh finishes in under a minute.
- With the network unavailable, the app starts in whichever mode it was in. In Private mode it shows cached subscriptions, local history and downloads. Signed in, the account pages show one offline line and the local pages work.

### Acceptance Examples

- AE1. Covers R5, R10. Given a fresh install, when the user searches, opens a channel, plays a video, reads comments and queues a download, then no request carries a `Cookie` or `Authorization` header and no session folder exists.
- AE2. Covers R11. Given a Takeout zip exported in German with 250 channels, 30 of them already subscribed, when the user imports it, then 220 channels are added, the 30 are unchanged, and the result line reads "220 added, 30 already subscribed".
- AE3. Covers R17, R21, R31. Given 40 local subscriptions, when the user signs in, then the sidebar shows the account's channels; when they sign out, the same 40 local subscriptions are back and none were added or removed.
- AE4. Covers R22. Given a signed-in session whose cookies were rotated away, when the home feed is requested, then the page shows "Your YouTube session ended. Sign in again." with a button, the subscribe button is disabled with the same prompt, and search and playback still work.
- AE5. Covers R25. Given a download at 40 percent, when the app is closed and reopened, then no yt-dlp process is left running, the entry is listed as interrupted with a Retry button, and no partial file is reported as finished.
- AE6. Covers R26. Given a live stream and no Streamlink on the machine, when the user opens it, then it plays through the built-in path with no resume point, no chapters and no SponsorBlock lookup.
- AE7. Covers R29. Given a video offered as 1080p60 H.264, 1080p60 VP9, 1080p30 H.264 and 2160p60 VP9 HDR, with the cap at 1080p, when it is resolved, then the 1080p60 H.264 variant is chosen.
- AE8. Covers R16. Given a signed-in session, when the watch-time ping URL returned by YouTube points at a host other than `www.youtube.com` or `s.youtube.com`, then no request is made to it.

### Scope Boundaries

**Not built, considered**

- Encrypting the session file with Windows DPAPI. The file holds YouTube cookies only, in the local (non-roaming) profile, like Firefox's own store, and DPAPI does not stop malware running as the same user. It can be added later by rewriting the file in place. Evidence that would change this: the session folder is found roamed, redirected, synced or backed up; cookies wider than `youtube.com` are stored; a macOS release ships; shared or managed machines come into scope.
- Sign-in through YouTube's TV device code. It works only with the TV client, so every feed would need a second parser.
- Reading the Chrome or Edge cookie database. App-bound encryption blocks it, and the known workaround wipes the user's cookies.
- Learning which codecs this machine decodes in hardware and stepping down when frames drop. H.264 is offered at every height up to 1080p and every GPU decodes it; above 1080p only VP9 exists. Evidence that would change this: stutter reports at 1440p or 2160p.
- Retrying or rate-limiting beyond what KTD2 and KTD6 state. Evidence that would change this: rate-limit errors in normal use.
- Switching between several Google accounts inside the app. The app uses whichever account is active in the imported session.
- A "new since last visit" marker on the feed, per-channel refresh progress, importing by drag-and-drop or by pasting cookie text.
- A setting to turn off the 60 fps preference, and a decoder readout in the player menu. Evidence that would change this: stutter reports at 1080p60.
- A breaker that skips RSS for a whole refresh after repeated failures, and pauses inside the fallback. Each failing channel already falls back by itself, and a rate limit stops the refresh. Evidence that would change this: rate limits during an RSS outage.
- A checksum on the Windows update download. Trust rests on TLS and the fork owner's GitHub account, and a checksum from the same release adds little.
- Hardening the "next to the exe, else PATH" lookup. Writing to a `PATH` folder already needs the user's own rights.

**Out of scope, from the request**

- tubetui's terminal interface, kitty playback, voice translation and local media library.
- Any code or icon from TubeHaus or Rustube. TubeHaus contributes ideas only, Rustube a layout reference only.
- A redesign of existing pages. New surfaces follow the YouTube-style layout; existing ones change only where a requirement needs it.

#### Deferred to Follow-Up Work

- An Explore page built from YouTube's category feeds (gaming, live, sports, podcasts).
- Playing age-restricted and members-only videos with the account. It needs yt-dlp with a JavaScript runtime and would put the account on the playback path.
- Bundling `ffmpeg` and a JavaScript runtime for yt-dlp (Deno) in the Windows release zip. Without them downloads need `ffmpeg` installed on the machine, and yt-dlp's fallback uses the same client as the app's own path.
- Importing other formats: Takeout watch history and playlists, NewPipe, FreeTube, OPML. Adding notes and the saved queue to the library file.
- Copying the account's subscriptions into the local list, and the reverse.
- Sorting comments by newest, creating and deleting YouTube playlists, audio-only downloads, downloads that use the account.
- macOS verification beyond a compile check in CI, and sign-in on macOS, which needs its own decision on where a session may be stored.
- A Live tab on channel pages.

### Open Questions

- Deferred to implementation: whether Google allows sign-in in a Chrome or Edge window started for remote debugging, and whether a session copied out of Chrome or Edge keeps working once that browser is gone. Chrome has been binding Google sessions to the device. U20 and U9 test both, per browser.
- Deferred to implementation: which ping parameters make a watch and its resume point register on the account. U20 sends one and checks.
- Deferred to implementation: whether copy-back hardware decoding is free of the black frames that made the embedded player use software decoding on Windows. U16 validates on the Windows desktop.
- Deferred to implementation: whether caption URLs from the visionOS `player` response return text without a token. U3 tries it; if they do not, the app falls back to yt-dlp for the transcript.

---

## Planning Contract

### Key Technical Decisions

- KTD1. **The core is a workspace crate with no GUI dependency.** `crates/youtube` (package `rusttube-youtube`) depends on `reqwest`, `serde`, `serde_json`, `sha1_smol`, `zip` and `tokio`, and parses XML, CSV and dates by hand, as the app already does. The app crate cannot build on Linux (winit has no backend feature, `gilrs` needs libudev, libmpv is absent), so a module inside it could only be tested on Windows. A separate crate builds and tests on the Linux dev box and on a plain CI runner in seconds. It uses edition 2024 with let-chains, which the tubetui sources rely on, so the workspace minimum Rust rises from 1.85 to 1.88; the Windows desktop has 1.100. The facade type is `Clone + Send + Sync + 'static` with an `Arc` inside, because the app clones it into every spawned request, and it returns `Result<T, String>` like the client it replaces.
- KTD2. **One InnerTube transport for everything.** Every call is `POST https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false` as the `WEB` client with `hl: "en"`, so dates and counts parse the same for every user. The client version is a constant, refreshed once per launch in the background from `https://www.youtube.com/sw.js_data` and held in memory, with silent fallback to the constant. One retry after a short pause on 429 and 403. Building the request, applying response headers and parsing the body are three separate functions, so tests need no HTTP server. One exception: `captions.rs` makes an anonymous `player` call as the visionOS client, with the same context `src/stream.rs` uses, only to read caption tracks, because the WEB client's caption URLs need a token.
- KTD3. **Parsing walks the response for known renderers instead of following fixed paths.** One extractor accepts `videoRenderer`, `gridVideoRenderer`, `compactVideoRenderer`, `playlistVideoRenderer`, `lockupViewModel` and `shortsLockupViewModel`. One continuation finder accepts `continuationItemRenderer.continuationEndpoint.continuationCommand.token` and `continuationItemViewModel.continuationCommand.innertubeCommand.continuationCommand.token`. Comments add a third, read only there: "Show more replies" keeps its token in `continuationItemRenderer.button.buttonRenderer.command.continuationCommand.token`. YouTube moved three surfaces to `lockupViewModel` during 2025 and 2026; a walker absorbed those moves in every client that used one. A page whose list containers hold entries, none of which is a recognised item, returns the error "YouTube changed this page" instead of an empty list. Together these meet R9.
- KTD4. **Domain types keep their serialized field names.** `VideoCard` is stored as JSON in the `queue_json` setting, and a changed field silently empties the saved queue for good on the next write. New fields carry `#[serde(default)]`.
- KTD5. **Paging uses continuation tokens.** Search and channel pages load more as the user scrolls, the way channel pages already do. `Route::Search` and its staleness guard, which encode a page number today, are redefined around the query alone.
- KTD6. **The Private feed is built from per-channel RSS and cached in SQLite.** `https://www.youtube.com/feeds/videos.xml?playlist_id=UULF{channel id without "UC"}` returns the 15 newest long-form uploads with exact timestamps and no Shorts, in about 12 KB. The same URL with `UULV` returns the channel's live streams and their recordings. The InnerTube Videos tab carries durations and avatars but costs 200 to 400 KB per channel and gives only "3 weeks ago" for dates, so it is the fallback, not the source. Rules:
  - Each stale channel gets both feed requests, 8 requests at a time.
  - A 404 on one feed while the other answered 200 means that list is empty. When both return 404, the plain channel feed (`channel_id=UC...`) is requested once: a 200 means the channel has nothing to show and it is stamped as empty, anything else is a failure.
  - A failure (403, 5xx, or the both-404 case) sends that channel to the Videos tab, 3 at a time.
  - A 429 or a bot check stops the refresh, and no refresh starts for the next 30 minutes. The cache is never cleared by a failure.
  - A channel is stale after 30 minutes. One refresh runs at a time, and the page re-renders in batches.
  - An approximate age from the fallback never overwrites an exact RSS timestamp.
  - Cards from RSS show no duration and do not know whether a stream is live; the player response settles that on open (U14).
- KTD7. **New data goes in new tables, and nothing new is synced.** `db::init` only creates missing tables and there is no migration mechanism, so no existing table gains a column. The feed cache and the download list are device-local and stay out of `SyncPayload`, so `SYNC_VERSION` stays at 2 and older installs keep syncing. No setting added by this plan joins `SYNCED_SETTINGS`, and no setting stores the mode, a cookie path or the account's identity.
- KTD8. **The session is one in-memory cookie jar, mirrored to a Netscape file.** The jar holds `youtube.com` cookies only, whatever the source contained. It lives behind a mutex inside the facade and is never locked across an await. Rules:
  - The file sits in `%LOCALAPPDATA%\RustTube\session`, which does not roam, beside a small sidecar with the bootstrap values of KTD10. Sign-in is refused when no per-user folder resolves.
  - The file is always written from the filtered jar, to a temporary file in the same folder and then renamed. A raw export is never adopted as the session file. A raw file the app itself wrote into the session folder is deleted on success, on failure and at the next launch. A file the user picked is read in memory and never copied.
  - Sign-in exists on Windows only in this release. On other platforms the Account card says so and no session folder is created.
  - Each sign-in, sign-out and expiry bumps an epoch. A response writes cookies back only if its request's epoch is current and the state is Signed in, so a late reply cannot recreate the file after sign-out or mix two accounts.
  - The session types implement neither `Debug`, `Display` nor `Serialize`.
- KTD9. **Mode selects the source; it never merges sources.** The table under High-Level Technical Design is the whole rule. Local history, resume points and statistics are recorded in every mode because playback features depend on them.
- KTD10. **Authorization follows yt-dlp's current scheme.** `SAPISIDHASH`, `SAPISID1PHASH` and `SAPISID3PHASH` in one header, with the user session id hashed in and a `_u` suffix when it is known. `X-Goog-AuthUser` comes from `SESSION_INDEX`, and `X-Goog-PageId` is sent for brand channels. One authenticated fetch of the YouTube home page at sign-in supplies those values and proves the session is logged in; they are kept in the sidecar so a later launch needs no fetch. Signed out means the `LOGIN_INFO` cookie is gone or a response carries a `signInEndpoint` page.
- KTD11. **Streams and downloads never use the account.** The visionOS HLS path cannot carry cookies, and yt-dlp is never given the session. Age-restricted and members-only videos fail in both modes with YouTube's reason shown. yt-dlp touches cookies in one place only: the Firefox export of U18, which reads the browser's own store as part of signing in.
- KTD12. **Watching is reported through an extra authenticated `player` call.** The tracking URLs come from a `player` response and the history entry is attributed by cookies. The app makes one signed-in WEB `player` request per watched video for its `playbackTracking` URLs only. It pings the playback URL once playback has really started and the watch-time URL with the position when the video closes or ends. Hover previews, prefetch and downloads never report. This is one signed request per watched video, so it follows the user's own viewing rate.
- KTD13. **Write actions are built by the app; only opaque `params` come from YouTube.** The endpoint path comes from a fixed map of action to path. Ids and action constants come from app state. The `params` string is copied from the watch response only when that endpoint object's own `videoId` or `channelIds` equals the intended target; otherwise the documented body in the Appendix is sent. A watch response also carries endpoint objects for related videos and other channels, and replaying one of those would act on the wrong target.
- KTD14. **Downloads are yt-dlp child processes on their own threads.** tokio has no `process` feature here and the app already runs blocking children off the async workers. Two run at once. State transitions are stored in a `downloads` table; percent and speed live in memory. The bundled `yt-dlp.exe` is a one-file build whose first process starts a second, so killing the child the app spawned stops nothing. On Windows every helper child (yt-dlp, Streamlink, the sign-in browser) starts inside a job object that ends its processes when the job closes; cancel, timeout and app exit, including a crash and the updater's exit, end the job.
- KTD15. **Streamlink resolves a URL and nothing else.** The invocation in the Appendix prints a URL that goes to mpv like any other, if it starts with `https://`. It runs only for a video already known to be live, never on hover, with an 8 s limit, under `--no-config` so the user's own Streamlink cookies and headers are not sent.
- KTD16. **Variant choice is a fixed ranking made in the app.** `pick_variant` reads `FRAME-RATE`, `CODECS` and `VIDEO-RANGE`. It ranks by height under the cap, then frame rate, then codec with H.264 before VP9, and skips `VIDEO-RANGE=PQ` while an SDR variant exists. The HLS manifest offers H.264 to 1080p60 and VP9 to 2160p60 and no AV1. The cache key stays `(id, height)`, and the hover preview keeps playing the same variant a click will play, as it does today.
- KTD17. **The combined program is AGPL version 3.** Files ported from tubetui carry `SPDX-License-Identifier: AGPL-3.0-only` and a "ported from tubetui" line. Original files stay `AGPL-3.0-or-later`. The crate `license` fields say `AGPL-3.0-only`. rustypipe and TubeHaus are read for request shapes and ideas; no code is copied from them.
- KTD18. **SponsorBlock lookups use the hash-prefix endpoint on the official host.** The app sends the first 4 hex characters of the video id's SHA-256 to `sponsor.ajay.app` and filters the answer by exact id. Today the code calls `sponsor.ink` with the full id; turning the feature on for everyone would send every watched video id to a host nobody verified.
- KTD19. **Authentication is per call, never ambient.** The public modules (search, watch, channel, playlist, captions, comments, RSS) have no way to reach the jar. Only `account.rs` asks for a signed request, and one function in `client.rs` is the only place a `Cookie` or `Authorization` header is ever set. That function refuses any destination outside this list:
  - `Cookie` and `Authorization`: `https://www.youtube.com/youtubei/v1/*`.
  - `Cookie` only: `GET https://www.youtube.com/` for the bootstrap, and the `/api/stats/*` ping paths on `www.youtube.com` and `s.youtube.com`.
  - Signed requests follow no redirects. Anonymous visitor data is not sent on signed calls and is reset on every mode change.
  - The watch page is fetched anonymously. While signed in, a second signed call on open (never on hover) fetches the viewer's rating, subscription state and action `params`.
  - reqwest's `cookies` feature stays off in every crate.
- KTD20. **Ids are validated where they enter the core, and helper programs are fenced.** Video ids are 11 characters of `A-Z a-z 0-9 - _`; channel ids are `UC` plus 22 of the same. Ids reach the app from the sync file and library imports, and they end up in URLs, command lines and folder names. Every yt-dlp invocation starts with `--ignore-config` and its arguments come from pure builder functions. Both mpv players fall back to their own yt-dlp hook when a stream fails, so both set `ytdl-raw-options=ignore-config=` too.

### High-Level Technical Design

Components and who calls whom:

```mermaid
flowchart TB
  UI[src/app.rs: views, Msg pump, mode state]
  DB[src/db.rs: SQLite, feed cache, downloads]
  STREAM[src/stream.rs: visionOS HLS, variant choice, cache]
  DL[src/downloads.rs: yt-dlp workers]
  SIGN[src/signin.rs: Firefox export, browser window]
  CORE[crates/youtube: InnerTube client, parsers, session jar]
  YT[(youtube.com: youtubei/v1, RSS, sw.js_data)]
  YTDLP[yt-dlp.exe, never given cookies]
  SL[streamlink, optional]
  MPV[libmpv]
  SB[(sponsor.ajay.app)]

  UI --> CORE
  UI --> DB
  UI --> STREAM
  UI --> DL
  UI --> SIGN
  SIGN --> CORE
  SIGN --> YTDLP
  CORE --> YT
  STREAM --> YT
  STREAM --> YTDLP
  STREAM --> SL
  DL --> YTDLP
  UI --> MPV
  UI --> SB
```

What each surface does in each mode:

| Surface | Private | Signed in |
|---|---|---|
| Launch page | Subscriptions (local feed) | Home (YouTube home feed) |
| Subscriptions page | Cached RSS feed of local subscriptions | YouTube subscriptions feed; the local refresh does not run |
| Sidebar channel list | Local subscriptions | The account's channels, held separately from the local list |
| Subscribe button, state and action | Local list | YouTube account |
| History page | Local history | Tabs: YouTube history (read-only), This device |
| Saved page | Local saved videos, labelled "Saved on this device" | The same |
| Watch later, Liked videos | Hidden | YouTube playlists `WL` and `LL` |
| Playlists page | Local playlists | Local playlists plus the account's playlists, side by side |
| Like and dislike buttons | Hidden | Shown, act on YouTube |
| Continue watching shelf | Top of the launch page | Top of the launch page |
| Queue | Local, persists | Local, persists across sign-out, may hold cards from account lists |
| Local history, resume points, statistics | Recorded | Recorded |
| Search, suggestions, watch details, comments, playback, downloads, prefetch | Anonymous | Anonymous |
| Requests that carry cookies | None | The calls listed in KTD19 |

When the session has expired, requests go out as in Private, account pages and the subscribe and like buttons show the sign-in-again prompt, and no surface flips back to its local source until the user signs out. A mode change sends the user from a page that no longer exists to the launch page of the new mode.

Session lifecycle:

```mermaid
stateDiagram-v2
  [*] --> Private: no session file
  [*] --> SignedIn: session file and sidecar present
  Private --> Checking: cookies supplied
  Checking --> SignedIn: home page says logged in
  Checking --> Private: no YouTube login in the cookies
  Checking --> Private: network error, nothing stored
  SignedIn --> Expired: LOGIN_INFO gone or sign-in page returned
  Expired --> Checking: user signs in again
  Checking --> Expired: network error during re-sign-in
  Expired --> Private: user signs out
  SignedIn --> Private: user signs out, session folder deleted
```

Private feed refresh:

```mermaid
flowchart TB
  A[Open Subscriptions] --> B[Render newest rows from feed cache, joined to live subscriptions]
  B --> C{Any channel stale, no refresh running, no cooldown?}
  C -->|no| Z[Done]
  C -->|yes| D[Both RSS feeds for each stale channel, 8 requests at a time]
  D --> E{Result per channel}
  E -->|a 200| F[Upsert rows, stamp channel]
  E -->|both 404, plain feed 200| F2[Stamp channel as empty]
  E -->|403, 5xx, or plain feed fails| G[Videos tab, 3 at a time]
  E -->|429 or bot check| S[Stop refresh, keep cache, start 30 min cooldown]
  G --> F
  G -->|fails| H[Stamp error, keep old rows]
  F --> I[Re-render in batches]
  F2 --> I
  H --> I
```

Download states:

```mermaid
stateDiagram-v2
  [*] --> Queued
  Queued --> Running: a slot is free
  Running --> Done: yt-dlp exits 0 with a file path
  Running --> Failed: non-zero exit
  Running --> Cancelled: user cancels, job ended, temp folder removed
  Running --> Interrupted: app exits, job ended, partial kept
  Queued --> Interrupted: app exits
  Interrupted --> Queued: Retry
  Failed --> Queued: Retry
  Done --> Queued: download again
  Queued --> Cancelled: user cancels
```

### Output Structure

```text
crates/youtube/
  Cargo.toml
  src/lib.rs          facade type, domain types, id validation
  src/client.rs       transport, client version, the one signing function
  src/parse.rs        walker, item extractor, continuation finder, text and number helpers
  src/search.rs       search, suggestions
  src/watch.rs        watch page, chapters, comments
  src/channel.rs      channel header, uploads, RSS with fallback
  src/playlist.rs     playlist contents
  src/captions.rs     caption tracks, transcript
  src/session.rs      cookie jar, session file, authorization header, bootstrap
  src/account.rs      signed-in feeds, viewer state, write actions, history pings
  src/takeout.rs      Takeout csv and zip
  src/text.rs         chapters from descriptions, next-part matching, VTT
  tests/fixtures/     trimmed captured responses
  examples/probe.rs   live calls from the command line; a signed mode for U20
src/downloads.rs      download queue workers, argument builders
src/signin.rs         Firefox export through yt-dlp, dedicated browser window
src/tools.rs          locating helper programs, child processes in a job with a deadline
.github/workflows/ci.yml
scripts/build-windows.ps1
NOTICE
```

### Assumptions

These are bets made without the user's confirmation. Correct any that are wrong.

- "Use Rustube's layout as a visual reference" means new surfaces (home grid, comments, account pages) follow a YouTube-style layout. It does not mean redesigning existing pages.
- "Likes" covers like, dislike and clearing a rating, and the Liked videos list.
- "Playlists" on the account covers viewing, adding a video and removing a video.
- "Import and export your library" is covered by one RustTube backup file plus the Takeout subscription import. The backup is the sync snapshot, so importing merges and cannot bring back something deleted after the backup was made.
- "History that syncs with YouTube" means browsing the account's history and reporting watches to it. It does not mean copying YouTube history into the local history table.
- A Takeout import re-subscribes a channel the user had unsubscribed locally, because the export is what they asked to bring in.
- An existing install whose SponsorBlock setting is stored as off is switched on once by the upgrade, because every "Save settings" wrote that value whether or not the user chose it.
- "Recommended searches" keeps working by asking YouTube's suggest endpoint, anonymously, about the two channels watched most.
- The feature branch may be pushed to the fork so the Windows desktop can pull it. Nothing is merged to `main` and no release is tagged without the user.
- The Windows desktop is the test machine. Test launches there use a throwaway profile, because a plain first launch turns on cloud sync and writes into OneDrive.

### Risks & Dependencies

| Risk | Effect | Mitigation |
|---|---|---|
| YouTube changes a response shape | A list comes back empty | KTD3 walker, per-item skip, fixtures per surface, opt-in anonymous live tests |
| Signed-in feed shapes were never captured | U10, U19 and U11 parsers would be written against inferred shapes | U20 captures every signed response in one sitting before any of them is written |
| Google binds Chrome and Edge sessions to the device | A copied session dies within hours and the user signs in again daily | R14's day-later condition, tested per browser in U20 and U9; the in-app instructions name the browser whose export lasted |
| History reporting is the kind of request account warnings are about | A restriction on the user's account | One request per watched video; the setting is visible and can be turned off; U20 checks the pings before anything is built on them |
| Google refuses sign-in in a debugging-enabled browser | No one-click sign-in for Chrome and Edge | U9 is prototype-gated; cookies.txt import and Firefox still satisfy R14 in part, and the user is told |
| Action against the user's Google account | Temporary or permanent restriction | Sign-in is opt-in with a risk note (R15); the account is used for feeds and actions only (KTD11, KTD19) |
| Cookies rotate while the user's browser keeps the same session | Session expires within hours | In-app instructions reproduce the private-window export; the dedicated window keeps the session out of the browser; R22 covers recovery |
| A local process reads the sign-in browser's debugging port | The whole Google session in that window is exposed while it is open | U9 limits lifetime and scope, ties the browser to the app with a job object, deletes the profile right after capture, and says so on screen |
| visionOS stream client gets blocked | Playback fails in the app and in the yt-dlp fallback, which uses the same client without a JS runtime | Out of scope here; recorded under Deferred |
| RSS outage lasting days | Private feed goes stale | KTD6 per-channel fallback; old rows are kept |
| Copy-back hardware decoding shows black frames | Hardware decoding stays off on Windows | U16 keeps software decoding as the default unless validation passes |
| Most units touch `src/app.rs`, an 8,900-line file | Regressions | Units are ordered so each touches distinct areas; the full test suite runs on Windows after every unit |
| The updater trusts whoever can publish releases on the fork | A bad release reaches every install | U1 checks the download URL prefix; the README states that releases come from the fork owner's account |

### Sources & Research

- Baseline on the Windows desktop, 2026-11-29: `main` at `90aa1ae` builds in 53 s, 99 tests pass, first frame in 0.70 s, and the public-instance detail call ends in `HTTP 403`.
- Live anonymous probes, 2026-11-29, WEB client `2.20261125.00.00`: `search`, `next` and `browse` answer without key, cookie, visitor data or PO token. `FEtrending` returns HTTP 400. Anonymous `FEwhat_to_watch` returns no videos.
- yt-dlp 2026.11.23 source: client state, cookie authorization scheme, `--mark-watched` ping parameters, Chromium cookie decryption limits (issue 10927).
- YouTube.js, ytmusicapi: write endpoint bodies. NewPipeExtractor, FreeTube: Takeout parsing, RSS and `UULF` playlist ids, fetch pacing.
- tubetui `src/youtube.rs`, `src/session.rs` (AGPL-3.0-only): `walk`, `text`, `video_renderer`, `lockup_video`, history day parsing, comment parsing, subscription reply parsing, Netscape cookie parsing. These are the port sources for U2, U3, U8, U10, U12 and U19.
- Existing code this plan builds on: `App::spawn` and `enum Msg` in `src/app.rs`, `Load<T>`, `find_card`, `begin_open`, `load_feed`, `refresh_subs`; `db::export_payload` and `db::merge_payload`; `stream::resolve` and `pick_variant`; the helper lookup in `stream::ytdlp` and `sync::rclone_binary`; `update::reveal`.

---

## Implementation Units

| U-ID | Title | Key files | Depends on |
|---|---|---|---|
| U1 | Windows build recipe, CI and updater | `.github/workflows/ci.yml`, `scripts/build-windows.ps1`, `src/update.rs` | none |
| U2 | Core crate: transport, types, parsing base | `crates/youtube/src/{lib,client,parse,text}.rs` | U1 |
| U3 | Core read calls | `crates/youtube/src/{search,watch,channel,playlist,captions}.rs` | U2 |
| U4 | Switch the app to the core | `src/app.rs`, `src/summary.rs`, `src/api.rs` (deleted) | U3 |
| U5 | SponsorBlock on by default | `src/sponsor.rs`, `src/app.rs` | U1 |
| U6 | Cached Private subscriptions feed | `crates/youtube/src/channel.rs`, `src/db.rs`, `src/app.rs` | U4 |
| U7 | Takeout import and library backup | `crates/youtube/src/takeout.rs`, `src/db.rs`, `src/app.rs` | U6 |
| U8 | Core session | `crates/youtube/src/{session,client}.rs` | U2 |
| U20 | Account spike on the Windows desktop | `crates/youtube/examples/probe.rs` | U8 |
| U18 | Mode switch, Account card, cookies.txt and Firefox sign-in | `src/signin.rs`, `src/tools.rs`, `src/app.rs` | U4, U7, U20 |
| U9 | Dedicated browser sign-in window | `src/signin.rs`, `crates/youtube/src/session.rs` | U18 |
| U10 | Signed-in feeds: Home, Subscriptions, sidebar | `crates/youtube/src/account.rs`, `src/app.rs` | U18 |
| U19 | History, Watch later, Liked videos, account playlists | `crates/youtube/src/account.rs`, `src/app.rs` | U10 |
| U11 | Account actions and history reporting | `crates/youtube/src/account.rs`, `src/app.rs` | U19 |
| U12 | Comments | `crates/youtube/src/watch.rs`, `src/app.rs` | U4 |
| U13 | Download queue | `src/downloads.rs`, `src/db.rs`, `src/app.rs` | U18 |
| U14 | Live streams and Streamlink | `src/stream.rs`, `src/app.rs` | U18 |
| U15 | Prefetch on every list | `src/app.rs` | U4, U12, U14 |
| U16 | Quality defaults | `src/stream.rs`, `src/embed.rs`, `src/app.rs` | U14 |
| U17 | README, release packaging, version | `README.md`, `.github/workflows/release.yml`, `Cargo.toml` | all |

U13 and U14 depend on U18 only for `src/tools.rs`. If either runs first, it creates that file.

### Phase 1: Windows

### U1. Windows build recipe, CI and updater

- **Goal:** Anyone can build on Windows from the repository, every push is tested on Windows, and the updater cannot install the original project's builds.
- **Requirements:** R1, R2, R3.
- **Dependencies:** none.
- **Files:** `scripts/build-windows.ps1` (new), `.github/workflows/ci.yml` (new), `src/update.rs`, `src/app.rs`, `README.md`.
- **Approach:**
  1. Add a PowerShell script that takes a dependencies folder, sets `PATH` and `LIBMPV_DIR` for the session, and runs build or test for `x86_64-pc-windows-gnu`. It mirrors the recipe that already works on the Windows desktop (Appendix).
  2. Add a CI workflow with three jobs. Linux runs the core crate's tests once U2 exists. Windows mirrors the `windows` job of `release.yml` and runs the build and the tests of the whole workspace. macOS compiles the app, nothing more, and only when the workflow is started by hand. The workflow triggers per R2, has read-only permissions, uses no secrets and never `pull_request_target`.
  3. Point `REPO_OWNER`, `REPO_NAME` and `LATEST_RELEASE` in `src/update.rs` at `gfsaaser24/RustTube`. Accept a download only when its URL starts with the fork's release download prefix. Treat "no release yet" (404) as up to date.
  4. Fix the `float_literal_f32_fallback` warnings (`egui::Stroke::new(1.8, color)` and its neighbours). Rust 1.100 says they become hard errors.
- **Execution note:** Mostly configuration. Prove it by a green CI run and a build through the script on the Windows desktop rather than by unit tests.
- **Patterns to follow:** the `windows` job in `.github/workflows/release.yml`; existing `update::tests` asset-name tests.
- **Test scenarios:**
  - The release URL and repository constants name the fork, so a release of the original project is never offered.
  - An asset URL on another repository or host is rejected.
  - A 404 from the releases endpoint reads as "up to date", not as an error.
  - Existing updater tests for asset names and version ordering still pass unchanged.
- **Verification:** the script builds and tests cleanly on the Windows desktop from a fresh shell; the CI workflow is green on the feature branch; the build prints no `float_literal_f32_fallback` warning.

### Phase 2: Core module

### U2. Core crate: transport, types, parsing base

- **Goal:** A crate that can call InnerTube and turn any response into the app's domain types, tested on Linux.
- **Requirements:** R4, R5, R9, R31, R33.
- **Dependencies:** U1.
- **Files:** `Cargo.toml` (workspace, dependency, `rust-version`, `license`), `crates/youtube/Cargo.toml`, `crates/youtube/src/lib.rs`, `crates/youtube/src/client.rs`, `crates/youtube/src/parse.rs`, `crates/youtube/src/text.rs`, `crates/youtube/tests/fixtures/` (new), `NOTICE` (new).
- **Approach:**
  1. Make the repository a workspace whose default member is still the app, so `cargo build --release` in the release workflow is unchanged.
  2. Move the domain types out of `src/api.rs` with their serialized names intact (KTD4): `VideoCard`, `VideoDetail`, `ChannelCard`, `ChannelSummary`, `SearchResults`, `PlaylistCard`, `RemotePlaylist`, `Chapter`, `SeriesPoint`, `CaptionTrack`.
  3. Move the pure helpers and their tests to `text.rs`: `parse_chapters`, `series_point`, `next_episode`, `vtt_to_transcript`, `ytdlp_detail`.
  4. Build the transport per KTD2, the anonymous half of KTD19, and the id validation of KTD20. Errors are short readable strings that never contain a URL.
  5. Port `walk` and `text` from tubetui and build the item extractor and continuation finder per KTD3, plus parsers for durations (`1:52:00`), relative ages (`3 weeks ago`, `2mo ago`, `Streamed 1 year ago`), counts (`1.2M subscribers`, `6,984 views`) and live and upcoming badges.
  6. Capture one trimmed fixture per renderer shape from live anonymous calls.
- **Patterns to follow:** tubetui `src/youtube.rs` (`InnerTube::call`, `walk`, `text`, `video_renderer`, `lockup_video`, `parse_clock`, `parse_age`, `first_number`); error strings in `src/api.rs`.
- **Test scenarios:**
  - A `videoRenderer` fixture yields id, title, channel id and name, duration in seconds, view count, published age as an approximate unix time, and thumbnail.
  - A `lockupViewModel` fixture of type video yields the same fields; one of type playlist is not returned as a video.
  - A `shortsLockupViewModel` is recognised and excluded from video lists.
  - A live item yields `live: true` and duration 0; an upcoming item is marked upcoming with its start time.
  - An item missing its title is skipped and the other items on the page are returned.
  - A page whose list holds only entries of an unknown renderer returns "YouTube changed this page"; a page with an empty list returns an empty result.
  - The continuation finder returns the token from each of the two known shapes and `None` on a last page.
  - `"1:52:00"` parses to 6720 s; `"3 weeks ago"` to now minus 21 days; `"1.2M subscribers"` to 1,200,000; `"6,984 views"` to 6984; `"No views"` to 0.
  - A queue JSON literal in the shape the current app writes deserializes into the new `VideoCard` with every entry.
  - The moved `parse_chapters`, `series_point`, `next_episode`, `vtt_to_transcript` and `ytdlp_detail` tests pass unchanged.
  - Covers AE1. A request built by any public module carries no `Cookie` and no `Authorization` header.
  - An HTTP 400 body from YouTube becomes a short error string without the URL or response body.
  - `dQw4w9WgXcQ` is a valid video id; `..\x`, an empty string and a 12-character string are rejected before any request is built.
  - A source audit test fails if a `Cookie` or `Authorization` header is set, by name, by `header::COOKIE` or `header::AUTHORIZATION`, or through `bearer_auth` or `basic_auth`, in any source file of either crate other than `crates/youtube/src/client.rs`. The two named exemptions are the AI-key call in `src/summary.rs` and the WebDAV credentials in `src/sync.rs`.
- **Verification:** the crate's tests pass on Linux; the app still builds on Windows with the old `src/api.rs` re-exporting the moved types.

### U3. Core read calls

- **Goal:** Every piece of public information the app shows can be fetched from YouTube through the core.
- **Requirements:** R4, R6, R7, R9, R24.
- **Dependencies:** U2.
- **Files:** `crates/youtube/src/search.rs`, `crates/youtube/src/watch.rs`, `crates/youtube/src/channel.rs`, `crates/youtube/src/playlist.rs`, `crates/youtube/src/captions.rs`, `crates/youtube/examples/probe.rs`, `crates/youtube/tests/fixtures/`.
- **Approach:**
  1. Search: one call per kind using the filter params in the Appendix, joined the way `search_all` joins today so a failed channel or playlist search never hides the videos. Each kind keeps its own continuation.
  2. Suggestions: the public suggest endpoint for terms, plus the first six channel results.
  3. Watch page from `next`: title, channel, views, likes, publish date, description from `attributedDescription`, related videos, chapters from `macroMarkersListRenderer`, the comments continuation, and whether the video is live or upcoming.
  4. Channel from `browse` with the Videos-tab params: header from `pageHeaderRenderer` with the older header shape as a fallback, uploads, continuation. An unknown channel returns "Channel unavailable".
  5. Playlist from `browse` with `VL` plus the id, with continuation.
  6. Captions and transcript: list tracks through the visionOS `player` call that KTD2 allows, prefer English, fetch as VTT and pass through `vtt_to_transcript` so the `[h:mm:ss]` format the AI summary expects is unchanged.
  7. A `probe` example that runs any of these anonymously from the command line and prints the parsed result.
- **Execution note:** Try the caption URL first. If it returns no text without a token, the core reports "no usable track" and U4 adds a yt-dlp transcript fallback in `src/summary.rs`. Record the outcome in the module doc.
- **Patterns to follow:** `Api::search_all`, `Api::suggest`, `Api::video`, `Api::channel`, `Api::playlist`, `Api::transcript` in `src/api.rs` for result shapes and failure rules; tubetui `parse_search`, `parse_watch`.
- **Test scenarios:**
  - Search fixtures for videos, channels and playlists each parse to non-empty lists with the fields the search page shows.
  - A search continuation fixture appends without repeating ids from the first page.
  - A watch fixture yields title, description with line breaks kept, like count, at least ten related videos, and a comments token.
  - A watch fixture with a chapter panel yields chapters with start seconds; one without yields none.
  - A related list never contains the video being watched.
  - A channel fixture yields name, avatar, banner, subscriber count, description and 30 uploads; a continuation fixture yields the next uploads.
  - A channel with no uploads yields an empty list, not the Featured tab's contents.
  - A playlist fixture of 100 items yields 100 videos and a continuation token in the view-model shape.
  - An unavailable video, a terminated channel and a private playlist each return a short error instead of an empty success.
  - A caption fixture yields a transcript whose lines start with `[m:ss]` or `[h:mm:ss]`.
  - Opt-in live tests, ignored by default and always anonymous: search for a fixed query, open a fixed video, channel and playlist, and assert non-empty results.
- **Verification:** crate tests pass on Linux; the `probe` example returns real results for search, a video, a channel, a playlist and a transcript; the live tests pass when run by hand.

### U4. Switch the app to the core

- **Goal:** The app shows YouTube's own data everywhere it used an instance, and nothing refers to instances or Trending.
- **Requirements:** R4, R5, R6, R7, R8, R9, R24, R28, R31, R32.
- **Dependencies:** U3.
- **Files:** `src/app.rs`, `src/summary.rs`, `src/stream.rs`, `src/embed.rs`, `src/player.rs`, `src/main.rs`, `src/api.rs` (deleted), `README.md`.
- **Approach:**
  1. Replace the `Api` value on `App` with the core client and move each call site listed in the Appendix. `summary.rs` takes the core client for transcripts.
  2. Switch search and channel pages to continuation paging (KTD5).
  3. Make every open path hand the clicked card to `begin_open`, instead of looking it up through `find_card`. Saved, local playlist and remote playlist rows then start playback before details arrive, and so does every list added later.
  4. Remove `Route::Trending`, its sidebar row, `load_trending`, `view_trending`, the region control and the "Video source" card's instance field. Stored `api_base` and `region` values are ignored and left in place; `region` stays in `SYNCED_SETTINGS` so older installs keep syncing it among themselves.
  5. Use chapters from the core when present, else `parse_chapters` on the description as today.
  6. Keep the yt-dlp description fallback (`stream::video_metadata` through `ytdlp_detail`) for when the watch call fails.
  7. Fence the helper programs per KTD20: `--ignore-config` on the yt-dlp invocations in `src/stream.rs` that lack it, and `ytdl-raw-options=ignore-config=` on both libmpv instances in `src/embed.rs` and on the external mpv command line in `src/player.rs`.
  8. Rewrite user-facing strings that mention instances or the "video source".
  9. Extend the existing capture hooks (`RUSTTUBE_SHOT`, `RUSTTUBE_SHOT_QUERY`, `RUSTTUBE_AUTOPLAY`) with a start route: an environment variable that opens a channel, playlist, video, Settings or Downloads by id at launch, so a launch check can show pages other than the first.
- **Patterns to follow:** the page checklist and the `Msg` staleness guards in `src/app.rs`; `view_channel` paging for continuation loading.
- **Test scenarios:**
  - A saved queue written by the previous version loads with all its entries.
  - A database holding `api_base` and `region` settings opens without error and both are ignored.
  - Opening a video from Saved, from a local playlist and from a remote playlist starts playback without a completed detail call.
  - A failed watch call still shows the video playing, with the yt-dlp description when available.
  - Search for a query with channel and playlist matches shows all three sections; scrolling to the end appends more videos once.
  - A search result that arrives after the query changed is dropped.
  - A channel page appends older uploads at the end of the grid and stops when there is no continuation.
  - Watching a card that has no duration stores the duration the player reports, and a later sparse card does not blank a stored title or channel.
  - A stored subscription avatar that points at a non-YouTube host is treated as missing.
  - Every yt-dlp argument list built by `src/stream.rs` starts with `--ignore-config`.
  - The option set of both libmpv instances and the external mpv argument list contain `ytdl-raw-options=ignore-config=`.
  - With the start-route variable set to a channel id, the first rendered page is that channel.
  - The AI summary receives a transcript in the unchanged stamp format.
- **Verification:** on the Windows desktop the app builds, all tests pass, and a launch in a throwaway profile searches, opens a channel, opens a playlist and plays a video with description, chapters and related videos; a search for `piped` and `invidious` in `src/` finds nothing.

### U5. SponsorBlock on by default

- **Goal:** Sponsor segments are skipped out of the box without telling SponsorBlock which video is playing.
- **Requirements:** R30, R32.
- **Dependencies:** U1.
- **Files:** `src/sponsor.rs`, `src/app.rs`, `README.md`.
- **Approach:** Change the `sponsor_enabled` default to on where it is read. On the first launch after the upgrade, set it on once and record that in a device-local marker, so a later choice to turn it off sticks. Switch the lookup per KTD18 and treat 404 as "no segments". Update the settings card copy, the module docs and the README sections that say "opt-in" or "off by default". Categories keep their current defaults.
- **Patterns to follow:** existing segment filtering and tests in `src/sponsor.rs`.
- **Test scenarios:**
  - With no stored setting, SponsorBlock is enabled.
  - With a stored `"0"` and no marker, it is switched on once; with a stored `"0"` and the marker, it stays off.
  - The request goes to `sponsor.ajay.app`, its path contains a 4-character hex prefix, and the video id appears nowhere in it.
  - A response holding segments for three videos with the same prefix returns only the segments for the requested id.
  - A 404 yields an empty segment list and no error message.
  - Existing category and action-type filtering tests pass unchanged.
- **Verification:** on the Windows desktop a video with known sponsor segments skips them on a fresh profile.

### Phase 3: Private subscriptions

### U6. Cached Private subscriptions feed

- **Goal:** The Subscriptions page works for hundreds of channels and opens instantly.
- **Requirements:** R5, R12, R31.
- **Dependencies:** U4.
- **Files:** `crates/youtube/src/channel.rs`, `src/db.rs`, `src/app.rs`.
- **Approach:**
  1. Core: one call that returns a channel's newest videos and streams per KTD6, RSS first and the Videos tab as fallback, and says which source answered.
  2. Database: two new tables per KTD7, one of cached feed videos keyed by video id and one of per-channel fetch state. The feed query joins the subscriptions table on live rows, so an unsubscribe hides a channel's videos whether it happened here or arrived by sync. The refresh worker deletes rows of channels no longer subscribed.
  3. App: replace `load_feed` with a read of the newest 200 cached rows and a background refresh per KTD6. A subscribe toggle or a finished sync re-reads the cache and fetches only channels that have none; it no longer rebuilds the feed. One "Refreshing" line while it runs, and a count of channels that failed when it ends. A refresh button.
  4. Replace the avatar loop in `refresh_subs`, which starts one request per missing avatar with no limit, by a single paced backfill: at most 3 at a time, stopped by a 429, fed by fallback results and channel visits.
- **Technical design:** directional. A refresh is one worker that owns the list of stale channels, fetches them through a bounded concurrent stream, and sends a message per batch, following the multi-message precedent in `view_channel` paging.
- **Patterns to follow:** `load_feed`, `refresh_subs` and `Msg::Feed` in `src/app.rs`; table style and `now_ms` in `src/db.rs`; the temp-database helpers in `db::tests`.
- **Test scenarios:**
  - An RSS fixture of 15 entries parses to 15 videos with exact timestamps and the channel name.
  - The feed URL for channel `UCabc...` uses `UULFabc...`.
  - The live feed URL for the same channel uses `UULVabc...`.
  - A 404 on the live feed with a 200 on the video feed yields the videos and no error.
  - A 404 on both feeds followed by a 200 on the plain channel feed stamps the channel as empty.
  - A 404 on both feeds followed by a 404 on the plain channel feed triggers the Videos-tab fallback.
  - A 503 from RSS triggers the Videos-tab fallback; when both fail the channel keeps its old rows and records the error.
  - A 429 stops the refresh, leaves every cached row in place, and opening Subscriptions again within 30 minutes makes no request.
  - Upserting the same video twice leaves one row with the newer view count; a fallback result does not replace an exact timestamp with an approximate one.
  - The cached feed is ordered newest first across channels and capped at 200.
  - A channel fetched 10 minutes ago is not refetched; one fetched 31 minutes ago is.
  - Starting a refresh while one is running starts nothing.
  - An unsubscribe that arrives through `merge_payload` hides that channel's videos from the feed query.
  - With an empty subscription list the page shows the empty state with an import button and no network call is made.
  - With the network unavailable the page still shows cached rows and a single "could not refresh" line.
  - Three hundred missing avatars produce at most three avatar requests in flight at any time.
  - No request made by a refresh carries a cookie.
- **Verification:** on the Windows desktop, with 300 subscriptions, relaunching shows videos in the first frame and the refresh finishes in under a minute; the Continue watching shelf still appears above the feed.

### U7. Takeout import and library backup

- **Goal:** A user can bring their subscriptions from Google and move their library between installs.
- **Requirements:** R11, R13, R16, R31.
- **Dependencies:** U6.
- **Files:** `crates/youtube/src/takeout.rs`, `src/db.rs`, `src/app.rs`, `Cargo.toml` (`rfd`, `zip`), `README.md`.
- **Approach:**
  1. Core: read subscriptions from a `.csv` or a `.zip`, in memory. Nothing is ever extracted to disk. In a zip, scan `.csv` entries and take the first in which some row's second column, the channel URL, ends with that row's channel id; a full export also holds `channel.csv` and `comments.csv`, which start with a channel id too. Read by column position, never by header text. Strip a byte-order mark, parse quoted fields properly, validate ids per KTD20, and cap entry size, entries scanned, rows and title length.
  2. Database: a bulk subscribe that inserts new channels in one transaction, leaves existing live rows untouched, and revives a previously unsubscribed channel with a fresh timestamp. It does not go through `db::set_subscription`, which would re-stamp every row and blank stored avatars.
  3. App: a "Library" card in Settings with Import from Google Takeout, Export library and Import library. The card acts immediately and is not part of the Save settings draft. Files are chosen through a native dialog (`rfd`) opened off the UI thread, with the result returned as a `Msg`, so the embedded player keeps rendering.
  4. Library export writes the `db::export_payload` snapshot to a file the user picks. Library import reads one, with a size cap, and runs `db::merge_payload`. The card says that importing merges.
- **Patterns to follow:** `db::set_subscription` tombstone rules; `db::export_payload` and `db::merge_payload`; settings cards in `view_settings`.
- **Test scenarios:**
  - Covers AE2. A German-language zip with 250 rows, 30 already subscribed, adds 220 and reports "220 added, 30 already subscribed".
  - A loose `subscriptions.csv` with an English header imports the same way.
  - A file starting with a byte-order mark imports its first row correctly.
  - A channel title containing a comma inside quotes keeps its full title.
  - Rows with `http://` and `https://` channel URLs are both accepted.
  - A row whose first column is not a valid channel id is skipped.
  - A zip with no subscriptions file, an empty csv and a file that is not a zip each produce a one-line explanation and change nothing.
  - A zip whose only match is `watch-history.html` says that history import is not supported.
  - A zip entry larger than the cap is refused without being read whole.
  - Importing the same file twice adds nothing the second time.
  - Existing subscriptions keep their avatar and `updated_at` after an import.
  - A channel unsubscribed earlier is subscribed again by the import and survives the next sync merge.
  - Library export then import into an empty database reproduces subscriptions, history, saved videos and playlists.
  - The exported library file contains no setting outside `SYNCED_SETTINGS`, and a test pins that list to its current twelve keys.
- **Verification:** on the Windows desktop a real Takeout zip imports through the dialog while a video keeps playing, and the Subscriptions page fills; an exported library imports into a fresh throwaway profile.

### Phase 4: Sign-in

### U8. Core session

- **Goal:** The core can hold a YouTube session, sign requests with it, and notice when it ends.
- **Requirements:** R5, R16, R22.
- **Dependencies:** U2.
- **Files:** `crates/youtube/src/session.rs`, `crates/youtube/src/client.rs`, `crates/youtube/src/lib.rs`, `crates/youtube/Cargo.toml` (`sha1_smol`).
- **Approach:** Build the jar, the session file and sidecar, the epoch and the write-back guard per KTD8; the authorization header and bootstrap per KTD10; and the signing function with its destination list per KTD19. Loading accepts Netscape text from any source and keeps `youtube.com` cookies only, including `#HttpOnly_` lines. Expose the session state (Private, Signed in, Expired) and a sign-out that clears the jar, bumps the epoch and deletes the session folder.
- **Patterns to follow:** tubetui `src/session.rs` (`parse_cookies`, `authorization`, `sapisidhash`, `has_login`).
- **Test scenarios:**
  - The authorization header for timestamp `1700000000` and SAPISID `abcSAPISID` with no session id is `SAPISIDHASH 1700000000_b4d59c573190b5106be035dd4b3e304f7edd9c46`.
  - With `__Secure-1PAPISID` and `__Secure-3PAPISID` present, all three schemes appear in one header; with a user session id, each hash ends in `_u`.
  - A Netscape file with cookies for `youtube.com`, `google.com` and another site yields a jar and a session file holding the `youtube.com` cookies only; `#HttpOnly_` lines are kept and malformed lines ignored.
  - A domain such as `notyoutube.com` is not accepted as `youtube.com`.
  - Input without `SAPISID` or without `LOGIN_INFO` is rejected with "This file has no YouTube sign-in".
  - A `Set-Cookie` for `__Secure-1PSIDTS` on a response replaces the stored value and the file on disk reflects it.
  - A response for a request made before sign-out does not recreate the session file.
  - A response for a request made under one sign-in does not write into the jar of the next.
  - Two responses that rotate different cookies at once both end up in the file.
  - A response containing a `signInEndpoint` page with no items moves the session to Expired, and Expired requests carry no cookie.
  - Covers AE8. The signing function refuses `suggestqueries-clients6.youtube.com`, a `/feeds/` URL, a `googlevideo.com` URL and a ping URL on another host or on plain HTTP.
  - A signed request that receives a redirect does not follow it.
  - Sign-out leaves no file in the session folder.
  - With the sidecar present and the network down, the session loads as Signed in without a fetch.
- **Verification:** the crate's tests pass on Linux. Nothing in the app changes yet.

### U20. Account spike on the Windows desktop

- **Goal:** Every bet that only a real account can settle is settled in one sitting, before any account interface is built.
- **Requirements:** R14, R17, R18, R19, R20, R21.
- **Dependencies:** U8.
- **Files:** `crates/youtube/examples/probe.rs`.
- **Approach:** Give the `probe` example a signed mode that takes a cookies.txt path. The user exports a cookies.txt from a private window of the browser they use and runs the probe on the Windows desktop, with the executor's help. In that sitting the probe:
  1. Loads the cookies through U8 and proves the KTD10 bootstrap and authorization against the live site.
  2. Saves the raw responses the later units need: home, subscriptions, channels, guide, history, playlists, Watch later, Liked videos, signed viewer state for one video, and `playbackTracking` for one video.
  3. With the user's go-ahead for each, likes and un-likes one video, subscribes to and unsubscribes from one channel, adds and removes one Watch later entry, and saves the replies.
  4. Sends one history ping pair for one video; the user checks youtube.com history and the resume bar.
  5. Records the time, so the same session can be tried again a day later for R14.
- **Execution note:** This unit needs the user present and is a stop condition. Raw captures follow the Verification Contract rules. If the bootstrap or authorization fails, fix U8 before anything else in Phase 4. If the history ping does not register, U11 ships without reporting only with the user's agreement.
- **Test expectation:** none -- a live probe; its captures become the fixtures of U10, U19 and U11.
- **Verification:** the probe prints the signed-in account's channel count and the first titles of Home; the user confirms the like, subscription, Watch later entry and history entry appeared and were removed again; a day later the same session file still loads Home.

### U18. Mode switch, Account card, cookies.txt and Firefox sign-in

- **Goal:** The app knows which mode it is in, and a user can sign in from a file or from Firefox and sign out again.
- **Requirements:** R5, R10, R14, R15, R16, R22.
- **Dependencies:** U4, U7, U20.
- **Files:** `src/signin.rs` (new), `src/tools.rs` (new), `src/app.rs`, `src/main.rs`, `src/stream.rs`, `src/sync.rs`, `Cargo.toml` (windows-sys job object features).
- **Approach:**
  1. `src/tools.rs`: move the "next to the exe, else PATH" lookup that exists in `stream::ytdlp` and `sync::rclone_binary`, and the child-with-deadline loop from `src/stream.rs`, into one place, and start children in a job per KTD14.
  2. App mode state from the core session. A mode change clears every in-memory account result, resets `Load` fields for account pages, and applies the page redirect rule under the mode table. Account results carry the epoch they were requested under and are dropped when it no longer matches.
  3. An "Account" card in Settings that acts immediately, outside the Save settings draft: the current mode, the statements of R15, Import cookies.txt (native dialog), Read from Firefox (profile list), and Sign out. It offers only the ways that passed R14's day-later condition in U20 and U9, and on platforms other than Windows it says sign-in is not available yet.
  4. Firefox: run the bundled yt-dlp with the export arguments in the Appendix into a raw file inside the session folder, hand its text to the core, and delete the raw file whatever happens.
  5. The cookies.txt instructions reproduce the private-window method, name the browser whose export lasted in U20 and the "Get cookies.txt LOCALLY" extension exactly. After a successful import the card offers one click to delete the exported file, whose path is held in memory only. The Firefox option is labelled as short-lived unless Firefox was signed in from a private window.
  6. Sign out calls the core's sign-out and says that the session stays valid at Google until it is removed there. At launch, sweep the session folder of raw exports and of any browser profile folder left by U9.
- **Patterns to follow:** tubetui `refresh_cookies` and its Firefox profile paths; `stream::ytdlp_command` for child processes; settings cards in `view_settings`.
- **Test scenarios:**
  - Covers AE1. A fresh profile starts in Private and no session folder exists after searching and playing.
  - Covers AE4. With an expired session, an account page shows the sign-in-again message, the subscribe button is disabled, and search still succeeds.
  - A result that arrives after a mode change is dropped.
  - Signing out while on an account page lands on Subscriptions.
  - A Firefox export that fails because yt-dlp reports no login shows that reason, leaves the mode unchanged, and leaves no raw file.
  - A successful Firefox export leaves only the filtered session file and sidecar in the session folder.
  - A raw export left behind by a crash is removed at the next launch.
  - The Firefox export arguments start with `--ignore-config` and contain no verbose flag.
  - Neither the sync payload nor the library export contains a cookie value, the session folder path or the mode.
  - The helper lookup finds a program beside the exe before one on `PATH`.
  - Ending a job ends a child process that the spawned process started.
  - The picked cookies.txt is never copied into the session folder, and the delete offer removes exactly that file.
  - On a platform other than Windows the card offers no sign-in and no session folder is created.
- **Verification:** on the Windows desktop the Account card appears, Private stays the default, and importing a deliberately invalid file is rejected with the reason. Signing in with a real account is the user's step.

### U9. Dedicated browser sign-in window

- **Goal:** A Chrome or Edge user can sign in with a couple of clicks.
- **Requirements:** R14, R15, R16.
- **Dependencies:** U18.
- **Files:** `src/signin.rs`, `crates/youtube/src/session.rs`, `src/app.rs`, `Cargo.toml`.
- **Approach:**
  1. Find Edge or Chrome by absolute path in their known install locations.
  2. Start it with a profile folder inside the session folder and the YouTube sign-in page. Let the browser choose the debugging port and read it from the profile's `DevToolsActivePort` file. Never pass a flag that widens who may connect.
  3. Ask for cookies of YouTube URLs only, until a login is present. The conversion from the DevTools cookie list to jar entries lives in the core, so it is tested on Linux.
  4. Start the browser through `src/tools.rs`, so it cannot outlive the app. Close it and delete the profile folder as soon as the cookies are read, and also on cancel and on a hard time limit. U18's launch sweep removes a profile left by a crash.
  5. The button's text says that a separate browser window opens and RustTube reads the YouTube cookies from it.
- **Execution note:** Prototype first, on the Windows desktop, with the user signing in, Chrome and Edge separately. Decide there between a debugging port and `--remote-debugging-pipe`, which leaves no listening socket. A browser passes only if Google lets the sign-in complete and the captured session still loads Home a day later, after an app restart, with the browser profile gone. If neither browser passes, remove this unit's code, keep U18's methods, and tell the user. Do not work around a refusal.
- **Patterns to follow:** `src/tools.rs` child handling; U18's adopt-and-validate path.
- **Test scenarios:**
  - A hand-written DevTools cookie list converts to jar entries the U8 loader accepts as a login.
  - A cookie list without a login keeps polling; cancel stops the browser and leaves the mode unchanged.
  - Reaching the time limit closes the browser, deletes the profile folder and leaves the mode unchanged.
  - With neither browser installed, the button is disabled with an explanation.
  - The launch arguments contain no flag that allows remote origins or a non-loopback address.
  - After a successful sign-in the profile folder no longer exists.
  - A profile folder left behind by a crash is removed at the next launch.
- **Verification:** the user signs in through the window on the Windows desktop and the app reaches Signed in, with no browser process and no profile folder left behind, and is still signed in a day later; or the unit is dropped with the reason recorded in the README.

### U10. Signed-in feeds: Home, Subscriptions, sidebar

- **Goal:** A signed-in user opens the app to their own YouTube home and subscriptions.
- **Requirements:** R9, R17, R22, R28.
- **Dependencies:** U18.
- **Files:** `crates/youtube/src/account.rs`, `crates/youtube/tests/fixtures/`, `src/app.rs`.
- **Approach:**
  1. Build fixtures from the U20 captures of `FEwhat_to_watch`, `FEsubscriptions`, `FEchannels` and `guide`. A committed fixture is rebuilt by allow-list, on the Windows desktop: the structure is kept and every id, title, name, token and URL is replaced.
  2. Core: each feed is a signed `browse` with its id, parsed by the U2 extractor, with continuation. The channel list merges `FEchannels` in each sort order with `guide`, as tubetui does, to get past the listing cap. Shorts shelves and recommendation shelves inside the subscriptions feed are dropped.
  3. App: add the Home page and make it the launch route when signed in. The Subscriptions page and the sidebar follow the mode table; the account's channels are held in their own field, because every finished sync reloads the local list.
  4. A signed-out response on any of these moves the session to Expired.
- **Patterns to follow:** tubetui `my_channels`, `collect_channels`, `collect_guide_channels`; the page checklist in `src/app.rs`.
- **Test scenarios:**
  - Each rebuilt fixture parses to a non-empty list with ids and titles.
  - A home continuation fixture appends without repeating ids.
  - The channel list from two sort orders plus the guide has no duplicate ids.
  - A subscriptions feed fixture containing a Shorts shelf returns only the regular videos.
  - An account with no subscriptions yields empty lists and the pages show an empty state, not an error.
  - Covers AE3. Signing in and out leaves the local subscriptions table unchanged row for row.
  - A sync that finishes while signed in does not replace the sidebar's account channels with the local list.
  - The launch route is Home when signed in and Subscriptions in Private.
  - The local feed refresh does not run while signed in.
  - Clicking a video on Home starts playback before details arrive.
- **Verification:** with the user signed in on the Windows desktop, Home, Subscriptions and the sidebar show the same items as youtube.com in a browser. No screenshot is taken while signed in.

### U19. History, Watch later, Liked videos, account playlists

- **Goal:** A signed-in user can browse their YouTube history and playlists.
- **Requirements:** R9, R18, R20, R22.
- **Dependencies:** U10.
- **Files:** `crates/youtube/src/account.rs`, `crates/youtube/tests/fixtures/`, `src/app.rs`.
- **Approach:** Rebuild fixtures from the U20 captures of `FEhistory`, `FEplaylist_aggregation`, `VLWL` and `VLLL` as in U10. Core: history keeps its day headings; the account's playlists list puts Watch later and Liked videos first. App: a YouTube tab on History beside This device, sidebar entries for Watch later and Liked videos, and an account section on the Playlists page, all following the mode table. The local Saved page is relabelled "Saved on this device".
- **Patterns to follow:** tubetui `parse_history`, `history_day`, `collect_playlists`; the remote playlist page in `src/app.rs`.
- **Test scenarios:**
  - A history fixture groups videos under "Today", "Yesterday", a weekday, "Oct 8" and "Oct 8, 2024", each mapped to the right day.
  - A history continuation fixture appends older days.
  - A playlist lockup of type playlist yields id, title and item count; `WL` and `LL` appear first.
  - Opening Watch later lists its videos and pages through a continuation.
  - An empty history and an account with no playlists show empty states.
  - Browsing YouTube history writes nothing to the local history table.
  - Watch later, Liked videos and the account section are absent in Private mode.
- **Verification:** with the user signed in, History, Watch later, Liked videos and Playlists show the same items as youtube.com.

### U11. Account actions and history reporting

- **Goal:** A signed-in user can rate, subscribe, manage playlists and have their watching recorded on their account.
- **Requirements:** R18, R19, R20, R21.
- **Dependencies:** U19.
- **Files:** `crates/youtube/src/account.rs`, `src/app.rs`, `src/db.rs`.
- **Approach:**
  1. Core: the signed viewer-state call of KTD19, and the write calls per KTD13: rate, subscribe and unsubscribe, add to and remove from a playlist including `WL`. Each returns the confirmed new state from the response.
  2. App: like and dislike buttons on the watch page showing the current rating; the subscribe button follows the mode table; the bookmark menu gains "Watch later" and the account's playlists when signed in. An action updates its button at once, ignores further clicks until the call returns, and reverts with a message if it fails.
  3. History reporting per KTD12, behind a device-local setting "Add what I watch to my YouTube history", on by default while signed in and independent of the local history setting.
- **Execution note:** Fixtures for viewer state and action replies come from the U20 captures. Build history reporting only if the U20 ping registered. If it did not, stop and ask; with the user's agreement, ship the actions without reporting and record R18's second half as not met.
- **Patterns to follow:** tubetui `set_subscription`, `parse_subscription_reply`, `rate`; `toggle_subscription` and the bookmark menu in `src/app.rs`.
- **Test scenarios:**
  - A viewer-state fixture with `likeStatus: LIKE` shows the like button active; `INDIFFERENT` shows neither.
  - The like request goes to `like/like` with `target.videoId` set to the open video, whatever paths the response contained.
  - `params` from an endpoint object whose `videoId` is a related video is not used, and the documented body is sent instead.
  - A subscribe reply with `updateSubscribeButtonAction.subscribed: true` confirms subscribed; a reply without it is reported as failed and the button reverts.
  - Covers R21. Subscribing while signed in leaves the local subscriptions table unchanged.
  - Adding to `WL` sends `ACTION_ADD_VIDEO`; removing sends `ACTION_REMOVE_VIDEO_BY_VIDEO_ID`.
  - A second click while a write is pending sends nothing.
  - A failed action shows one message, reverts the button, and changes the session state only when the response is a signed-out page.
  - With the reporting setting off, no `player` tracking call and no ping is made.
  - With it on, the start ping is sent after playback starts and carries a 16-character client playback nonce; the final ping carries the position.
  - A hover preview, a prefetch and a download send no ping.
  - The reporting setting is not in the sync payload.
  - Like, dislike and playlist entries are absent in Private mode and disabled when the session has expired.
- **Verification:** with the user signed in, liking a video, adding it to Watch later and subscribing to a channel each show up on youtube.com; a watched video appears in YouTube history.

### Phase 5: Comments, downloads, live

### U12. Comments

- **Goal:** People can read the conversation under a video.
- **Requirements:** R5, R9, R23.
- **Dependencies:** U4.
- **Files:** `crates/youtube/src/watch.rs`, `crates/youtube/tests/fixtures/`, `src/app.rs`.
- **Approach:** Core: fetch a comments page from its continuation through `next`, reading bodies from `commentEntityPayload` mutations with the older `commentRenderer` as fallback, and returning the next-page token and each comment's reply token. The first page arrives as a `reloadContinuationItemsCommand` and later pages as `appendContinuationItemsAction`. The page's own next token is the one directly in the list; a token inside a comment's `replies` belongs to that comment and is never taken for the page's. App: a comments section under the description that loads when the watch page opens, with Load more and a per-comment Show replies. Comments are fetched anonymously in every mode (KTD19).
- **Patterns to follow:** tubetui `parse_comments`; the description and notes blocks of the watch view in `src/app.rs`.
- **Test scenarios:**
  - An entity-format fixture yields author, text with line breaks, like count as shown by YouTube and published text.
  - A renderer-format fixture yields the same fields.
  - A comment with zero likes shows no like count.
  - The next-page token appends the second page without duplicates; a last page hides Load more.
  - A reply token returns replies for that comment only.
  - A video with comments turned off shows "Comments are turned off", and a video with none shows "No comments yet".
  - A failed comments call shows a retry line and does not affect playback or the rest of the page.
  - Switching to another video while comments load drops the late result.
- **Verification:** on the Windows desktop a popular video shows comments within a second or two of opening, more load on demand, and replies expand.

### U13. Download queue

- **Goal:** Videos can be saved to disk through a queue the user can watch and control.
- **Requirements:** R5, R16, R25, R31.
- **Dependencies:** U18.
- **Files:** `src/downloads.rs` (new), `src/tools.rs`, `src/db.rs`, `src/app.rs`, `src/main.rs`. The updater's exit is in `src/app.rs`, so `src/update.rs` does not change.
- **Approach:**
  1. A `downloads` table (KTD7): row id, video id, title, channel, state, file path, error, timestamps. One row per video id.
  2. Workers per KTD14 and KTD11, with arguments from a pure builder (Appendix): progress on stdout, a temp folder named from the row id inside the download folder, a format capped at the user's quality that prefers H.264 with AAC in MP4, and the final path printed after the move.
  3. `ffmpeg` is located through `src/tools.rs` and passed by absolute path. YouTube offers this client no single-file format, so without ffmpeg nothing can be downloaded: the Download action is disabled and says that downloads need ffmpeg and where to put it.
  4. A Downloads page: one row per entry with a progress bar, Cancel, Retry, Open and Show in folder. A Download entry in the watch page menu and the card menu.
  5. Open and Show in folder go through the same mechanism as `update::reveal`, never through a command interpreter. Open is offered only when the file is inside the download folder and has a media extension; otherwise only Show in folder.
  6. Cancel ends the download's job and removes the temp folder, after checking it is a direct child of the download folder. App exit, including the updater's exit, ends every job and leaves partial files. At launch, entries left Running or Queued become Interrupted.
  7. Settings: the download folder, defaulting to `Videos\RustTube`, stored device-locally.
- **Patterns to follow:** tubetui's download arguments; `stream::ytdlp_command` with `CREATE_NO_WINDOW`; the multi-message worker precedent in `install_update`.
- **Test scenarios:**
  - A progress line updates percent, speed and time left; an unrelated line is ignored. yt-dlp prints the template without its `download:` selector, so a real line starts `rusttube `, as in `rusttube  42.3%|1.2MiB/s|00:31`; both forms are read.
  - Queueing a video that is already Queued or Running does not add a second entry; one that is Done offers to download again in the same row.
  - With two Running, a third stays Queued and starts when a slot frees.
  - Covers AE5. Entries left Running at shutdown load as Interrupted, and Retry requeues them.
  - Cancel moves a Running entry to Cancelled and its temp folder is gone.
  - A temp path that is not a direct child of the download folder is never removed.
  - A non-zero exit stores the last error line from yt-dlp, shortened, and offers Retry.
  - Without ffmpeg the Download action is disabled with the notice and no entry is queued; with ffmpeg beside the exe it is enabled.
  - The argument list starts with `--ignore-config`, contains no cookie or header option in any mode, and places the watch URL after `--`.
  - A title containing `&`, quotes and characters Windows forbids in file names produces a valid path, and Open passes that path as one argument.
  - A finished file with an extension outside the media list offers Show in folder only.
  - A live or upcoming video cannot be queued and the menu entry says so.
  - A missing download folder is created; an unwritable one fails the entry with a clear message.
  - The download folder setting is not in the sync payload.
- **Verification:** on the Windows desktop a 1080p download finishes as a playable MP4, Open and Show in folder work, cancelling during the final merge leaves no yt-dlp or ffmpeg process, and closing the app mid-download leaves an Interrupted entry and no yt-dlp process.

### U14. Live streams and Streamlink

- **Goal:** Live and upcoming videos behave sensibly, and Streamlink is used when the user has it.
- **Requirements:** R26.
- **Dependencies:** U18.
- **Files:** `src/stream.rs`, `src/app.rs`, `crates/youtube/src/watch.rs`.
- **Approach:**
  1. `stream::resolve` gains one options value carrying the intent (prefetch or play), whether the video is known to be live, and the variant preferences U16 adds later, so its signature changes once. It reports back whether the player response says the video is live, because history, saved and queue cards do not know.
  2. For a play of a video known to be live, resolve through Streamlink per KTD15; on absence, failure or timeout use the existing path. Prefetch skips cards marked live.
  3. On the watch page for live, from the resolved state: no resume point is stored or applied, no chapters, no SponsorBlock lookup, a Live badge instead of the duration, and the seek bar hidden.
  4. An upcoming video shows its scheduled start time and does not try to play.
  5. A device-local setting under Playback: "Use Streamlink for live streams when installed", on by default, showing whether it was found.
- **Patterns to follow:** tubetui's Streamlink invocation (Appendix); `stream::resolve` fallback chain; the live flag handling for hover previews in `src/app.rs`.
- **Test scenarios:**
  - Covers AE6. With no Streamlink, a live video resolves through the existing path and stores no resume point.
  - With a stub Streamlink that prints an `https://` URL, that URL is used; with a stub that exits non-zero, prints nothing or prints something else, the existing path is used.
  - A Streamlink that hangs is abandoned after the limit and the existing path is used.
  - With the setting off, or with a prefetch intent, Streamlink is never started.
  - The Streamlink argument list starts with `--no-config` and contains no cookie or header option.
  - A video opened from History, whose card says not live, is treated as live once the player response says so.
  - A card with duration 0 that is not live still gets a resume point and is not marked completed at once.
  - An upcoming video shows its start time and no error block.
  - Watch statistics still accrue for live playback while no history position is written.
- **Verification:** on the Windows desktop a live stream plays with and without Streamlink installed, and a scheduled premiere shows its start time.

### Phase 6: Speed and quality

### U15. Prefetch on every list

- **Goal:** Hovering anything starts the work a click will need.
- **Requirements:** R27, R28.
- **Dependencies:** U4, U12, U14.
- **Files:** `src/app.rs`, `crates/youtube/src/lib.rs`.
- **Approach:** Move the 140 ms hover prefetch into the shared card widget, so every list has it without per-list code. On the same hover, fetch the anonymous watch-page details once and keep them for five minutes, so the detail call on click is answered from memory. On opening a video, start the stream, the details and the comments together, and render each when it lands. While signed in, the viewer-state call of KTD19 goes out on open, never on hover.
- **Patterns to follow:** `App::resolve`, `Streams::claim` and the hover timing in `src/app.rs`.
- **Test scenarios:**
  - Hovering a card for 140 ms claims one stream resolution and one detail fetch; hovering it again within five minutes starts neither.
  - Moving across ten cards quickly starts no prefetch.
  - A click on a prefetched card shows details without a second anonymous watch call.
  - A cached detail older than five minutes is refetched.
  - A hover while signed in makes no signed call.
  - A card on Home, in search results, in a playlist and in History all prefetch through the same path.
- **Verification:** on the Windows desktop, timing output shows click to first frame at or below the baseline after a hover, from Search and Subscriptions, and from Home when the user is signed in.

### U16. Quality defaults

- **Goal:** The app picks the smoothest stream the machine plays well.
- **Requirements:** R29.
- **Dependencies:** U14.
- **Files:** `src/stream.rs`, `src/embed.rs`, `src/app.rs`, `tests/fixtures/hls-master.m3u8`, `tests/fixtures/hls-master-codecs.m3u8` (new).
- **Approach:**
  1. Rank variants per KTD16, fed through the options value U14 added.
  2. A device-local setting under Playback: "Hardware decoding" (Auto or Off).
  3. On Windows, try `hwdec=auto-copy` for the embedded player in place of `no`.
- **Execution note:** Validate step 3 on the Windows desktop before changing the default: play 1080p60 and 2160p60 for a minute each and watch for black frames and dropped frames, reading the decoder in use from mpv's log. If either appears, leave the Windows default at software decoding and keep the setting. Check the hover preview at 60 fps too; if it stutters, give previews their own 30 fps variant from the same playlist.
- **Patterns to follow:** `pick_variant`, `pick_audio` and their tests in `src/stream.rs`; option setup in `src/embed.rs`.
- **Test scenarios:**
  - Covers AE7. With the cap at 1080p and the fixture's variants, the 1080p60 H.264 variant is chosen.
  - A `VIDEO-RANGE=PQ` variant is never chosen while an SDR variant exists at or below the cap.
  - With the cap at 2160p, where only VP9 exists above 1080p, the 2160p VP9 SDR variant is chosen.
  - A 30 fps video, which offers no 60 fps variant, resolves to its tallest variant under the cap.
  - The old fixture without `FRAME-RATE` or `CODECS` still picks the tallest variant under the cap.
  - The audio rendition still matches the chosen variant's audio group.
- **Verification:** on the Windows desktop a 60 fps video plays at 60 fps at the capped height, and the outcome of the validation in the execution note is recorded in the README.

### U17. README, release packaging, version

- **Goal:** The project describes what it now is and ships as the fork.
- **Requirements:** R3, R32, R33.
- **Dependencies:** all.
- **Files:** `README.md`, `NOTICE`, `.github/workflows/release.yml`, `Cargo.toml`, `Cargo.lock`.
- **Approach:** Rewrite the README's privacy statement, mode description, feature table, build section, layout section and known limitations. State plainly that metadata requests now go to YouTube from the user's own address in both modes, as playback always did, and that releases come from the fork owner's GitHub account. Credit tubetui and note the AGPL version 3 terms (KTD17). Leave what `release.yml` builds and tests as it is, apart from release-note wording. Bump the version to 0.4.0, keeping the product name and plain version numbers so the updater's ordering holds.
- **Test expectation:** none -- documentation and packaging; the release workflow run is the proof.
- **Verification:** the README no longer mentions Invidious, Piped or instances; a manual run of the release workflow on the fork produces a Windows zip that starts on the Windows desktop.

---

## Verification Contract

| Gate | Where | Command or check | Applies to |
|---|---|---|---|
| Core tests | Linux dev box and CI | `cargo test -p rusttube-youtube` | U2, U3, U6, U7, U8, U9, U10, U11, U12, U19 |
| Account spike | Windows desktop, user present | the U20 probe run and its day-later repeat | U20 |
| Core live tests, anonymous only | Linux dev box, by hand | `cargo test -p rusttube-youtube -- --ignored` | U3, U6, U12 |
| App build | Windows desktop | `cargo build --target x86_64-pc-windows-gnu` through `scripts/build-windows.ps1` | every unit |
| Workspace tests | Windows desktop and CI | `cargo test --workspace --target x86_64-pc-windows-gnu` | every unit |
| Playback tests | Windows desktop | `cargo test --target x86_64-pc-windows-gnu mpv_plays_a_video_quickly -- --ignored --nocapture` | U4, U14, U15, U16 |
| Launch check | Windows desktop | start the exe against a throwaway profile at the unit's start route, capture with `RUSTTUBE_SHOT`, confirm what the frame shows | U4, U6, U7, U12, U13, U18 |
| Hands-on checklist | Windows desktop, the user | the outcomes in each unit's Verification that need pointer, dialog or minute-long playback, one list per phase | U4, U7, U12, U13, U14, U15, U16, U18 |
| Account checks | Windows desktop, user signed in | the user-visible outcomes in U9, U10, U11, U19 | U9, U10, U11, U19 |
| Private-mode audit | Linux and Windows | the AE1 and AE8 tests and the source audit test; no session folder exists after a Private session | U2, U4, U6, U8, U11, U12, U13, U14, U15, U18 |

Rules that hold for every gate:

- The session file never leaves the Windows desktop. It is never copied to the Linux box, never a CI secret, and never in a fixture.
- Raw account captures are treated the same way: they stay on the Windows desktop outside the repository, the allow-list rebuild runs there, only the rebuilt fixture is copied off, and the raw captures are deleted once that unit's fixtures are committed.
- A capture proves only what its one frame shows. Anything else in a unit's Verification goes on the hands-on checklist and is reported as unchecked until the user has done it.
- No screenshot is taken while signed in.
- The app crate does not build on Linux. Where a Windows cross C compiler is set up, `cargo check --target x86_64-pc-windows-gnu` is a faster first gate than a round trip to the Windows desktop.

---

## Definition of Done

- Every requirement R1 to R33 is met, or is listed in the final report as not met with the reason. U9 and the reporting half of U11 may end that way through their gates, and so may any outcome still waiting on the hands-on checklist.
- All gates in the Verification Contract pass for the units they apply to, on the final commit.
- The 99 tests that pass today still pass, apart from tests of deleted Invidious and Piped code, which are removed with it.
- A fresh throwaway profile on the Windows desktop starts in Private mode, searches, plays a video with comments, and has no session folder.
- An existing profile from version 0.3.15 opens with its subscriptions, history, saved queue and settings intact.
- No code from an abandoned approach remains: no dead Invidious or Piped paths, no unused prototype from U9, no commented-out alternatives.
- The README matches the shipped behavior, and ported files carry their licence header.

---

## Appendix

### InnerTube requests

All calls: `POST https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false`, body `{"context":{"client":{"clientName":"WEB","clientVersion":"2.20261125.00.00","hl":"en"}}, ...}`.

Headers, anonymous: `Content-Type: application/json`, `Origin: https://www.youtube.com`, `X-YouTube-Client-Name: 1`, `X-YouTube-Client-Version: <version>`, a desktop Chrome `User-Agent`.

Headers added by the signing function: `Authorization`, `X-Origin: https://www.youtube.com`, `X-Goog-AuthUser: <SESSION_INDEX>`, `X-Goog-PageId: <delegated id>` for brand channels, `X-Youtube-Bootstrap-Logged-In: true`, `Cookie`.

| Purpose | Endpoint | Body | Signed |
|---|---|---|---|
| Search videos | `search` | `{query, params:"EgIQAQ=="}` | no |
| Search channels | `search` | `{query, params:"EgIQAg=="}` | no |
| Search playlists | `search` | `{query, params:"EgIQAw=="}` | no |
| Any next page | same endpoint | `{continuation}` | as the first page |
| Watch page | `next` | `{videoId, contentCheckOk:true, racyCheckOk:true}` | no |
| Viewer state | `next` | same body | yes |
| Comments, replies | `next` | `{continuation}` | no |
| Channel uploads | `browse` | `{browseId:"UC...", params:"EgZ2aWRlb3PyBgQKAjoA"}` | no |
| Playlist | `browse` | `{browseId:"VL"+id}` | no |
| Home, subscriptions, history | `browse` | `{browseId:"FEwhat_to_watch" / "FEsubscriptions" / "FEhistory"}` | yes |
| My channels | `browse`, `guide` | `{browseId:"FEchannels"}`, `{}` | yes |
| My playlists | `browse` | `{browseId:"FEplaylist_aggregation"}` | yes |
| Watch later, Liked | `browse` | `{browseId:"VLWL"}`, `{browseId:"VLLL"}` | yes |
| Tracking URLs | `player` | `{videoId}` | yes |
| Like, dislike, clear | `like/like`, `like/dislike`, `like/removelike` | `{target:{videoId}}` plus `params` per KTD13 | yes |
| Subscribe, unsubscribe | `subscription/subscribe`, `subscription/unsubscribe` | `{channelIds:[id]}` plus `params` per KTD13 | yes |
| Add to playlist | `browse/edit_playlist` | `{playlistId, actions:[{action:"ACTION_ADD_VIDEO", addedVideoId}]}` | yes |
| Remove from playlist | `browse/edit_playlist` | `{playlistId, actions:[{action:"ACTION_REMOVE_VIDEO_BY_VIDEO_ID", removedVideoId}]}` | yes |

Other URLs, never signed: suggestions `GET https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&xhr=t&hl=en&q=`, answering `[q, [[text, 0, [..]], ..]]`. Client version: `https://www.youtube.com/sw.js_data`, strip the `)]}'` prefix, JSON path `[0][2][0][0][16]`. Channel feeds: `https://www.youtube.com/feeds/videos.xml?playlist_id=UULF...` for videos, `UULV...` for live streams, and `?channel_id=UC...` for the plain feed. SponsorBlock: `GET https://sponsor.ajay.app/api/skipSegments/<4 hex characters>?categories=[...]`.

### Where responses keep things

| Surface | Items | Continuation |
|---|---|---|
| Search | `videoRenderer`, with `shortsLockupViewModel` in shelves | `continuationItemRenderer` |
| Watch related | `lockupViewModel` | `continuationItemRenderer` |
| Channel uploads | `richItemRenderer` holding `lockupViewModel` | `continuationItemRenderer` |
| Playlist | `lockupViewModel` directly | `continuationItemViewModel` |
| Next pages | `onResponseReceivedActions` / `Endpoints` / `Commands` holding `appendContinuationItemsAction.continuationItems` | same two shapes |
| Comments | `frameworkUpdates.entityBatchUpdate.mutations[].commentEntityPayload` | reply token in `commentRepliesRenderer.contents`; more replies in `continuationItemRenderer.button.buttonRenderer` |

`lockupViewModel`: id in `contentId`, kind in `contentType`, title in `metadata.lockupMetadataViewModel.title.content`, channel, views and age in `...metadata.contentMetadataViewModel.metadataRows[].metadataParts[]`, duration in the thumbnail's bottom overlay badges.

### Authorization

For each cookie that exists, one scheme, space-joined in one header: `SAPISIDHASH` from `SAPISID` (or `__Secure-3PAPISID` when it is missing), `SAPISID1PHASH` from `__Secure-1PAPISID`, `SAPISID3PHASH` from `__Secure-3PAPISID`.

- Without a user session id: `{SCHEME} {ts}_{sha1("{ts} {cookie value} https://www.youtube.com")}`.
- With one: `{SCHEME} {ts}_{sha1("{user session id} {ts} {cookie value} https://www.youtube.com")}_u`.

`SESSION_INDEX`, `DATASYNC_ID` (`delegated||user`, or `user||`) and `LOGGED_IN` come from the `ytcfg.set({...})` block in the `https://www.youtube.com` page fetched with the cookies.

### History pings

From the signed `player` response: `playbackTracking.videostatsPlaybackUrl.baseUrl` then `videostatsWatchtimeUrl.baseUrl`. Add `ver=2`, `cpn=<16 characters from A-Z a-z 0-9 - _>`, `el=detailpage`, `cmt=<position>`. The watch-time URL also takes `st` and `et` and, for the last ping, `final=1`. A 204 means accepted. The host must pass the KTD19 list before any ping is sent.

### Call sites to move in U4

`load_recommendations` (suggestion terms), `request_detail` (watch page, 12 s timeout), `ensure_loaded` for `Route::RemotePlaylist` and `Route::Channel`, `load_search`, `load_feed` (replaced in U6), `refresh_subs` (avatar backfill, replaced in U6), `view_channel` paging, `tick_suggestions`, the `Msg::Detail` handler's `ytdlp_detail` call, the chapter and next-part calls in the watch view, `save_settings` and `load_settings_draft` (instance fields), and `summary::transcript`.

### Helper program arguments

- yt-dlp download: `--ignore-config -f <format> --no-playlist --newline --progress --progress-template "download:rusttube %(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s" --print after_move:filepath [--ffmpeg-location <absolute path>] -P home:<folder> -P temp:<folder>\.rusttube-<row id> -o "%(title)s.%(ext)s" -- <watch url>`.
- yt-dlp Firefox export: `--ignore-config -q --skip-download --flat-playlist -I 0 --cookies-from-browser firefox:<profile> --cookies <raw file in the session folder> :ytsubs`. This is the only invocation that touches cookies, and its output is filtered and deleted.
- Streamlink: `streamlink --no-config --stream-url --stream-sorting-excludes=>{height}p <watch url> best`.

### Windows build recipe

Verified on the Windows desktop on 2026-11-29 with rustup `stable-x86_64-pc-windows-gnu`, WinLibs gcc, the non-v3 `mpv-dev-x86_64` package from the mpv-player-windows SourceForge project, yt-dlp and portable mpv, all in one dependencies folder.

```powershell
$d = '<dependencies folder>'
$env:PATH = "$d\mingw64\bin;$env:USERPROFILE\.cargo\bin;$d\libmpv;$d\yt-dlp;$d\mpv;$env:PATH"
$env:LIBMPV_DIR = "$d\libmpv"
cargo build --target x86_64-pc-windows-gnu
cargo test  --target x86_64-pc-windows-gnu
```

To run the exe, copy `libmpv-2.dll` and `yt-dlp.exe` beside it. For a test launch, point `APPDATA`, `LOCALAPPDATA`, `USERPROFILE` and `HOME` at a throwaway folder and unset `OneDrive`, so the app does not adopt the real cloud folder. `RUSTTUBE_SHOT=<png>` with `RUSTTUBE_SHOT_DELAY_MS=8000` saves a frame and exits.

### Takeout facts

`subscriptions.csv` sits under a localized folder, has a localized header row, and always has three columns in this order: channel id, channel URL, channel title. Watch history exports as HTML unless the user picks JSON. Playlist files hold video ids and dates only.
