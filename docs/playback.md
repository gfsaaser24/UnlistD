# Playback

How video is found, started and played, plus downloads and controls. [Back to the README](../README.md)

egui cannot decode video, so by default UnlistD links **libmpv** and renders its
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
play/pause, 10-second skips, mute, a volume slider, fullscreen and a
**Playback settings** menu for volume, quality and speed. The bookmark menu
saves videos or adds them to a playlist. **Full-width player (hide Up next)**
is in Settings > Playback. Speed, mute and quality persist in the settings
table. When YouTube's watch page cannot be read or has
no description, UnlistD asks the bundled yt-dlp for public metadata without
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
the exe), UnlistD asks it for the URL of a live stream you open and falls back
to the built-in path if it has none within 8 seconds; it is run with
`--no-config`, so its own cookies and headers are never sent. **Use Streamlink
for live streams when installed** in Settings > Playback turns that off.

On Windows, yt-dlp looks through every folder on `PATH` and fails a video when
one of them is a link Windows will not let it walk through ("untrusted mount
point", error 448), which another program's installer can leave there. At
start UnlistD rewrites its own copy of `PATH`, naming the real folder each
link leads to and dropping one that leads nowhere. Nothing on the machine is
changed.

### Casting

The **Cast** button in the player's controls lists the Google Cast devices on
your network: Chromecasts, Google TV and TVs with Chromecast built in.
Speakers and speaker groups are left out, since they show no picture. Pick
one and the video goes on there from where it was. The player becomes the
device's remote: the seek bar, play and pause, the skips, chapters,
SponsorBlock, the sleep timer, quality and speed all act on the device, and
the volume slider and mute set the device's own volume. Speeds beyond the
device's 0.5× to 2× play at the nearest it has. Watch time and resume points
are kept as they are for the built-in player, and the queue and autoplay
carry on there. A video stopped from the TV's remote or from Google Home
stops here too, and Play starts it on the device again; one that breaks off
partway is fetched again and goes on where it was. **Stop casting** in the
same menu ends the cast and closes the media player on the device; the video
waits on its page to go on here. Under the separate mpv window, the button
sits under the title instead.

The device is never given YouTube's addresses. YouTube's streams answer only
the address that asked for them, and refuse to be read by the device's media
player, so UnlistD runs a small relay: it fetches the stream as it does for
itself and hands it to the device over the local network, with the
permission the player needs. That is why the computer has to stay on and
awake while the device plays, and why Windows asks, the first time you open
the Cast menu, whether UnlistD may use private networks: allow it, or no
device shows up and none can reach the relay (UnlistD says so when a device
could not).

A cast plays in H.264, the one codec every Cast device plays. The device is
offered each H.264 quality up to the one set in the player and plays the best
it can: a first- or second-generation Chromecast, for one, takes 1080p at 30
frames a second or 720p at 60. YouTube's H.264 stops at 1080p, so a cast does
too, however high the player is set. When a video has no H.264 within the
quality set that goes with the soundtrack picked for it, it is cast in the
quality this computer would play instead, which an older Chromecast may not
play.

### Chapters, queue and sleep timer

A description with leading timestamps becomes a clickable chapter list under the
video; **N** jumps to the next chapter. When the related list has the following
part or episode from the same channel, the title row gets a **Next** button. The
queue is saved locally and survives restarts. The player settings menu has a
sleep timer: 15, 30 or 60 minutes, or stop at the end of the video (**T** cycles
it).

### SponsorBlock

On by default; Settings turns it off. UnlistD asks the public SponsorBlock API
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
and ffmpeg joins them. Put `ffmpeg.exe` next to `UnlistD.exe` or install it on
`PATH`; without it the Download entry is disabled and says so.

Files go to `Videos\UnlistD` in your user folder on Windows and
`Movies/UnlistD` on macOS, named after the video's title. **Change folder…**
on the Downloads page picks another place; the choice stays on this device. The
picture is capped at the quality you have set: H.264 with AAC in
an MP4 up to 1080p, VP9 or AV1 above that. Live and upcoming videos cannot be
downloaded.

Closing UnlistD stops running downloads. They are listed as interrupted the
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


## Cloud video downloads

In **Downloads**, choose **Set up rclone** to configure a named Cloudflare R2
or S3-compatible remote, such as Bunny S3. Enter its bucket and optional
folder in **Cloud destination**, for example `r2:my-bucket/videos`, then
choose **Save destination**. New downloads upload automatically after the
video and audio are joined. The local file stays available if the upload
fails or you want to watch offline. Use a bucket with write access and add
`no_check_bucket = true` to an R2 rclone remote if its key only has object
access. Clear the destination to save only to disk.

## AI provider sign-in

In **Settings → AI summaries**, choose **OpenAI → Continue with ChatGPT**
to authorize eligible requests on your ChatGPT plan, or choose
**OpenRouter → Connect OpenRouter** to authorize an OpenRouter key.
The browser opens a loopback callback on this device. The connection
lasts until you disconnect, across restarts and updates: it is kept in
UnlistD's local database, as API keys are, and never in the synced file.
Disconnect removes it, and for ChatGPT also revokes it. If OpenAI stops
accepting a ChatGPT sign-in, UnlistD forgets it and asks you to sign in
again. Saving an OpenRouter API key by hand replaces an OpenRouter sign-in.
API-key setup remains
available for all supported providers. Model and reasoning effort
apply to supported requests from the selected provider.
