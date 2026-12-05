---
title: Transcript, Chat, and Projects
type: feat
date: 2026-12-05
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# Transcript, Chat, and Projects

## Goal Capsule

While a video plays, users can open its transcript, copy any passage, ask follow-up questions, and save useful work. Projects let them work across several videos. The mini-player stays visible while they use the rest of the app. Ship one native UnlistD app using its existing model connections and SQLite database.

## Product Contract

### Requirements

**R1. Watch side panel.** Put **Transcript** and **Chat** in the Watch controls, next to the player. Either opens a single right-hand panel with a header, active tab, and close button. Switching tabs preserves the transcript position and chat draft. The panel resizes independently of playback and remains visible while the user scrolls Watch. At a narrow width, it overlays the right side without obscuring the entire player or trapping keyboard focus. Closing it returns focus to the opening control. Keep the existing summary action and move the inline chat into the panel.

**R2. Transcript.** Fetch YouTube captions on first open, using the same English-first fallback as the existing summary path. Show the selected caption language and actual captions, including auto-generated captions when that is the available track. Users can drag to select continuous text across captions and copy that selection with the platform shortcut. **Copy transcript** copies the full timestamped text, even when only part of it is visible. In the timestamp gutter, a click seeks the current video. The text itself stays selectable. Distinguish loading, genuinely unavailable captions, and a failed fetch with **Retry**. Transcript access works with AI disabled.

**R3. Chat.** Show which video or project the chat is using and the active model. Include a conversation picker, **New chat**, scrollable selectable messages, and a multiline composer at the bottom. Send with Enter, insert a newline with Shift+Enter, and keep the existing Cmd/Ctrl+Enter shortcut. Show incremental replies where the provider supports streaming, plus **Stop**, retry on failure, and **Copy** on replies. Keep the reader's scroll position when they scroll up. When AI is off or credentials are missing, keep old chats readable and link to AI settings. Keep an entered draft when a request fails or the user switches tabs.

**R4. Grounded answers and generated work.** Chat uses the current video's transcript by default. Users can send a highlighted transcript passage to the composer and ask for answers, outlines, scripts, or checklists. Answers can link to source timestamps. Generated drafts may go beyond the source when requested. The UI attributes only references that map to a source included in the request. Missing captions get a clear empty state. A project can use its other indexed videos when one source lacks captions.

**R5. Projects.** Provide a Projects entry in the app and **Add to project** from Watch. Users can create, rename, and delete local projects, add or remove videos, keep multiple conversations, and save or copy generated text. The project view lists source availability and its conversations and saved drafts. A project chat from Watch clearly shows the active project. Removing a video excludes it from future retrieval in that project. Historical replies retain their source labels. Deleting a project removes its local chats, saved drafts, and source links while preserving original videos and standalone chats.

**R6. Mini-player.** While the same video owns the mini-player, clicking or scrolling elsewhere, switching settings tabs, opening Chat or Transcript, and pausing leave the mini-player visible. Outside input can hide the hover controls. Closing the player, ending playback, explicitly changing the playback destination, or returning to the playing video's Watch page may remove or transfer the picture. Exactly one video surface owns playback during a transfer.

**R7. Deployment and data.** Bundle the feature with the current Rust desktop app. Store transcripts, projects, and history locally. Send the selected context and eligible history to the configured inference provider when the user submits a message. Preserve the current provider and custom-endpoint history boundary. Local MCP servers, external chat apps, Docker, hosted memory, a vector database, and graph visualization are outside the initial release.

### Acceptance examples

- With AI disabled, open Transcript on a captioned video, select a paragraph across two cues, and copy it. **Copy transcript** still copies the complete transcript. Clicking a timestamp seeks without closing the panel.
- Start a reply on video A, switch to video B, and return to A. B never displays A's reply, and A retains its conversation and draft. Canceling leaves partial text marked as stopped. Retrying the same prompt creates one new attempt under that prompt.
- Put two captioned videos in a project and ask for a comparison. Click a reference to the second video and land on its relevant timestamp. Remove that video and repeat the question. Its captions are excluded from the new request.
- Start playback, navigate away in Mini player mode, open Settings, and switch tabs while the video is playing and paused. The same picture remains visible and responds to its own controls.

## Planning Contract

### Technical decisions

- **KTD1. Extend the native UI and provider layer.** UnlistD already uses egui 0.32.3, bundled SQLite, and per-video chat with transcript context. Add Watch-side UI and a Projects route while reusing the existing provider, credential, model, and reasoning settings. Implement against the pinned egui API and preserve the existing Watch playback layout and resize behavior. Harness is a relevant egui UI reference, but its chat uses a separate daemon. AIChat is CLI-first. Rig is an embeddable Rust library worth revisiting if provider-independent tool orchestration becomes substantial. The current scope calls for no new chat runtime. [Harness](https://github.com/AleCyriaco/harness) · [AIChat](https://github.com/sigoden/aichat) · [Rig](https://github.com/0xPlaygrounds/rig)
- **KTD2. Use one caption source for display and retrieval.** Adapt the existing YouTube caption parser to preserve cue timestamps and text, with the existing timestamped text formatter as a compatibility path for summaries. Cache successful results by video and track locally. Fetch and parse off the UI thread, coalesce concurrent loads, and key completions by video, track, and request. Preserve a rendered text layout while the caption data and panel width are unchanged. Test long transcripts for cross-cue selection, clipboard fidelity, and UI responsiveness.
- **KTD3. Use SQLite FTS5 for project knowledge.** Store timestamped transcript chunks and a project-to-video relationship. Retrieve a small, ranked set of chunks scoped to project membership, favoring exact names and phrases and including video and time metadata. For single-video chat, keep the existing transcript-context behavior when it fits the context budget. For long videos use indexed chunks. Bound source text, conversation history, and output separately. Start with at most eight retrieved chunks and rank them using FTS5. Keep the built-in caption corpus searchable without a separate service. [SQLite FTS5](https://www.sqlite.org/fts5.html)
- **KTD4. Make chat requests recoverable.** Persist threads and turns separately from the Watch panel. Migrate each video's existing turns into a default conversation and preserve provider and endpoint identity. Track in-flight work by thread and request ID. Capture the model and scope when sending. Keep provider adapters responsible for their stream formats and fall back to a complete response where streaming is unavailable. Batch text updates before requesting UI repaint. Store completed turns and stopped partial replies with their status. Use opaque source IDs resolved by the app for citation links.
- **KTD5. Keep a path to semantic search.** Use a retrieval boundary that returns source IDs, time ranges, and excerpts. Test FTS5 on paraphrases and multi-video questions before adding embeddings. Supermemory is a possible opt-in project search provider if those tests show a meaningful gap. That follow-up would require explicit project enrollment and removal, with disclosure of which content is uploaded and a working local fallback. Keep chat history and current playback independent of any memory service. [Supermemory API and retrieval modes](https://supermemory.ai/changelog/supermemory-api-v5/)
- **KTD6. Reproduce mini-player loss before choosing a fix.** Selection of the playback surface already depends on playback, route, transition, and the configured destination. The mini-player is drawn as an egui area after the main page. Compare the selected destination, render layer, and playback snapshot before and after clicking away. If ownership persists while the visual disappears, correct stacking or clipping and preserve modal priority. If ownership changes, fix the route or transition state that changed it. The symptom alone does not establish the cause.

## Implementation Units

### U1. Keep the mini-player visible

**Covers** R6. Start with `src/app/away.rs`, `src/pip.rs`, and the root draw sequence in `src/app.rs`. Reproduce outside-click and Settings navigation with playing and paused video. Add a regression at the layer that failed, then repeat explicit close and return-to-Watch to confirm a single surface.

### U2. Add the Watch side panel and transcript

**Covers** R1–R2. Work from the Watch layout in `src/app.rs`, the caption code in `crates/youtube/src/captions.rs`, and local storage in `src/db.rs`. Share caption data with summaries and keep transcript state keyed by video. Check success, unavailable, retry, video-switch races, cross-cue copy, seeking, and narrow layout.

### U3. Move and upgrade video chat

**Covers** R3–R4 and the chat portion of R7. Reuse `src/summary.rs` and migrate existing `video_chats` data in `src/db.rs`. Update the Watch panel to own presentation while threads own their drafts and replies. Check migration on an existing database, old conversation visibility, custom endpoint isolation, cancellation, retry, long answers, and provider errors.

### U4. Add Projects and local retrieval

**Covers** R4–R5 and R7. Add project membership, conversations, saved drafts, and a shared caption index. Keep index creation and retrieval off the frame loop. Verify project isolation, re-indexing without duplicate chunks, adding a source twice, removal and deletion, retrieval with punctuation and non-English captions, and timestamp jumps across videos.

## Verification Contract

- Run `cargo test -p unlistd-youtube --locked` for caption fixtures. Use the repository's Windows CI job for app tests, including database migrations, retrieval, and playback destination tests.
- Exercise the desktop app on Windows with the light and dark themes at normal and narrow widths. Cover selection, clipboard, keyboard focus, chat scroll, cancellation, paused mini-player, and Settings navigation. Repeat the side-panel and clipboard smoke checks on macOS before shipping a macOS installer.
- Use a long transcript and a multi-video project while playing a high-bitrate video. Check that opening panels, indexing sources, and receiving streamed replies leave playback and input responsive. Compare frame behavior with the panel closed. Check packaged SQLite for FTS5 support.
- Test project retrieval with exact-name, paraphrase, multi-video, and unanswerable prompts. Inspect the selected excerpts and the validity of timestamp links separately from answer quality.

## Definition of Done

The transcript, chat, project, and mini-player acceptance examples pass. Existing transcripts, summaries, saved video chats, and provider preferences continue to work. The desktop installer runs the feature with its bundled dependencies and the configured model connection. Supermemory and semantic retrieval remain separate follow-up decisions informed by the project search tests.
