# Known limitations

What UnlistD does not do, or does not do well yet. [Back to the README](../README.md)

- Metadata comes from endpoints YouTube does not document and changes without
  notice. A page YouTube has reshaped shows an error until UnlistD is updated.
  Playback still works when detail calls fail.
- Nothing is written to YouTube: no likes, no commenting, no subscribing or
  playlist editing there, and UnlistD does not report what you watch to the
  account's history. Comments can be read. Local playlists and the saved queue cover
  watching order; YouTube playlists can be searched and played but not edited.
- Signing in, and with it the account import and playing as you past the
  sign-in check, exists on Windows only.
- SponsorBlock only works when the community has segments for that video. AI summaries need your own key for OpenAI, OpenRouter, Groq or another OpenAI-compatible endpoint.
- Casting works with Google Cast devices. DLNA TVs, AirPlay and Roku are not
  supported yet. The computer relays the video to the device, so it has to
  stay on while the device plays. A cast plays YouTube's H.264 when the
  video has it, which stops at 1080p, so a 4K TV usually gets 1080p.
- Quality is capped at 1080p by default (`DEFAULT_MAX_HEIGHT` in
  `src/stream.rs`). 1440p and 2160p are available when selected explicitly.
- Sync is a single snapshot file. Two devices writing at the same instant can
  lose the loser's newest record until the next sync; per-record merges make
  that window small and non-destructive.
- A build from before feed tabs, hidden channels and podcast follows leaves
  those out when it writes the sync file. Nothing is lost on the devices that
  have them, and each writes its own back at its next sync, but until then
  another device does not receive them. Update every device.
- Tombstones are kept forever; they are tiny.
- Titles in Korean, Chinese or Japanese show as boxes: the bundled Inter font
  has no glyphs for them, and no CJK font is embedded.
- Pinned to egui/eframe 0.32 because eframe 0.36 changed the `App` trait to
  `ui(&mut Ui)`; upgrading is a mechanical port of `update` → `ui`.
