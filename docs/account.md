# Signing in and the sign-in check

Signing in is optional. This page says what it does, what it reads, and what happens when YouTube refuses to play without it. [Back to the README](../README.md)

> Unlisted was called RustTube until December 2026. The program file, the installer, the data folder and the `RUSTTUBE_` settings still carry that name.

## When YouTube asks for a sign-in before it plays anything

YouTube sometimes refuses every anonymous request from a network until the
viewer signs in ("Sign in to confirm you're not a bot"). Nothing anonymous gets
past that, so Unlisted does not keep trying: hovers and previews stop asking
for streams for half an hour, which also lets the refusal lift sooner.

If you are signed in (below), a video you open is then asked for with your
account: yt-dlp is given a private copy of the session's cookies, which is
deleted as soon as it has run. Only a video you open is asked for this way,
never a hover, a preview or a download, and nothing is written to your account.
**Play as me when YouTube asks for a sign-in** in Settings → Account turns this
off. YouTube does not support using an account outside its own apps and can
restrict one that is. If you are not signed in, the message says so and points
to Settings → Account.

## Signing in

Signing in is optional; Unlisted works without an account. On Windows,
Settings → Account has a **Sign in to YouTube** button, after plain statements
of what signing in means: while you are signed in Google sees what you watch,
and using a Google account with a third-party app carries a risk to that
account.

The button opens Google's own sign-in page inside the Unlisted window, in a
Microsoft Edge WebView2 (the runtime comes with Windows 10 and 11). You sign in
there as you would in a browser. When the page has gone on to YouTube's home
page, Unlisted reads the view's YouTube cookies, checks them with one request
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

While you are signed in, Unlisted imports the account into its own library:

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
nothing you removed in Unlisted comes back: an unsubscribed channel, a deleted
playlist, a video taken out of Saved, a playlist or History stays removed. An
imported playlist gets an id made from its YouTube id (`yt-<id>`), so a later
import adds to it instead of making a copy. The import only reads the account;
it never changes anything on YouTube, and what it reads is sent nowhere but
into the library. Once there it is ordinary library data, so cloud sync and
the library export carry it like everything else.
