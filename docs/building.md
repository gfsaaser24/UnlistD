# Building, releasing and the code

For anyone building UnlistD from source or working on it. [Back to the README](../README.md)

## Run it

Requirements:

- Rust 1.92+ for the app (the sign-in view's `wry` needs it); 1.88+ for the YouTube core alone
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
cargo test -p unlistd-youtube   # the YouTube core alone; needs no libmpv
```

The YouTube core (`crates/youtube`) has no GUI dependency and builds and tests
on any platform. The app itself needs libmpv and a desktop.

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
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps build
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps test
.\scripts\build-windows.ps1 -Deps C:\unlistd-deps run -Sandbox
```

The script sets `PATH` and `LIBMPV_DIR` for its own process and changes nothing
on the machine. `run` copies `libmpv-2.dll`, `yt-dlp.exe` and
`WebView2Loader.dll` beside the exe. The last is the loader of the sign-in
view's WebView2: a GNU build links it as a DLL, where an MSVC build links it
in, and `unlistd.exe` does not start without it. The `webview2-com-sys` crate
ships it, and the build puts a copy under
`target\x86_64-pc-windows-gnu\<profile>\build`, where `run` finds it. A
Windows release zip needs it beside the exe as well.
Use `-Sandbox` for test launches. A launch in a profile that has no sync
setting saved adopts a cloud client when it sees exactly one, pulls that
library in and writes a merged snapshot back, so a test launch in your own
profile can touch your real library. `-Sandbox` prevents that in two ways:

- It points the app at a throwaway profile under the dependency folder, which
  hides the cloud folders that live in your user profile, OneDrive among them.
- It starts that profile with sync set to off (`UNLISTD_SET=sync_mode=off`),
  so the app adopts nothing. This is what covers a cloud client mounted as a
  drive, which the profile folders do not hide: Google Drive (any drive letter
  holding `My Drive`) and pCloud (`P:`).

To test sync itself in the sandbox, set it in `UNLISTD_SET` yourself, for
example `sync_mode=folder`; your own value is applied after the script's.

Every pull request, and every push to `main`, runs the same build and the full
test suite on a Windows runner (`.github/workflows/ci.yml`). The workflow can
also be started by hand for any branch, which additionally checks that the
macOS build still compiles.

GitHub starts the jobs. The Linux and macOS ones run on
[Namespace](https://namespace.so), on the runner profiles `unlistd-linux` and
`unlistd-macos`. The Windows ones still run on GitHub's machines, because our
Namespace plan has no Windows runners.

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
`target/debug/unlistd` and skips the build step.

Every run plays a real video from YouTube. Many runs in a row from one network
can bring on YouTube's [sign-in check](account.md), so keep the sample small.

The code supports macOS and Windows: the GL renderer has a Cocoa/OpenGL and a
WGL implementation, and the app looks for a bundled `yt-dlp` before falling
back to `PATH`. Windows is where the app is developed and tested. The release
workflow still builds the macOS app, but what came with the direct YouTube core
(podcasts, feed tabs, notes, downloads, keep-playing, the new look) has not
been run on a Mac, and signing in is Windows-only.

## Releases

Pushing a `v*` tag (or running the Release workflow manually) builds both
platforms and attaches:

- `UnlistD-<version>-macos-arm64.zip` — `UnlistD.app` with libmpv, yt-dlp
  and rclone bundled into `Contents/Frameworks` and `Contents/MacOS`
- `UnlistD-<version>-windows-x64.zip` — `UnlistD.exe` with `libmpv-2.dll`,
  `WebView2Loader.dll`, `yt-dlp.exe` and `rclone.exe` alongside it. Keep them
  in one folder. ffmpeg (for downloads) and Streamlink are not included
- `UnlistD-<version>-windows-x64-setup.exe` — an installer of the same files.
  It installs for the current user into `%LOCALAPPDATA%\Programs\UnlistD`
  without an administrator prompt, adds UnlistD to the Start menu (and to the
  desktop if you tick that), and lists it under Windows' installed apps, where
  it can be uninstalled. Uninstalling leaves your library in
  `%APPDATA%\UnlistD`. The installer is built from `installer/unlistd.iss`
  with [Inno Setup](https://jrsoftware.org/isinfo.php).

All three are unsigned. macOS needs right-click → Open the first time (or
`xattr -dr com.apple.quarantine UnlistD.app`); Windows may show SmartScreen,
where More info → Run anyway works. App data stays local
(`%APPDATA%\UnlistD` on Windows, `~/Library/Application Support/UnlistD` on
macOS).

### Updates

Released builds update themselves. Once a day UnlistD asks GitHub for the
newest release and, when it is newer, shows an **Update** button in the top bar
and in Settings > Library > Local data.

- **macOS:** `Update & restart` replaces the whole `UnlistD.app` bundle —
  Frameworks, libmpv and the bundled `yt-dlp` included — checks the download
  against the SHA-256 digest GitHub publishes for that asset, and relaunches
  into the new build. It needs to be running from an `.app` bundle; a loose
  `cargo run` binary only ever reports that a release exists.
- **Windows:** `Update & restart` downloads and unpacks the release for you.
  After UnlistD closes, an update helper replaces the program files in the
  existing folder and reopens `UnlistD.exe`. Run the packaged `UnlistD.exe`
  from a folder you can write to; no manual download or replacement is needed.
  An installed copy updates the same way, in the folder it was installed to.


On both platforms, your library and settings stay in the separate data folder
listed in [Data and sync](sync.md).

Settings > Library > Local data has **Check for updates automatically** (on by default)
and a manual check. Publishing a release is just tagging: the workflow attaches
both platform zips and the Windows installer, and the updater matches the zips
by name. Set
`UNLISTD_NO_UPDATE=1` to skip the check entirely.

The check asks GitHub without an account, so it only sees releases while the
repository is public. While it is private, Settings says that GitHub shows no
published release, and new versions have to be installed by hand.

## Layout

```
src/main.rs    window bootstrap, and mending PATH before anything starts
src/app.rs     the egui interface: routing, views, async message pump
src/app/away.rs the mini player, the pop-out window and Now playing
src/app/cast.rs the Cast button and menu, and the player as a cast device's remote
src/pip.rs     where a playing video's picture goes away from its page
src/theme.rs   palette and appearances, type, buttons, painted icons, formatters
src/embed.rs   libmpv instance, OpenGL FBO renderer, egui paint callback
src/player.rs  separate mpv process, IPC commands and playback snapshots
src/stream.rs  InnerTube/yt-dlp stream resolution, memory cache, deduplicated prefetch
crates/cast    casting: Cast device discovery (mDNS), the Cast v2 protocol, and
               the relay the device fetches HLS from; tested on Linux against a
               pretend device
crates/youtube direct YouTube client: search, watch pages and comments,
               channels, feeds, playlists, podcasts, captions, chapters and
               next-part matching; the signed-in session, the account's
               pages, and Google Takeout
src/account_import.rs bringing the signed-in account into the library
src/db.rs      SQLite schema, watch writes, continue-watching, merge logic
src/summary.rs AI summaries: OpenAI, OpenRouter, Groq or a custom endpoint
src/sponsor.rs SponsorBlock segment lookup by hash prefix, and skipping
src/sync.rs    folder, WebDAV and rclone backends, sync orchestration
src/notes.rs   the rules behind Markdown notes: tags, excerpts, links, saving
src/update.rs  the release check and the in-place updater
src/downloads.rs yt-dlp download arguments, progress parsing, queue order, workers
src/tools.rs   finding helper programs, and ending one with everything it started
src/signin.rs  the Account card's wording, the sign-in view (WebView2) and its
               profile folder
```

Metadata comes from YouTube directly, through `crates/youtube`: requests to
the endpoints YouTube's own apps use, with no other server in between. They
carry no account and no cookies, except the ones that read the signed-in
account: one function in `client.rs` is the only place a request gets a
session. The one other use of the session is the copy yt-dlp is given when
YouTube asks for a sign-in before it plays anything.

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
cargo test -p unlistd-youtube -- --ignored --nocapture # real metadata
```

`cargo test -- --ignored` runs them all, which also downloads a real video
with yt-dlp and ffmpeg, starts an external mpv, runs rclone against a local
folder, and downloads a published release from GitHub (which only works while
the repository is public). They ask YouTube and GitHub for real, so run them
sparingly.
