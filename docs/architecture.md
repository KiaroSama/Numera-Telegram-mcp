# Architecture overview

`Numera-Telegram-mcp` is a single native Rust workspace (`Cargo.toml` + `crates/ci`) serving Telegram user-account capabilities over Model Context Protocol (`stdio`, authenticated shared HTTP `/mcp`, and `bridge`).

## Subsystem layout

| Path | Responsibility |
| --- | --- |
| `src/main.rs` | CLI entrypoint (`serve`, `supervise`, `manage`, `bridge`, `login`, `doctor`, `safeguard`, `approve`, `health`, `accounts`, `emoji-studio`, `operator-plugin`). |
| `src/server/` | MCP server built on `rmcp`, sorted catalogue dispatch (`catalogue.rs`), unified `chat_id`/`secret_chat_id` alias normalization (`recipient.rs`), throttled `notifications/progress` (`request_context.rs`), embedded operator skill `prompts` (`prompts.rs`), HTTP/TLS service (`http.rs`), and stdio bridge (`bridge.rs`). |
| `src/backend/` | Authenticated MTProto transport over `grammers` (Layer 237), split `Telegram` trait (`TelegramRpc`, `TelegramTransfer`, `TelegramIdentity`, `TelegramLifecycle`), DC-aware multi-part file uploads/downloads (`files.rs`), update loop & deferral gate (`updates.rs`), and HTML/custom-emoji parsing (`login.rs`). |
| `src/tl/` & `src/tl_peers.rs` | Schema-validated raw TL encoding/decoding and pure peer/account-label helpers. |
| `src/secret/` | Native MTProto 2.0 secret chats via pinned `numera-grammers-secret-chat v1.2.0`: migration backups, durable ingress, persistent encryption keys, concurrent batch sends (`batch.rs`), mixed encrypted + external-document saves (`external.rs`, `external_save.rs`), `v120_bridge.rs`, and history formatting. |
| `src/safeguard.rs` & `src/safeguard/` | Protected owner-approval kernel (ADR 0007): untrusted-data taint tracking, approval bot, Saved Messages fallback, terminal `/pending`/`/grants`/`/folders`/`/bypass` CLI, and hard refusals. |
| `src/tools/` | Cloud tool handlers (`advanced`, `documents`, `identity`, `local`, `messaging`, `visual`), including pure-Rust audio metadata/cover-art preparation in `messaging/media/uploads.rs`. |
| `src/media_prep.rs` & `src/media_prep/` | Shared bounded `ffmpeg`/`ffprobe` execution, Ogg Opus voice transcoding, metadata stripping, round video notes, and Android-safe JPEG thumbnails. |
| `src/export/` | Telegram Desktop-compatible HTML/JSON export engine, ICC color scaling, and cancellable background job tracking (`jobs.rs`). |
| `src/state/` & `src/fs_private.rs` | Private state directories, atomic private file writes, cross-process locking, and account alias decoupling. |
| `src/transfer/` | Safe staged downloads/uploads within configured file roots. |
| `src/sanitize.rs` & `src/text_fidelity.rs` | Output sanitization, UTF-16 entity fidelity, and shared `<tg-emoji>` HTML rewriting. |
| `src/account_manager/` | Interactive account manager (`manage`), session validation/health probing, and transactional rename/remove. |
| `src/supervisor/` | Single-instance supervisor lock, crash-safe log rotation, and controlled startup/takeover. |
| `src/metrics.rs` & `src/doctor.rs` | Lock-free `AtomicU64` runtime counters (`health --json`, `/health`) and read-only environment diagnostics (`doctor`). |
| `src/logging.rs` | Bounded structured tracing filter (`text` or `json`) enforcing static messages and allowlisted metadata fields (never raw keys, paths, or user text). |
| `src/cli/` | Local CLI helpers (`emoji-studio`, `operator-plugin`). |
| `crates/ci/` | Workspace CI crate (`ci record`, `compare`, `coverage`, `parity`, `privacy`, `privacy-history`, `gitleaks`, `sync-version`, `package`). |

## Trust and dependency boundaries

- **Untrusted content vs owner control:** Tool results from Telegram pass through `src/sanitize.rs` and `Safeguard` taint tracking before returning to the model. Mutating/sensitive tools require owner approval via the Telegram bot, Saved Messages, trusted elicitation, or a human TTY (`approve` / `safeguard`).
- **Single-use credentials:** Authorization sessions live solely inside the owner's private state directory (`numera-telegram-mcp`) and never enter Git, fixtures, logs, or exports.
- **No dynamic secret-chat bypass:** Secret-chat ingress initializes and validates authorization binding before ordinary update consumption begins (`src/backend/startup.rs`).
- **Leaf invariants:** `src/tl_peers.rs`, `src/fs_private.rs`, and `src/metrics.rs` avoid circular dependencies on runtime modules. Every `.rs` source file stays at or below 800 lines.

## Related references

- [CONTEXT.md](../CONTEXT.md) — glossary and invariants
- [docs/COMMANDS.md](COMMANDS.md) — complete 423-tool and CLI catalogue
- [docs/INSTALL.md](INSTALL.md) — deployment, state paths, Docker, and transcription setup
- [docs/MIGRATION.md](MIGRATION.md) — Rust migration scope and store upgrade rules
- [docs/adr/](adr/) — architecture decision records (0001–0007)
