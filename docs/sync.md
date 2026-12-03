# Data and sync

Where the library lives, how devices are kept alike, and how to move data in and out. [Back to the README](../README.md)

| Platform | Location |
| --- | --- |
| macOS | `~/Library/Application Support/Unlisted/unlisted.db` |
| Windows | `%APPDATA%\Unlisted\unlisted.db` |

### Cloud sync

Settings → Library → Cross-device sync writes **one** `unlisted-sync.json` snapshot into a
cloud folder you already have, or any WebDAV collection. Your provider's own
client moves the file; Unlisted only merges it. There is no Unlisted account and
no server in between.

Pick **Cloud account** and Unlisted lists the clients whose folders it finds on this
machine: **Google Drive, OneDrive, iCloud Drive, Dropbox, Box, pCloud, Proton
Drive, Nextcloud, MEGA, Tresorit, Yandex Disk, Jottacloud and Koofr**. It
never asks for a password — signing in to the provider's desktop app is the whole
setup — and it stores the *provider*, not a path, so the same choice means
`Unlisted/unlisted-sync.json` inside that account on macOS and Windows alike.

Because no path is stored, a second machine set to the same provider picks up the
same file wherever that client mounts it (`~/Library/CloudStorage/…` on macOS, a
drive letter on Windows). **Sync automatically** runs a merge on launch and
every five minutes after that, always pull → merge → push.

Sync can turn itself on. Until a sync setting has been saved on a device, every
launch looks for the folders cloud clients keep on the machine, and if it finds
exactly one provider it adopts that one and syncs at once. It goes by the
folder, not by whether the client is still signed in, so a folder left behind
by a client you signed out of counts too. That is what lets a second machine
pick up your library with no setup, and it also means a library you built up
before signing in to a cloud client is copied there at the next launch. Choose
**Off** under Cross-device sync and save, and the check never runs again on that
device. With no cloud client, or more than one, nothing is adopted and sync is
one click in Settings.

Folder mode still works for a network share or anything else that syncs, and
WebDAV covers Nextcloud/ownCloud-style servers.

**MEGA without a desktop client** uses rclone: pick **rclone** and run the
bundled wizard once per machine (`rclone config` → new remote → choose MEGA →
email, password and 2FA code). Unlisted lists the remotes rclone already has as
clickable chips and stores the path (e.g. `MegaUnlisted:Unlisted`) itself, so
there is nothing to retype or install, and it never stores your MEGA password.

### Merge rules

- **Subscriptions, history, saved videos, playlists, feed tabs, hidden
  channels and followed podcasts**: per-record last-write-wins on `updated_at`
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
Unlisted the zip as it arrived, or the `subscriptions.csv` inside it; the
export can be in any language. The zip is read in memory and nothing is
unpacked to disk. Channels you already follow are left as they are, a channel
you had unsubscribed from is followed again, and the result reads like
"220 added, 30 already subscribed". The same button is on the Subscriptions
page while it is empty. Watch history and playlists from Takeout are not
imported.

**Export library** writes your subscriptions, history, watch time, saved
videos, playlists, feed tabs, hidden channels, followed podcasts, recent
searches and synced preferences to one JSON file, the same snapshot cloud sync
uses. Notes, the download list, API keys and the YouTube session are not in it:
they stay on the device. **Import library** reads such a file and merges it by the
rules above. It adds to what is already here instead of replacing it, and it
cannot bring back something you deleted after the backup was made.

### Credentials

The WebDAV password is stored locally in the app database, never in the synced
snapshot. Use provider app passwords; a future version should move this to the
OS keychain. rclone keeps its own credentials in `rclone.conf`, outside
Unlisted — the app only stores the remote path.

## Moving from RustTube

Unlisted was called RustTube until December 2026. The first time Unlisted
starts on a machine that ran RustTube, it moves what RustTube left behind:

| What | From | To |
| --- | --- | --- |
| Library and settings | `%APPDATA%\RustTube` | `%APPDATA%\Unlisted` |
| Database file | `rusttube.db` | `unlisted.db` |
| YouTube sign-in | `%LOCALAPPDATA%\RustTube` | `%LOCALAPPDATA%\Unlisted` |

On macOS the library moves from `~/Library/Application Support/RustTube`, and
on Linux from `~/.local/share/rusttube`. A folder moves only while the new one
does not exist yet, so this happens once. If a folder cannot be moved, usually
because RustTube is still running, Unlisted says so and does not start;
nothing is changed, and starting it again after closing RustTube finishes the
move.

The sync file is now `Unlisted/unlisted-sync.json` in a cloud folder, and
`unlisted-sync.json` everywhere else. While the old file
(`RustTube/rusttube-sync.json`, or `rusttube-sync.json`) is still there, every
sync also reads it and writes the merged library back to it, so a device still
running RustTube and an updated one keep exchanging changes. Once every device
runs Unlisted, delete the old file and only the new one is kept. A WebDAV
address that names its own file has no old file. With rclone, the folder the
app picked for a remote, `<remote>:RustTube`, becomes `<remote>:Unlisted`, so an
updated device and a newly set up one use the same folder; a path you typed
yourself is kept.

The installer puts the program in `%LOCALAPPDATA%\Programs\Unlisted`. An install
made under the old name stays in `%LOCALAPPDATA%\Programs\RustTube` with its
RustTube shortcuts; move anything you added there, such as `ffmpeg.exe`, into
the new folder, then delete the old folder and shortcuts. Videos downloaded before the rename stay in
`Videos\RustTube` and still open from the Downloads page; new downloads go to
`Videos\Unlisted` unless you chose a folder. The settings read from the
environment for testing are now named `UNLISTED_` instead of `RUSTTUBE_`.
