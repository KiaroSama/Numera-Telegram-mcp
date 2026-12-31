# Native API coverage

The native catalogue has 423 tools: 376 cloud tools and 47 secret-chat tools.
Before startup, the server checks that every advertised tool has a native dispatch
route. The Rust tests exercise requests, responses and failures. The route check
alone does not establish parity.

| Native domain | Catalogue tools |
| --- | --- |
| `advanced` | 96 |
| `documents and upload preparation` | 2 |
| `identity` | 157 |
| `local` | 25 |
| `messaging` | 88 |
| `visual` | 8 |
| [Secret chats](COMMANDS.md#secret-chat-tools) | 47 |

See [COMMANDS.md](COMMANDS.md) for exact tool names and the runtime schema for current
arguments/defaults. Telegram API layer 237 is pinned with grammers 0.12.0. Where grammers lacks a high-level helper, the native adapters validate raw
requests against the TL schema. The pinned grammers sender
requests missed updates on the existing account pool after a home-DC disconnect.
If a non-retryable channel or decoding error stops the update stream, ordinary RPCs
can still use the connection. Updates resume on the next connection. Session and
transport failures still retire the pool. Fixed warning messages distinguish retries,
connection retirement, and decode or non-auth RPC errors. They omit RPC codes,
RPC names and message text.
`transcribe_audio` uses an allowed local file and returns Whisper segment times in
seconds. It has no hosted-engine or Telegram fallback.

## General topic

Telegram uses topic ID `1` to scope General, but General has no ordinary message to use as a send root. `send_message`, `reply_to_message`, `send_gif` and forwards use the ordinary chat route; a reply still names the message it replies to. Typing and mark-read operations keep the explicit topic scope.

`get_messages`, `get_history`, `list_messages` and `search_messages` verify the forum, filter General locally and count only matching messages toward page offsets. `scan_limit_reached` means the scan could not finish; it does not prove that no further General messages exist. See the [Telegram forum reference](https://core.telegram.org/api/forum), [reader regressions](../tests/rust_messaging_branches/general_and_layer234.rs), and [send regressions](../tests/rust_messaging_branches/send.rs).

## Verification boundaries

- Protocol tests verify TL flags, integer widths, vector/bytes encoding, schema drift
  and refusal of malformed values.
- Domain tests use a mockable Telegram backend to verify real RPC method/argument
  construction, permission-sensitive branches, paging limits and explicit partial
  or unknown outcomes.
- Storage and approval tests exercise account isolation, valid UTF-8, atomic state
  updates, path containment, single-use owner grants and untrusted content handling.
- Media, visual and export tests distinguish actual bytes/rendered frames from
  structured metadata, and report platform/runtime restrictions explicitly.
- Native build, renderer and launcher CI jobs provide operating-system-specific proof.

The historical baseline is 6,117 collected Python cases across 302 suites plus four PowerShell
suites. Exact native test-count equality was explicitly waived. The native test inventory
is independently recorded so silent deletion remains detectable. Combined application-core
source-line coverage must reach 85%, with the full all-production metric published
separately and each scope decision recorded in `.github/coverage-scope.json`. Test counts and category labels do not substitute for
reviewing the assertions or for authorized live Telegram checks.

## Secret chats

[Numera Grammers Secret Chat](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) (`numera-grammers-secret-chat` v1.2.0) handles
native MTProto 2.0 secret chats over the existing account connection. The server
commits incoming encrypted updates to durable storage before acknowledging them.
On first open, it creates a read-only backup of a supported legacy secret-chat store
and migrates it after verifying authorization identity and before normal update
consumption. See the [migration notes](MIGRATION.md#secret-chat-store-migration)
and the [47 secret-chat tools](COMMANDS.md#secret-chat-tools). The connected
backend automatically attempts the incoming handshake on `ChatRequested`.
`accept_secret_chat` is the owner-gated MCP tool for accepting a known pending
incoming chat by ID. Both routes use the same handshake and confirm readiness
before reporting success.
`export_secret_chat` requires `peer_user` when exporting a deleted or forgotten secret chat whose active peer record is no longer present, and verifies it against active chats when supplied.

`import_chat_history`: not built — export-only by design (decision recorded in `DIR-10`; Telegram Desktop exports are produced via `export_chat_history` and `export_secret_chat`).

## Restricted capabilities

Native window capture requires Windows. Optional TGS rendering requires a reviewed
rlottie shared library. Native export output is not necessarily byte-identical to
Telegram Desktop, Qt or mozjpeg output. See the [migration notes](MIGRATION.md) for
lifecycle and export limits.

Chat and forum-topic allowlists check source and destination and refuse operations
that cannot enforce the restricted scope. A newer Telegram layer does not make all
upstream Python behavior available.

Live Telegram sign-in, Premium-only features, administrator permissions, proxy routing
and server-side acceptance need real authorized credentials/inputs. Offline CI does not
claim those checks ran.

## Upstream sync

### Release notes (2026-12-31, v3.21.0)

- Upgrade `numera-grammers-secret-chat` and companion `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v1.2.0`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v1.2.0) (`ee045d755283761e8cb29455276da901c1bf241b`) with `features = ["auto-thumbs"]` (`FfmpegThumbnailProvider`), settled concurrent batch send/save, v2 `"b64:"` + legacy hex checkpoint decoding, peer read/typing status, ingress diagnostics, `retire_paused_secret_chat_ingress`, and rate-limited `compact_applied_batches()`.
- Fix deep-debug core runtime, security, media, export, and Safeguard bugs: Windows reparse-point checks (`is_reparse_or_symlink`), `upload_file` streaming cap, community/folder/blocklist access-filter gaps, Windows `JobObject` frame-timeout containment, bounded `ffmpeg`/`ffprobe` invocations with `-protocol_whitelist file,pipe -max_alloc 67108864`, date-filtered `list_messages` paging, nested `pageBlock*` media handling, Stars receipt preservation on post-payment download errors, and bare-filename `create_dir_all` guards in `crates/ci`.
- Add `show_chat_status`, `send_like_human`, `resolve_join_requests`, `get_dialogs_snapshot`, and `retire_paused_secret_chat_ingress` (423 total: 376 cloud + 47 secret-chat), paginated `get_blocked_users`, hidden Unicode tag-run reporting, size-rotated `deletion_audit.jsonl`, and `login --bot`.
- Adapt four workflow skills from `chigwell/telegram-mcp` (`6 -> 10`): `summarize-latest-unread`, `draft-replies-without-sending`, `triage-and-action-items`, and `search-chat-and-summarize-context` (43 files portable ZIP / 23 files Antigravity ZIP).
- Add side-by-side `grammers` (`0.12.0 | layer 237`) and `secret-chat` (`v1.2.0`) README badges and extend `crates/ci` `sync-version` to check/update `grammers`, `secret-chat`, and tool-count badges automatically in CI.

### Release notes (2026-12-30, v3.20.0)

- Execute the full audited improvement plan (`plans/019`–`068`): extract `crates/ci`, remove legacy `resources/migration-baseline.json`, add `deny.toml` (`cargo-deny`) and Miri/live-Docker-TLS CI jobs, break module cycles, and eliminate clippy `allow` waivers.
- Add lock-free state cache, rolling-hash taint memory, overflow-safe ICC scaling, SIMD watermark mask, and chunked ordered multi-part download/upload pipelines with `metrics` counters (`health --json` and `/health`).
- Deliver secret/cloud parity (`DIR-02` unified `chat_id`/`secret_chat_id`, `DIR-03` cloud audio metadata & cover art, `DIR-04` cloud `<tg-emoji>` HTML, `DIR-08` mixed encrypted + `ExternalDocument` batch saves) and operational MCP features (`DIR-05` terminal `safeguard` CLI, `DIR-06` throttled `notifications/progress`, `DIR-07` 6 embedded skill `prompts`, `DIR-09` read-only `doctor` CLI, `DIR-11` atomic metrics; `DIR-10` export-only documented).
- Create `docs/architecture.md`, sync all 418 tools in `docs/COMMANDS.md` with an automated parity test, reconcile core docs/ADRs/constitution/skills/README badges, and sync all 18 version manifests to `3.20.0`.

### Release notes (2026-12-30, v3.15.2)

- Upgrade `numera-grammers-secret-chat` v1.0.3 and companion `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v1.0.3`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v1.0.3) (`225bf8566cd36388343ef087ac6898e06dd1fad9`), adopting shared `TransferLimiters` activity tracking with a `60s` `WorkKind::File` `stall_window` (`V103-01`) and pure-Rust bounded audio metadata sniffing (`V103-02`). `tracing-core 0.1.36` remains locked so `once_cell/std` stays active on Windows MSVC.
- Add a `MediaKind::Audio` preparation branch in `src/secret/runtime/media_prep.rs` (shared by `send_secret_media` and `send_secret_batch`) that fills omitted or zero `duration`, `title`, `performer`, and embedded cover-art JPEG thumbnails (`<= 320px`, `<= 20,000 B`) via `sniff_audio_metadata_reader` with bounded `ffprobe`/`ffmpeg` fallback, while preserving all caller-supplied values (`MCP-v3152-01`).
- Clarify `get_file_roots_status` `rule` text so callers know existing absolute non-protected file paths outside configured roots trigger a Safeguard owner-approval prompt (once or always).
- Sync `integrations/gemini/numera-telegram-mcp/gemini-extension.json` (`2.0.0` -> `3.15.2`) and all plugin/package manifests to `3.15.2`.

### Release notes (2026-12-29, v3.15.1)

- Upgrade `numera-grammers-secret-chat` v1.0.2 and companion `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v1.0.2`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v1.0.2) (`829b9b47eaaa39d3da6816ee392b9d7f1f1b1858`), fixing multi-part `TransferScope` propagation (`V102-01`) and `DurableIngress` `WARN` rate limiting (`V102-02`), while enabling pipelined read-ahead upload encryption and batched download writes. `tracing-core 0.1.36` remains locked so `once_cell/std` stays active on Windows MSVC.
- Allow `.webm` and `.tgs` stickers directly in `send_sticker` (`MCP-v3151-02`).
- Run `transcribe_secret_voice` from decrypted memory inside `state.root()`'s auto-deleted scratch directory so empty `file_roots` works cleanly (`MCP-v3151-03`).
- Sync `README.md` tool badge (`418 native`) and all plugin manifests to `3.15.1` (`MCP-v3151-04`).
- Unify `ToolTimeoutTier` across the HTTP owner and stdio bridge and raise `DEFAULT_TRANSFER_TIMEOUT_SECONDS` from `180s` to `300s`.
- Update `flate2` to `1.2.0` and switch `Dockerfile` directly to official `rust:1.101.0-bookworm`.

### Release notes (2026-12-28, v3.15.0)

- Upgrade `numera-grammers-secret-chat` v1.0.1 and companion `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v1.0.1`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v1.0.1) (`2427fc87487b07b881b466b9e48051c46d7d9d68`), keeping `tracing-core 0.1.36` so `once_cell/std` stays active on Windows MSVC.
- Surface `numera_grammers_secret_chat=warn` in `src/logging.rs` without logging secrets, keys, paths, or payloads (`V101-01`).
- Strip container metadata (`-map_metadata -1`) on voice-note and video-note transcodes, losslessly remux Ogg Opus inputs carrying music tags (`OpusTags`), omit `documentAttributeFilename` on voice and video notes, populate integer `duration >= 1` and `w`/`h` on video notes, and attach 63-byte 5-bit waveforms on both secret and normal chats (`V101-02`, `MCP-v3141-03`).
- Add opt-in `strip_watermark` (default `false`) on `download_media` and `save_secret_media` using a bounded circular black mask via FFmpeg to clear baked outer-corner watermark pixels without cropping the video center (`V101-03`).
- Split `src/secret/runtime/calls.rs` into `calls/send.rs` and `calls/inspect.rs`, forward `entities` (including `custom_emoji`) and `parse_mode` cleanly in `send_secret_batch` (`V101-04`), add `parse_mode`, `caption_entities`, and `file_name` (with `dropped_formatting` reporting) to `send_secret_media` and `send_timed_secret_media` (`MCP-v3141-01`), and add `inspect_secret_media` plus local-only Whisper `transcribe_secret_voice` (`MCP-v3141-02`).
- Replace sequential JSON-boxed file transfers in `src/backend/files.rs` with typed concurrent 512 KiB MTProto `upload.saveFilePart`, `upload.saveBigFilePart`, and `upload.getFile` workers (`TELEGRAM_UPLOAD_WORKERS`, `TELEGRAM_DOWNLOAD_WORKERS`, default 8, clamped 1..=16) with `FILE_MIGRATE_X` migration, CDN fallback, `FLOOD_WAIT` retry, skipped MD5 for `inputFileBig`, and bounded in-order chunk reassembly.

### Release notes (2026-12-27, v3.14.1)

- Allocate temporary media/thumbnail files in writable roots (`hint_dir`, first configured file root, then system temp) with closed `TempPath` handles before `ffmpeg` runs, cap video-note transcode length at `59.5s` so AAC framing stays within Telegram's 60-second limit, and strip sensitive env vars in `run_bounded_ffmpeg`.

### Release notes (2026-12-27, v3.14.0)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v1.0.0`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v1.0.0) (`6132d8f60ea621a9b2b364a41b3711c4c104ed75`), adding part-0-guarded concurrent multi-part uploads, scaled `WorkKind::File` timeouts, in-place decryption, `grouped_id`, zero-upload geo/venue/contact senders, and pure-Rust Ogg Opus voice metadata extraction.
- Preserve sanitized original incoming filenames in `media_filename` (disambiguating only on directory collisions), disambiguate `external_document_filename` using `document.id`, preserve `access_hash` across static/animated/video stickers, and allow local saving/auto-saving of timed incoming media (`ttl > 0`) while keeping TTL/privacy flags truthful.
- Add `src/secret/runtime/media_prep.rs` (Android-safe JPEG thumbnails: `<= 100x100` / `<= 6000 B` for photos, `<= 320x320` / `<= 20000 B` for video/GIF/document; bounded `ffmpeg` frame extraction and Ogg Opus transcoding for `VoiceNote`), surface `duration`, `waveform`, `voice`, `grouped_id`, and `seq_no` on `read_secret_messages`, and enforce strict ascending `seq_no` order.
- Add `src/secret/runtime/batch.rs` and register `send_location`, `send_secret_location`, `send_secret_venue`, `send_secret_contact`, and `send_secret_batch` (`411 -> 416` tools); distinguish/hide closed `protocol_tombstone_retained` chats as `"state": "closed"` behind `include_closed` in `list_secret_chats`.
- Fix whitespace/bidi-only `pageBlockParagraph` `"[empty]"` fallbacks in `rich_quote.rs` and `sanitize.rs`, and update safe dependency `async-trait` to `0.1.95`.

### Release notes (2026-12-26, v3.12.0)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v0.9.10`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.10) (`984e943f3b00b0c8d2965b47044df41dfe010635`): native `DecryptedMessageMedia::Photo` with automatic PNG/JPEG/WebP dimension sniffing, `Animation` `duration` support, TDLib-aligned attribute lists, `Error::Capacity` for size-limit refusals, and `ExternalDocument` send/receive/save helpers.
- Add `src/secret/history/external.rs` and `src/secret/runtime/external.rs`: preserve full-precision `access_hash`, dimensions (`w`, `h`), and attribute summaries on `ExternalDocument` rows; separate `can_be_saved` (`ttl == 0`) from `has_encrypted_file`/`can_download` so non-expiring stickers and geo points remain visible in `read_secret_messages` while timed rows stay excluded; persist `StoredSecretMedia::ExternalDocument` for `receive_secret_media`, `save_secret_media`, and `forward_secret_media`; add `send_secret_external_document` (`410 -> 411` tools); record exact outgoing media `type` via `guess_mime` + `resolve_kind`; and map `Error::Capacity` to a clear `max_bytes` message (never `paused`).
- Rate-limit repeated non-fatal `"Secret-chat ingress replay deferred"` warnings per `(account, reason)` with a 5-minute cooldown in `src/backend/updates/deferral_log.rs`, downgrading repeats to `debug` and clearing state on recovery.
- Fix Telegram `richMessage` capture and sanitization gaps verified across six live posts: preserve inter-span whitespace in `textPlain` and empty `messageEntityPre.language` in `src/sanitize.rs`; extract `textAutoUrl` and `pageBlockButtonRow` URLs, skip blank `quote_sources`, expose `rtl`/`buttons`/`title_text`/`caption_text` and GFM header separators in `src/tools/messaging/rich_quote.rs`; surface styled `pageBlockButtonRow` buttons and custom emoji icon resolution in `inspect_buttons`/`list_inline_buttons`; fix `download_rich_media` default first-media-block selection and `max_bytes` error copy; attach `rich_media` in `get_media_info` and match `rich_message` photos/links in `matches_media`; and render `pageBlockButtonRow` as safe static HTML in `src/export/rich.rs`.

### Release notes (2026-12-26, v3.11.0)

- Fix the two-stage `receive_secret_media` inline base64 (`max_bytes`) bug: check `object.get("content").is_some_and(Value::is_array)` before removing `"content"` in `src/server/results.rs::build_call_tool_result` (keeping `ContentBlock` array handling and error behavior intact while leaving non-array `"content"` untouched in text JSON and `structured_content`), and preserve `"content"` without truncation in `src/sanitize.rs::sanitize_with_body_limit` only when sibling `"encoding"` is `"base64"` (case-insensitive) and `"content"` passes strict RFC 4648 Section 4 validation (`is_valid_standard_base64`). `"content"` stays excluded from `TRUSTED_METADATA_KEYS`, and `guard.redact_tool_result` runs before and after projection.
- Add unit tests covering string `"content"` preservation, valid and invalid `ContentBlock` arrays, end-to-end 16 KB+ inline base64 round-trip fidelity, untrusted/invalid `"content"` truncation, and RFC 4648 padding checks.
- Speed up `src/safeguard/sealed.rs` (`Seals::redact_text` skips regex passes and per-char scans when no seal material/codes/legacy header apply; `redact_object` pre-allocates its output map and avoids cloning uncollided keys) and `src/safeguard/taint.rs` (single-pass `normalized_chars` replacing four intermediate allocations in `windows`).

### Release notes (2026-12-25, v3.10.16)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers-{client,mtsender,session}` crates to [`Numera Grammers Secret Chat v0.9.9`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.9) (`9bde24927cae7befd9609d8a3c3b689ccc914232`): picks up 27 Layer 151+ incoming TL compatibility constructors (`schema/end-to-end.tl`, 90 -> 117, `MAX_LAYER = 144` unchanged), non-secret `WireDiagnostic` logging, `PauseReason::Protocol` for `mark_nonresumable`, `StickerMasked`/`VideoModern` caption guards, and 2.86x faster wire validation.
- Map the new Layer 151+ `DocumentAttribute::{StickerMasked, VideoModern, CustomEmoji}` variants in `document_kind` and `attr_sticker_alt`, and serialize `MentionName`, `MentionName64`, `Phone`, `Cashtag`, `BankCard`, `BlockquoteCollapsible`, and `FormattedDate` in `src/secret/history/format.rs`.
- Upgrade `rpassword` from `7.5.5` to `8.0.0` (verified `prompt_password` signature unchanged; both callers checked).
- Speed up `src/text_fidelity.rs` (stack buffer for RGI tag sequence validation and direct range checks replacing Indic regex evaluation), `src/safeguard/taint.rs` (single-pass byte pre-filter skipping unused regexes and `&'static str` kinds), and `src/secret/history/format.rs` (pre-allocated `serialize_entities` output).
- Switch live coverage badge JSON in `src/bin/ci/coverage.rs` to semantic `brightgreen` (`> 85%`) / `red` (`<= 85%`).
- Add `.github/workflows/workflow-lint.yml` (`actionlint` + `zizmor`), `.github/zizmor.yml` (documented `self-repository` suppression for `actionlint 1.7.12` compatibility), fix `SC2034` in `.github/workflows/docker-build.yml`, and bump `taiki-e/install-action` to `v2.91.6`.
- Refresh active doc references (`rmcp 3.17.0` in `docs/MIGRATION.md`, `3.10.16` across all 16 plugin manifests and docs).

### Release notes (2026-12-24, v3.10.15)

- Fix 64-bit secret-chat `message_id` / `reply_to_message_id` precision loss (`resources/tool-catalogue.json`, `src/tools/secret/{custody,actions}.rs`, `src/secret/history.rs`, `src/secret/runtime/calls.rs`): accept either JSON integer or decimal string in `receive_secret_media`, `save_secret_media`, `forward_secret_media`, `delete_secret_message`, `mark_secret_read`, `send_secret_message`, `send_secret_media`, and `send_secret_screenshot_notification`; retain numeric IDs for compatibility while emitting exact decimal `message_id_str` / `reply_to_message_id_str` fields in `read_secret_messages`, `search_secret_messages`, `list_secret_deliveries`, `receive_secret_media`, `save_secret_media`, and send responses.
- Split `src/secret/history/format.rs` (registered in `.github/coverage-scope.json`) to map `ExternalDocument` (GIFs/stickers with `can_be_saved: false` and `storage: "cloud_external"`), `GeoPoint`, `Venue`, `Contact`, and `WebPage` cleanly instead of collapsing them to `"[empty]"`; persist and expose `entities` (with decimal string `document_id`/`custom_emoji_id`) and `reply_to_message_id` in `record_message` and `delivery_snapshot`.
- Support sending `MessageEntity::CustomEmoji` via `<tg-emoji emoji-id="...">...</tg-emoji>` in HTML mode and explicit `entities` arrays on both `send_secret_message` and `send_timed_secret_message`, preserving exact UTF-16 offsets/lengths and reporting `negotiated_layer`, `dropped_entities`, and `entities_warning` when a peer runs below layer 144.
- Derive real file extensions (`.jpg`, `.mp4`, `.ogg`, `.webp`, `.png`, `.gif`, `.webm`, `.pdf`, `.tgs`, etc., fallback `.bin`) from filename metadata, MIME type, media variant, and magic bytes on auto-saved and downloaded secret media while keeping `delete_saved_files`, dedup, and `export_secret_chat` compatible with both real extensions and legacy `.bin` files.
- Log bounded non-secret `Event::ChatClosed` (`chat_id`, `reason`, `history_deleted`) and `Event::DecryptFailed` (`chat_id`, `reason`) warnings in `mcp.log`, and include the underlying `SecretError` variant/message in `send()` failure errors.
- Resolve username-less communities via `communities.getJoinedCommunities` across `set_community_photo` and all community tools (`src/tools/identity/communities.rs`, `src/tools/identity.rs`, `src/server/recipient.rs`, `src/server/access.rs`), accepting bare (`1097803126720`), `-100`-prefixed (`-1001097803126720`), and marked `row_identity` (`-2097803126720`) IDs.

### Release notes (2026-12-24, v3.10.14)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.8`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.8) (`6bd2fc04625452d72446e839bd56c0c5a090c8fb`): retains live `UpdateNewEncryptedMessage` updates inside stale-`seq` `Updates` containers while leaving `seq`/`date` unchanged, emits positive `qts <= entry.pts` encrypted updates tagged with the held monotonic `MessageBox::Secondary { qts: entry.pts }` frontier (negative `qts` still fails closed), adds integer-only cold diagnostics for unmaterialized live encrypted updates, and refreshes `vendor/grammers/local-patches.json`.
- Speed up startup and hot paths (`src/server/catalogue.rs`, `src/state/storage.rs`, `src/session/custody.rs`, `src/session/custody/authorization.rs`, `src/safeguard/{folders,sealed}.rs`, `src/backend/files.rs`, `src/bin/ci/privacy.rs`): parse and cache the validated, sorted tool catalogue once; load custody, authorization, folder-grant, and sealed stores without intermediate `serde_json::Value` DOM trees (skipping peer-cache deserialization during authorization checks); reuse one upload chunk buffer across multi-part uploads; and compile CI privacy path regexes once.
- Update stale active references in `README.md`, `docs/api-coverage.md`, and `docs/MIGRATION.md`, remove the leftover `NOTICE` mention from `README.md`, and add an automated doc-version sync regression test in `tests/unit/operator_plugin.rs`.

### Release notes (2026-12-24, v3.10.13)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.7`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.7) (`626fd452ed2a0ad55c9c683b3c13b0bb7edfe0ef`): fixes the `qts == 0` trap dropping incoming `UpdateNewEncryptedMessage` updates (including existing persisted zero-qts checkpoints), promotes expired common/secondary gaps during active channel diffs, preserves `Key::Secondary` across advancing `Difference::TooLong`, unwraps `UpdatesLike::Captured` in channel-only live bypass with FIFO single-item volatile draining and durable preemption, adds cold zero-secret `warn` diagnostics, and keeps Windows 1 MB release stacks safe.
- Remove `NOTICE` from the repository, release archives, operator plugin packages, CI evidence checks, tests, and documentation (keeping `LICENSE`).
- Speed up session persistence and startup (`src/session.rs`, `src/session/wire.rs`, `src/state/storage.rs`) by serializing borrowed `SnapshotRef` directly without cloning all cached peers or building intermediate `serde_json::Value` trees, updating `updates_state` and touched peers in place with rollback on error, and caching `self_peer_id` for `O(1)` lookup; avoid redundant `serde_json::to_value` in `src/safeguard/{folders,sealed}.rs`; and add pure Unicode block fast-paths in `src/text_fidelity.rs`.
- Polish `CONTRIBUTING.md`, `docs/MIGRATION.md`, and release documentation wording with `humanizer`.

### Release notes (2026-12-23, v3.10.12)

- Exclude the private `.state/secret-chats/key-pictures/` cache directory from deferred-custody owner enumeration in `src/session/custody.rs::check_custody_identity` so generating a key picture never blocks subsequent account connections.

### Release notes (2026-12-23, v3.10.11)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.6`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.6) (`f67a1b317b14829624b9500510569efdc4ef8eb0`), preempting `getChannelDifference` for queued live updates, bypassing disk staging and `IngressBatch` retention for channel-only `Live` updates, retiring late rows for unresumable closed tombstones, and upgrading the `>= 1 MB` ledger-shape diagnostic log from `info` to `warn`.
- Store `secret_chat_status` `key_picture` PNGs under `<TELEGRAM_STATE_DIR>/secret-chats/key-pictures/` instead of `state.default_downloads()`, with automatic cleanup on stale-fingerprint replacement, `rekey_secret_chat`, `close_secret_chat`, `delete_secret_chat`, `delete_secret_chat_both_sides`, and `forget_secret_chat`.
- Update safe compatible Cargo dependencies (`libc`, `rmcp`, `tokio`, `zip`) and remove the static `&color=` override on README Badge #1 (`CI`).

### Release notes (2026-12-23, v3.10.10)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.5`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.5) (`220cdc61cb3e976b88d69c29e44dfdc975b0ffa4`), eliminating durable ingress bloat, idle commits, and clock-skew faults.
- Skip no-op `PersistentSession` disk rewrites in `cache_peer`, `cache_peers`, `set_home_dc_id`, and `set_dc_option`, avoiding multi-megabyte session re-serialization on unchanged reads.
- Restore offline ghost presence only after successful network operations (3s timeout) and persist matched peers in the numeric `iter_dialogs()` fallback.
- Bound `messages.getCustomEmojiDocuments` to 8s and cache resolved button icon metadata per `token_scope`, falling back to `resolved: false` on error/timeout.
- Bind `press_token` to reconnect-stable `token_scope` (label + authorization revision), extend TTL to 1800s with a 3600s expired grace window, and keep live payload and single-use replay checks intact.

### Release notes (2026-12-22, v3.10.9)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.4`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.4) (`a7d3f286176771426a66dd70052fc0e57468a601`), which sweeps and prunes completed non-secret cloud batches in a single encrypted commit during drain to compact durable ingress stores.

### Release notes (2026-12-22, v3.10.8)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.3`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.3) (`589ef318ae25d45e4402139d0ea5781e61518074`), which immediately persists `begin_durable_difference(None)` via `IngressReceiptKind::Machine` on restored non-zero durable checkpoints so `updates.getDifference` runs on startup instead of waiting up to `NO_UPDATES_TIMEOUT` (15 minutes).
- Add `receiver_catch_up` in `src/backend/config.rs` and pass `UpdatesConfiguration { catch_up: true }` in `src/backend/updates.rs::run_with_secret` whenever a secret-chat runtime is active, while keeping `TELEGRAM_CATCH_UP_ON_CONNECT` (default `false`) governing channel cursor preservation in `secret_isolation::prepare_isolated`.

### Release notes (2026-12-21, v3.10.7)

- Repair durable ingress checkpoints with `pts == 0 && qts > 0` in `src/secret/runtime/checkpoint.rs` and normalize the same shape in `secret_baseline_state` (`src/secret/runtime.rs`), seeding primary `pts` from `session.updates_state().pts.max(1)` and ensuring `date >= 1` while keeping `state.chats`, pending `batches`, staged `inputs`, and `receipt_frontier` untouched (and stripping stale channels unless `TELEGRAM_CATCH_UP_ON_CONNECT=true`). Stops account-wide `updates.getDifference` from sending `pts: 0`, which Telegram rejects with `PERSISTENT_TIMESTAMP_EMPTY`.

### Release notes (2026-12-21, v3.10.6)

- Allow `src/secret/runtime/checkpoint.rs` to clear stuck cloud-only staged `batches`/`inputs` on unpaused zero-cursor (`pts == 0 && qts == 0`) checkpoints even when `state.chats` is non-empty, leaving `state.chats` untouched and continuing to fail closed on any secret-chat update or decode failure.

### Release notes (2026-12-21, v3.10.5)

- Allow `src/secret/runtime/checkpoint.rs` to clear stuck cloud-only staged `batches`/`inputs` when repairing an unpaused zero-cursor (`pts == 0 && qts == 0`) checkpoint with `state.chats.is_empty()`, failing closed whenever any secret-chat update is present or any record fails to decode, so `updates.getState` can bootstrap live counters cleanly.

### Release notes (2026-12-21, v3.10.4)

- Repair pre-existing secret-chat durable ingress checkpoints (`src/secret/runtime/checkpoint.rs`) before `DurableIngress::new`: reset zero-cursor non-empty checkpoints (`pts == 0 && qts == 0`) to pristine empty so `updates.getState` runs cleanly, and strip stale `channels` when `TELEGRAM_CATCH_UP_ON_CONNECT` is disabled while preserving `pts`, `qts`, `date`, `seq`, and `receipt_frontier` (never mutating paused or non-empty ledgers).

### Upstream sync (2026-12-21, v3.10.3)

- Upgrade `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.2`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.2) (`e024bb871641b164df8440cc1b23e8f93e0150b7`), dropping stale/inaccessible per-channel `getChannelDifference` cursors (`PERSISTENT_TIMESTAMP_EMPTY`, `PERSISTENT_TIMESTAMP_INVALID`, `CHANNEL_INVALID`, `CHANNEL_PUBLIC_GROUP_NA`) instead of aborting the account update stream while keeping account-wide `updates.getDifference` fail-closed.
- Disable automatic per-channel catch-up on connect by default (`TELEGRAM_CATCH_UP_ON_CONNECT` defaults to `false`), stripping saved `channels` from fresh secret-chat baselines while preserving `pts`, `qts`, `date`, and `seq` so secret-chat `DurableIngress` catch-up remains active.

### Release notes (2026-12-20, v3.10.2)

- Retry transient non-5xx update-stream RPC errors (`TIMEOUT`, `RPC_CALL_FAIL`, bounded `FLOOD_PREMIUM_WAIT <= 86_400`) in `src/backend/updates.rs` and classify non-retryable update-stream RPC stops with static allowlisted `operation = "update_stream_rpc_*"` labels.

### Upstream sync (2026-12-20, v3.10.1)

- Bump `numera-grammers-secret-chat` and co-workspace `grammers` crates to [`Numera Grammers Secret Chat v0.9.1`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.1) (`3891d31fffec5863ee82d045687c322a4633eeef`).
- Preserves monotonic `qts` in `MessageBoxes::apply_difference_type` for any non-negative `state.qts` during `updates.getDifference`, fails closed on negative state counters in `updates.difference` and `updates.differenceSlice`, and adds non-secret numeric sequence counter logs for monotonic preservation and `sequence_qts` / `sequence_pts` rejection.

### Upstream sync (2026-12-20, v3.10.0)

- Migrate secret-chat backend dependency and vendored `grammers` crates to [`Numera Grammers Secret Chat v0.9.0`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.0) (`1ae14382cdd5e062f0727d0cd78963b0542839cd`, package `numera-grammers-secret-chat`).
- Add four new native secret-chat MCP tools (`rekey_secret_chat`, `retry_pending_secret_messages`, `send_secret_screenshot_notification`, `set_secret_accepting_requests`) bringing total native tools to `410` (`371` cloud + `39` secret-chat), and expose `suspended` in `secret_chat_status` and pause status responses.

### Upstream sync (2026-12-17, v3.9.3)

- Advance [Lonami/grammers `24326e69044e`](https://codeberg.org/Lonami/grammers/commit/24326e69044e08bd66e6eb3175f65903be6d1a10) to Layer 237 and [Grammers Secret Chat v0.8.3](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.8.3) to allow initial `GetState` on pristine zero checkpoints (`date == 0`), avoid `channelDifferenceTooLong` panics, and log `DurableIngress` refusal stages.
- Adopt `chigwell/telegram-mcp` `#629`, `#631`, `#632`, `#633`, `#634`, `#635`, `#636`, and `#641`: `page`/`page_size >= 1`, `TELEGRAM_ALLOWED_FOLDERS` live refresh + `TELEGRAM_BLOCKED_CHAT_IDS`, filtered `export_contacts`, `send_scheduled_messages_now`, `edit_message_media` `force_document`, `list_stories`/`get_stories_feed`, `set_chat_username`, `get_post_comments`, and `set_discussion_group` unlinking, plus extended recurring schedules and 1-on-1 send-when-online (`0x7FFFFFFE`).

### Upstream sync (2026-12-16, v3.8.0)

- Keep [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) on Layer 234 and advance [Grammers Secret Chat v0.8.2 `1423c09dc062`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/1423c09dc062a3856a38984cf2dc7fe2132b3569) to recover cloud `pts` on monotonic `updates.differenceTooLong` while preserving the secret-chat `qts` frontier.
- Added profile saved music detection and download (`get_user_saved_music`, `download_user_saved_music`), paid Stars message requirement inspection and `allow_paid_stars` sends (`get_paid_message_requirement`), and Stars paid media inspection, purchase, and download (`inspect_paid_media`, `buy_paid_media`, `download_media`).

### Upstream sync (2026-12-14, v3.7.1)

- Keep [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) on Layer 234 and [Grammers Secret Chat v0.8.1 `c799051bbd40`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/c799051bbd40ab1e34c660cc580de5ad9733ca61). Upstream `Lonami/grammers` moved to `24326e69044e` (Layer 237), which awaits coordinated `Grammers-Secret-Chat` alignment.
- Checked `chigwell/telegram-mcp` through [v3.5.22 `d12cf230e9fa`](https://github.com/chigwell/telegram-mcp/releases/tag/v3.5.22): [#626](https://github.com/chigwell/telegram-mcp/pull/626) and [#627](https://github.com/chigwell/telegram-mcp/pull/627) are Python-only refactors already unified in native Rust (`floodgate` and `access` policy); [#625](https://github.com/chigwell/telegram-mcp/pull/625) and open [#628](https://github.com/chigwell/telegram-mcp/pull/628) are deferred outside this health-probe patch.

### Upstream sync (2026-12-13, v3.7.0)

- Keep [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) on Layer 234 and [Grammers Secret Chat v0.8.1 `c799051bbd40`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/c799051bbd40ab1e34c660cc580de5ad9733ca61). Both revisions were unchanged.
- The native adapters implement the 14 selected units (U01 through U14) from chigwell through [v3.5.18 `af3bb4ade921`](https://github.com/chigwell/telegram-mcp/commit/af3bb4ade921c5a89c3887ce72981054af79e8fd). They cover exposure and read-status controls, public links, message lookup and formatting, chat snapshots, communities, public-post quotas, transcription errors, rate limits and bulk writes. [#623](https://github.com/chigwell/telegram-mcp/pull/623) keeps deferred errors out of successful batch reads. [#624](https://github.com/chigwell/telegram-mcp/pull/624) adds `report_spam` for eligible chats, separate from reporting a false positive.
- [#615](https://github.com/chigwell/telegram-mcp/pull/615) concerns a webhook route with no native counterpart. The later [v3.5.19 `227af9d66c24`](https://github.com/chigwell/telegram-mcp/releases/tag/v3.5.19) adds the account's own reactions to engagement results ([#625](https://github.com/chigwell/telegram-mcp/pull/625)), outside this comparison. [v3.5.20 `47d4491bcc20`](https://github.com/chigwell/telegram-mcp/commit/47d4491bcc20b65b20708db7ac67a20710ca6514) adds caption removal and scheduled forwarding ([#617](https://github.com/chigwell/telegram-mcp/pull/617)). The native adapter already maps `drop_captions` and `when` to those Telegram fields.

### Upstream sync (2026-12-05, v3.6.2)

- Retain [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) for `grammers-mtproto` and `grammers-tl-types`. The upstream head and the pinned Telegram Layer 234 are unchanged.
- Retain [Grammers Secret Chat v0.8.1](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.8.1). Its latest release and main still match [`c799051bbd40`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/c799051bbd40ab1e34c660cc580de5ad9733ca61), which also pins the Grammers client, sender and session crates.
- Reviewed [chigwell/telegram-mcp v3.3.59](https://github.com/chigwell/telegram-mcp/releases/tag/v3.3.59) at [`b2b386d94794`](https://github.com/chigwell/telegram-mcp/commit/b2b386d94794752fb212c97e0bc734c7c1b50125). [#448](https://github.com/chigwell/telegram-mcp/pull/448) changes only the Docker build cache configuration. [#449](https://github.com/chigwell/telegram-mcp/pull/449) handles numeric chat IDs supplied as strings; the native export resolver already accepts both numbers and strings.
- For [#450](https://github.com/chigwell/telegram-mcp/pull/450), native uploads already send large documents in parts using `inputFileBig`. No live upload was tested. The native resolver checks saved account aliases and, absent an alias match, treats digit-only input that parses as an integer as a peer ID. Upstream tries an unsigned numeric string as both a peer ID and a phone number and declines to save the alias if those lookups identify different peers. That lookup behavior differs and was not ported.

### Upstream sync (2026-12-02, v3.6.1)

- Kept [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) for `grammers-mtproto` and `grammers-tl-types`. Telegram Layer 234 is unchanged.
- Upgraded to [Grammers Secret Chat v0.8.1](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.8.1) at [`c799051bbd40`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/c799051bbd40ab1e34c660cc580de5ad9733ca61). The backend, client, sender and session crates use the same revision.
- Reviewed [`chigwell/telegram-mcp` v3.3.52](https://github.com/chigwell/telegram-mcp/releases/tag/v3.3.52) at [`81b5d534ee65`](https://github.com/chigwell/telegram-mcp/commit/81b5d534ee65c82578c5223f9738fecb2a320002). We did not port [#442](https://github.com/chigwell/telegram-mcp/pull/442), which changes only CI, release tooling and docs. The [v3.3.53 follow-up](https://github.com/chigwell/telegram-mcp/releases/tag/v3.3.53), [#443](https://github.com/chigwell/telegram-mcp/pull/443), also changes only release tooling and docs.

- The CI repair recheck kept both Grammers revisions. [`chigwell/telegram-mcp` v3.3.56](https://github.com/chigwell/telegram-mcp/compare/v3.3.53...v3.3.56) at `8b1e4cdcd8db` required no port: #444 through #447 change documentation, CI, release tooling, or packaging.

### Upstream sync (2026-12-02, v3.6.0)

- Keep [Lonami/grammers `11e13a98`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) for `grammers-mtproto` and `grammers-tl-types` (Layer 234).
- Adopt [Grammers Secret Chat v0.8.0](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.8.0) at [`710c7d776ff9`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/710c7d776ff927652b3bcf0171a87fce2a7dd541). The renamed `grammers-secret-chat` runs without default features; `grammers-client`, `grammers-mtsender` and `grammers-session` use the same revision.

The upgrade addresses all three custody blockers: it verifies an independent, read-only pre-upgrade snapshot of the v2 store and its matching sidecars before the first write, with restore limited to offline recovery; it rejects two-key buffered gaps without key provenance; and it rejects duplicate JSON keys, numeric aliases, and migration locks that are nonempty or not regular files. Fresh stores are marked separately so they cannot be selected as pre-upgrade snapshots.

[Upstream `chigwell/telegram-mcp` v3.3.50](https://github.com/chigwell/telegram-mcp/releases/tag/v3.3.50), HEAD [`238fd1a1427d`](https://github.com/chigwell/telegram-mcp/commit/238fd1a1427db80ada4019e1da3315c446db83b2):

| Upstream PRs | Decision |
| --- | --- |
| [#430](https://github.com/chigwell/telegram-mcp/pull/430) | Already handles `STATS_MIGRATE` for channel statistics. |
| [#432](https://github.com/chigwell/telegram-mcp/pull/432), [#437](https://github.com/chigwell/telegram-mcp/pull/437) | Adapted exact-title fallback after username errors for non-`@` inputs. This addresses [issue #431](https://github.com/chigwell/telegram-mcp/issues/431) without widening the allowlist. |
| [#433](https://github.com/chigwell/telegram-mcp/pull/433), [#438](https://github.com/chigwell/telegram-mcp/pull/438) | Adapted topic and silent options for polls and contacts and exposed the topic selector for scheduled sends. |
| [#434](https://github.com/chigwell/telegram-mcp/pull/434), [#441](https://github.com/chigwell/telegram-mcp/pull/441) | Adapted explicit message-ID reads, topic and sender selection for forwards, and sanitized display filenames. Each result must pass access checks, and forward options remain bound to approval. The native forwarder already supports `drop_author`. |
| [#435](https://github.com/chigwell/telegram-mcp/pull/435) | Not applicable: Telethon's `:memory:` session behavior. |
| [#436](https://github.com/chigwell/telegram-mcp/pull/436) | Adapted message IDs for poll, contact, GIF and voice sends. The response includes an ID only when Telegram correlates it with the send's `random_id`. |
| [#439](https://github.com/chigwell/telegram-mcp/pull/439) | Already uses the native `SenderPool`. |
| [#440](https://github.com/chigwell/telegram-mcp/pull/440) | Not applicable: Telethon's reconnect loop. Keep the native keepalive and unknown-outcome handling. |

`list_peer_gifts` uses `payments.getSavedStarGifts` and can also request `payments.getStarGiftCollections`. `get_common_chats` keeps raw output by default and adds a summary format with pagination. Both tools enforce whole-peer access where applicable.

## Upstream sync (2026-11-28, v3.5.0)

- [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd): adopted for `grammers-mtproto` and `grammers-tl-types` alongside the unified vendored `grammers-client`, `grammers-mtsender`, and `grammers-session` tree (layer 234, `TCP_NODELAY`, and `Client::authorization_key_tag()`).
- [Grammers Secret Chat `v0.5.0`](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.5.0) ([`8af7500d8b26`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/8af7500d8b26dc5aa3b7209ced8a8173bef7ae61)): adopted across all 35 secret-chat tools with `AuthorizationBinding::v2` and automatic idempotent `v1` to `v2` `.v1.enc` custody migration (`binding_migration::migrate_v1_enc_store_to_v2`).
- The 2026-11-28 custody audit rechecked `Lonami/grammers` at `11e13a98`. Keep that pin at layer 234; the head change only sets `TCP_NODELAY`.
- [Grammers Secret Chat v0.6.0](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.6.0) (`935ed575244e`): defer and retain v0.5.0. Three persisted-data gaps block adoption:
  1. Historical encrypted stores and plaintext imports can contain buffered gaps and an old key without any record of which key authenticated each gap. Migration must not guess a key.
  2. The new version rejects duplicate keys, numeric aliases, and nonempty lock files. Safe recovery from those legacy inputs remains unproved; ambiguous data must not be silently normalized.
  3. v0.6.0 writes fields that v0.5.0 may reject. Downgrade requires a verified restore of pre-upgrade state. The v1 migration backup does not cover an already-v2 store before a dependency upgrade.
- [chigwell/telegram-mcp #429](https://github.com/chigwell/telegram-mcp/pull/429) (`039b8d7a6839`): `ALREADY_HAVE` for mixed-case HTTP header names and surrounding whitespace in protocol-version routing on the wire. This source comparison does not establish parity for duplicate version headers or values injected directly into the transport.
- [chigwell/telegram-mcp #428](https://github.com/chigwell/telegram-mcp/pull/428) (`view_video` demuxer restriction): `ALREADY_HAVE` (`-format_whitelist` already enforced on both `ffprobe` and `ffmpeg`).
- [chigwell/telegram-mcp #427](https://github.com/chigwell/telegram-mcp/pull/427) (duplicate/empty `Origin` headers): `ALREADY_HAVE` (case-insensitive `Origin` rejection and strict validation already enforced in `src/server/http.rs`).
- [chigwell/telegram-mcp #426](https://github.com/chigwell/telegram-mcp/pull/426) (`download_media` content protection): `ALREADY_HAVE` (`ttl_seconds` and channel `noforwards` checks already enforced).
- [chigwell/telegram-mcp #424](https://github.com/chigwell/telegram-mcp/pull/424) (`download_media` opt-in JSON metadata): deferred; the native tool already returns structured JSON metadata.

## Upstream sync (2026-11-28, v3.4.1)

- [Lonami/grammers `11e13a989a75`](https://codeberg.org/Lonami/grammers/commit/11e13a989a754f9cf01a798480a2e20ce9e5b1fd) uses Telegram API layer 234 and sets `TCP_NODELAY` on connections to Telegram. The local proxy tunnel already sets that option. Keep the protocol crates at `02367f9711ca` to match the pinned secret-chat backend.
- [Grammers Secret Chat](https://github.com/KiaroSama/Grammers-Secret-Chat) stays pinned at [`bf0fc26906f1`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/bf0fc26906f17b56ddb21634fa2b415d11de9126) for all 35 tools and existing `.v1.enc` stores. The review covered [v0.4.0](https://github.com/KiaroSama/Grammers-Secret-Chat/releases/tag/v0.4.0) and the subsequent [`aeb38f93`](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/aeb38f9311e144f18dbc07cffc501733d253cc15). An upgrade still needs compatible manager methods for media and service actions, the generated layer 202 secret-chat TL types, durable storage of incoming updates before acknowledgment, and a migration path for existing `.v1.enc` stores.
- [chigwell/telegram-mcp #423](https://github.com/chigwell/telegram-mcp/pull/423): defer `mark_messages_read`. The existing `mark_as_read` and `mark_topic_as_read` tools cover the current workflows.
- [chigwell/telegram-mcp #425](https://github.com/chigwell/telegram-mcp/pull/425): the Python HMAC fix for non-ASCII `?sig=` values does not apply. This Rust server exposes no equivalent signed media route.

## Upstream sync (2026-11-27)

| Upstream | Revision | Decision |
| --- | --- | --- |
| [Lonami/grammers](https://codeberg.org/Lonami/grammers/commit/02367f9711ca3589a8bbb02e4128aca1631c77c4) | `02367f9711ca` (HEAD `11e13a989a75` checked) | Retain pinned layer 234 revision `02367f9711ca` for v3.3.1. |
| [Grammers Secret Chat](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/bf0fc26906f1) | `bf0fc26906f1` | Adopt the layer 234 revision with refreshed export integrity hashes and the corrected synthetic layer 234 fixture. |
| [chigwell/telegram-mcp](https://github.com/chigwell/telegram-mcp/commit/519899cca9) | `519899cca9` (`v3.3.31`) | [#412](https://github.com/chigwell/telegram-mcp/pull/412) (`view_video`) and [#420](https://github.com/chigwell/telegram-mcp/pull/420) (explicit forum `topic_id`) are ported. Open PRs [#421](https://github.com/chigwell/telegram-mcp/pull/421) (webhook draft), [#422](https://github.com/chigwell/telegram-mcp/pull/422) (draft forum topic), and [#411](https://github.com/chigwell/telegram-mcp/pull/411) (Python test speed) are deferred or not applicable. |

## Upstream recheck for v3.4.0 (2026-11-27)

| Upstream | Revision | Decision |
| --- | --- | --- |
| [Lonami/grammers](https://codeberg.org/Lonami/grammers/commit/11e13a989a75) | `11e13a989a75` (pin `02367f9711ca`) | `TCP_NODELAY` adopted in `src/proxy/tunnel.rs`. `grammers-mtproto` and `grammers-tl-types` remain pinned to `02367f9711ca` (layer 234) so Cargo resolves a single `grammers` crate graph alongside `kiaro-secret-chat` `bf0fc26906f1`. |
| [Grammers Secret Chat](https://github.com/KiaroSama/Grammers-Secret-Chat/commit/c166c65) | `v0.3.1` (`c166c65`) | Evaluated, not bumped directly. `kiaro-secret-chat` stays on `bf0fc26906f1` so all 35 secret-chat tools and existing `.v1.enc` stores keep working, because `v0.3.1` narrowed the crate API and removed `StrongSecretChatManager` and `DurableIngress`. |
| [chigwell/telegram-mcp](https://github.com/chigwell/telegram-mcp/pull/421) | PR #421 (`752f375754c6`) | `ALREADY_HAVE` and `NOT_APPLICABLE`: incoming event feeds and authenticated HTTP bearer transport already exist, and inbound webhook endpoints were not requested. |
| [chigwell/telegram-mcp](https://github.com/chigwell/telegram-mcp/pull/422) | PR #422 | `ALREADY_HAVE`: `save_draft` and `clear_draft` already send forum `topic_id` as `top_msg_id`; added regression test `topic_draft_reply_defaults_to_the_topic_root`. |
