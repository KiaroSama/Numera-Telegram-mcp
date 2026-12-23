<div align="center">

<img src="docs/assets/logo.png" alt="Numera Telegram mcp logo" width="240" />

# Numera Telegram mcp

**Use your own Telegram account from an MCP client.**

[![Rust CI](https://img.shields.io/github/actions/workflow/status/KiaroSama/Numera-Telegram-mcp/tests.yml?branch=main&style=flat-square&label=CI)](https://github.com/KiaroSama/Numera-Telegram-mcp/actions/workflows/tests.yml)
[![CI coverage](https://img.shields.io/endpoint?url=https://kiarosama.github.io/Numera-Telegram-mcp/coverage-badge.json&style=flat-square)](https://github.com/KiaroSama/Numera-Telegram-mcp/actions/workflows/tests.yml)
[![Gitleaks secret scan](https://img.shields.io/github/actions/workflow/status/KiaroSama/Numera-Telegram-mcp/gitleaks.yml?branch=main&style=flat-square&label=Gitleaks)](https://github.com/KiaroSama/Numera-Telegram-mcp/actions/workflows/gitleaks.yml)
[![GPL-3.0-or-later license](https://img.shields.io/github/license/KiaroSama/Numera-Telegram-mcp?style=flat-square&color=2563eb)](LICENSE)
[![Latest release tag](https://img.shields.io/github/v/tag/KiaroSama/Numera-Telegram-mcp?sort=semver&style=flat-square&color=ea580c&label=tag)](https://github.com/KiaroSama/Numera-Telegram-mcp/tags)
[![Built with Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1-8b5cf6?style=flat-square)](rust-toolchain.toml)
[![Supported platforms: Linux and Windows 64-bit](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%2064--bit-0891b2?style=flat-square)](.github/workflows/release.yml)
[![Install from GitHub Releases](https://img.shields.io/badge/install-signed%20release-4f46e5?style=flat-square)](docs/INSTALL.md)
[![Command and migration documentation](https://img.shields.io/badge/docs-commands%20%7C%20migration-0284c7?style=flat-square)](docs/COMMANDS.md)
[![Repository size](https://img.shields.io/github/repo-size/KiaroSama/Numera-Telegram-mcp?style=flat-square&color=ca8a04&label=size)](https://github.com/KiaroSama/Numera-Telegram-mcp)
[![MCP Badge](https://badge.mcpx.dev)](https://modelcontextprotocol.io)
[![M8ven Score](https://m8ven.ai/badge/mcp/kiarosama/numera-telegram-mcp)](https://m8ven.ai/mcp/kiarosama/numera-telegram-mcp)
[![M8ven Agent Verified](https://m8ven.ai/api/agent-verify/badge?score=75)](https://m8ven.ai/verified/verify?id=6bf8a0d29e8c8bae)
[![M8ven Verified](https://m8ven.ai/badge/mcp/kiarosama/numera-telegram-mcp?variant=verified)](https://m8ven.ai/mcp/kiarosama/numera-telegram-mcp)
[![410 native MCP tools](https://img.shields.io/badge/tools-410%20native-7c3aed?style=flat-square)](docs/api-coverage.md)
[![Support donations](https://img.shields.io/badge/Support-donations-d04a9a?style=flat-square)](#donate)

</div>

Numera Telegram mcp reads and searches chats, sends messages, handles media, and manages groups and channels within your account's Telegram permissions. It uses [`grammers`](https://codeberg.org/Lonami/grammers) for Telegram API layer 237, [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk) for MCP, and [`numera-grammers-secret-chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) for native MTProto 2.0 secret chats. The [tag badge](#releases-and-tags) tracks the published version; [Cargo.lock](Cargo.lock) records the exact dependency versions and Git revisions for this checkout. The server does not need Python or a virtual environment.

## Releases and tags

The tag badge follows [GitHub tags](https://github.com/KiaroSama/Numera-Telegram-mcp/tags), and [GitHub Releases](https://github.com/KiaroSama/Numera-Telegram-mcp/releases) publishes signed platform archives with checksums, signatures, and build provenance ([verification steps](docs/INSTALL.md#build-or-obtain-a-native-artifact)). Release `3.10.13` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.7` (`626fd45`) to fix the `qts == 0` trap that dropped incoming `UpdateNewEncryptedMessage` updates (including persisted zero-qts checkpoints), promote expired common/secondary gaps during active channel diffs, preserve `Key::Secondary` across advancing `Difference::TooLong`, unwrap `UpdatesLike::Captured` in channel-only live bypass with FIFO volatile draining and durable preemption, add cold zero-secret `warn` diagnostics, and keep Windows 1 MB release stacks safe; removes `NOTICE` across the repository, release archives, and operator plugin packages; eliminates full peer-cache clones and intermediate `serde_json::Value` DOM trees in session persistence/startup while caching self-peer lookups (`O(1)`) and fast-rejecting common Unicode letter/digit blocks in `text_fidelity`; and tightens documentation wording. Release `3.10.12` excludes the private `.state/secret-chats/key-pictures/` cache directory from deferred-custody owner enumeration in `check_custody_identity` so rendering a secret-chat key picture never blocks subsequent account connections. Release `3.10.11` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.6` (`f67a1b3`) to preempt `getChannelDifference` for queued live updates, bypass disk staging and `IngressBatch` retention for channel-only `Live` updates, retire late rows for unresumable closed tombstones, and upgrade the `>= 1 MB` ledger-shape diagnostic log from `info` to `warn`; moves `secret_chat_status` key-picture PNGs into the private state directory (`.state/secret-chats/key-pictures/`) with automatic cleanup on rotation, rekey, close, delete, and forget; removes the static color override from Badge #1 (`CI`); and updates compatible Rust dependencies (`libc`, `rmcp`, `tokio`, `zip`). Release `3.10.10` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.5` (`220cdc6`) to eliminate durable ingress bloat, idle commits, and clock-skew faults, skips no-op session snapshot rewrites, runs offline presence restoration only after successful network operations, caches and bounds custom emoji icon lookups in inline-button inspection (`8s`), and stabilizes `press_token` across transient reconnects (`1800s` TTL with a `3600s` expired grace window). Release `3.10.9` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.4` (`a7d3f28`), which sweeps and prunes completed non-secret cloud batches in a single encrypted commit during startup drain to compact durable ingress stores. Release `3.10.8` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.3` (`589ef31`) and passes `UpdatesConfiguration { catch_up: true }` whenever a secret-chat runtime is active so restored non-zero durable checkpoints immediately run account-wide `updates.getDifference` on startup instead of waiting up to `NO_UPDATES_TIMEOUT` (15 minutes) for initial encrypted (`qts`) updates (while `TELEGRAM_CATCH_UP_ON_CONNECT` still controls whether saved channel cursors are preserved). Release `3.10.7` repairs durable ingress checkpoints that hold a live secondary `qts > 0` with a missing primary `pts == 0` (seeding `pts` from the session cursor or `1`, preserving `state.chats`, pending `batches`, staged `inputs`, and `qts` frontier intact, and stripping stale channels unless `TELEGRAM_CATCH_UP_ON_CONNECT=true`) so account-wide `updates.getDifference` no longer sends `pts: 0` and avoids `PERSISTENT_TIMESTAMP_EMPTY`. Release `3.10.6` allows cloud-only zero-cursor (`pts == 0 && qts == 0`) ingress checkpoint repair even when pre-existing secret chats are present, preserving `state.chats` untouched while still failing closed on any secret update or decode error. Release `3.10.5` clears stuck cloud-only staged ingress inputs when repairing a zero-cursor (`pts == 0 && qts == 0`) checkpoint with no secret chats or secret updates (failing closed otherwise), breaking the `DurableIngress` `updates.getState` deadlock. Release `3.10.4` repairs pre-existing secret-chat durable ingress checkpoints that carry stale channels or zero-cursor non-empty entries (`pts == 0 && qts == 0`) on startup so `updates.getState` seeds live counters and account-wide `updates.getDifference` avoids `PERSISTENT_TIMESTAMP_EMPTY`. Release `3.10.3` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.2` (`e024bb8`) so stale or inaccessible per-channel `getChannelDifference` errors (`PERSISTENT_TIMESTAMP_EMPTY`, `PERSISTENT_TIMESTAMP_INVALID`, `CHANNEL_INVALID`, `CHANNEL_PUBLIC_GROUP_NA`) drop only the failing channel cursor instead of aborting the account update stream, and disables automatic per-channel catch-up on connect unless `TELEGRAM_CATCH_UP_ON_CONNECT=true` (while keeping secret-chat `qts` / `DurableIngress` active). Release `3.10.2` retries transient update-stream RPC errors (`TIMEOUT`, `RPC_CALL_FAIL`, bounded `FLOOD_PREMIUM_WAIT`) and classifies non-retryable update-stream RPC stops with static allowlisted `operation="update_stream_rpc_*"` labels. Release `3.10.1` upgrades [`Numera Grammers Secret Chat`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) to `v0.9.1` (`3891d31`), preserving monotonic `qts` across non-negative `state.qts` values during `updates.getDifference`, failing closed on negative state counters, and adding non-secret numeric sequence counter logs. Release `3.10.0` migrated secret-chat integration to the rebranded standalone [`Numera Grammers Secret Chat v0.9.0`](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat) (`numera-grammers-secret-chat` @ `1ae1438`), added four new secret-chat tools (`rekey_secret_chat`, `retry_pending_secret_messages`, `send_secret_screenshot_notification`, `set_secret_accepting_requests`), surfaced `suspended` in chat and pause status responses, and aligned all `410` native tools. Release `3.9.3` added `qts == 0` preservation, isolated secret-chat runtime toggled by `TELEGRAM_SECRET_CHAT_ENABLED=false`, cross-platform native `supervise` and thin `.ps1`/`.sh` shims, folder/blocklist access policies, stories feed, post comments, chat username updates, extended recurring schedules, and 1-on-1 send-when-online (`0x7FFFFFFE`).

## Install

Choose an archive from [GitHub Releases](https://github.com/KiaroSama/Numera-Telegram-mcp/releases) for Windows or Linux on x64 or arm64. After extraction, the server is at `bin/Numera-Telegram-mcp.exe` on Windows and `bin/Numera-Telegram-mcp` on Linux. If the Linux file is not executable, run `chmod +x bin/Numera-Telegram-mcp`.

The same executable runs both helpers: `Numera-Telegram-mcp emoji-studio --help` and `Numera-Telegram-mcp operator-plugin --help`. See the [installation guide](docs/INSTALL.md) for verification and optional media dependencies.

### Authorize an account

Copy the source tree's [.env.example](.env.example) to a private `.env`. Set `TELEGRAM_API_ID` and `TELEGRAM_API_HASH` using your application credentials from [my.telegram.org/apps](https://my.telegram.org/apps). From a terminal with `Numera-Telegram-mcp` on `PATH`, run:

```bash
Numera-Telegram-mcp --config .env login --account default
Numera-Telegram-mcp --config .env accounts --json
```

Enter login codes and two-factor passwords at the terminal prompt. Keep the `.env` and native session files private. If you already use a Python installation, read the [migration notes](docs/MIGRATION.md) before replacing it. The native importer validates supported legacy sessions without changing their source files and refuses conflicting or active authorization.

Secret chats are managed separately by `Numera-Grammers-Secret-Chat` and are optional for standard Telegram operations. Set `TELEGRAM_SECRET_CHAT_ENABLED=false` to run without secret chats; any secret-chat startup or runtime fault isolates only secret-chat tools while normal Telegram account connections remain active.

### Platform launchers (Windows and Linux)

Run `Manage-Accounts.ps1` (Windows) or `manage-accounts.sh` (Linux) from an extracted release archive or checkout with the signed executable in `bin/`, or call the binary subcommands directly. Set `NUMERA_TELEGRAM_MCP_BINARY` to use a binary stored elsewhere.

```powershell
pwsh -NoProfile -File .\Manage-Accounts.ps1
.\bin\Numera-Telegram-mcp.exe supervise
```

```bash
./manage-accounts.sh
./bin/Numera-Telegram-mcp supervise
```

`Manage-Accounts.ps1` and `manage-accounts.sh` invoke `Numera-Telegram-mcp manage`; `Numera-Telegram-mcp supervise` handles private log rotation and checkout-scoped takeover natively for manual terminal launches.

## Connect an MCP client

Choose one of these stdio configurations. Replace `/path/to/Numera-Telegram-mcp` with your installation's absolute path. On Windows, use `Numera-Telegram-mcp.exe` and double each backslash (`\\`) in JSON strings.

### Standard configuration (default system temp and cache)

```json
{
  "mcpServers": {
    "Numera-Telegram-mcp": {
      "command": "/path/to/Numera-Telegram-mcp/bin/Numera-Telegram-mcp",
      "args": ["--config", "/path/to/Numera-Telegram-mcp/.env", "serve"]
    }
  }
}
```

### Isolated temp and cache configuration

Create `tmp/` and `.cache/` inside the installation folder. The server stores private state in `.state/`. Programs that honor the temp and cache variables use the paths below. On Linux, set `TMPDIR` to the same `tmp/` path for programs that use it.

```json
{
  "mcpServers": {
    "Numera-Telegram-mcp": {
      "command": "/path/to/Numera-Telegram-mcp/bin/Numera-Telegram-mcp",
      "args": ["--config", "/path/to/Numera-Telegram-mcp/.env", "serve"],
      "env": {
        "TELEGRAM_STATE_DIR": "/path/to/Numera-Telegram-mcp/.state",
        "TEMP": "/path/to/Numera-Telegram-mcp/tmp",
        "TMP": "/path/to/Numera-Telegram-mcp/tmp",
        "XDG_CACHE_HOME": "/path/to/Numera-Telegram-mcp/.cache"
      }
    }
  }
}
```

### Shared HTTP service and stdio bridge

To share one service across clients, set `TELEGRAM_HTTP_TOKEN` in the private `.env`, then run:

```bash
Numera-Telegram-mcp --config .env serve --http 127.0.0.1:8765
```

Point HTTP clients at `http://127.0.0.1:8765/mcp` and set the bearer token in the client. To attach a stdio client to the local service, use `bridge` instead of `serve` in its arguments. A non-loopback listener requires TLS with `TELEGRAM_HTTP_TLS_CERT` and `TELEGRAM_HTTP_TLS_KEY` and a private token of at least 32 characters. Use HTTPS and keep certificate verification enabled. See [shared HTTP setup](docs/INSTALL.md#authenticated-shared-http-service) for host allowlists and bridge behavior. After connecting, check `tools/list` and call `list_accounts` to verify the intended account.

## Logs and private state

Run `Numera-Telegram-mcp state-path` to locate the private state directory. Direct server launches write `mcp.log` there, and the logger rotates it to `mcp.log.1` when it reaches its size limit. `NUMERA_TELEGRAM_MCP_LOG_FILE=off` sends diagnostics to stderr. The server reserves stdout for MCP traffic.

The native `supervise` and `manage` subcommands write `logs/start-mcp_YYYY-MM-DD_HH-mm-ss_UTC.log` and `logs/Manage-Accounts_YYYY-MM-DD_HH-mm-ss_UTC.log` inside the private state directory. They use UTC timestamps and add a suffix if a name is taken. Each keeps ten logs; `supervise` also keeps ten rotated parts. Runtime diagnostics exclude raw tool arguments, Telegram message text, authorization keys and login codes. Review excerpts before sharing them. See [service operation](docs/service-supervision.md#logs-and-recovery-limits) for logging and recovery limits.

## Tools and access

The server has 410 native tools: 371 cloud tools, including stories feed (`list_stories`, `get_stories_feed`), post comments (`get_post_comments`), extended recurring & send-when-online scheduling, folder/blocklist access filters (`TELEGRAM_ALLOWED_FOLDERS`, `TELEGRAM_BLOCKED_CHAT_IDS`), profile saved music (`get_user_saved_music`, `download_user_saved_music`), Stars paid messages and paid media (`get_paid_message_requirement`, `inspect_paid_media`, `buy_paid_media`), `list_peer_gifts`, and standalone `transcribe_audio`, plus 39 secret-chat tools. See the [command catalogue](docs/COMMANDS.md) and [API coverage](docs/api-coverage.md). Use [exposure filters](docs/exposed-tools-groups.md) to choose which tools a client can call. Telegram permissions, Premium requirements and server limits still apply.

`view_video` returns sampled frames with an optional local Whisper transcript. The stdio bridge reconnects after owner restart or session expiry. If the owner may have executed a mutation but its reply was lost, inspect the result before retrying.

Fetching content and marking it read are separate operations. The server returns integers that JavaScript cannot represent exactly as decimal strings. Message entity offsets use UTF-16. File tools stay within configured roots.

### Owner approvals

To approve from Telegram, create a dedicated bot with BotFather. Set `TELEGRAM_APPROVAL_BOT_TOKEN` and the comma-separated Telegram user IDs in `TELEGRAM_APPROVAL_OWNER_IDS` in your private `.env`. `TELEGRAM_APPROVAL_OWNER_ID` is the fallback for one owner. Each owner must open the bot's private chat and send `/start`. Restart the service after changing these settings. Use one running service per bot token so another poller or webhook cannot take its updates.

The bot offers **Approve once**, **Deny**, and **Always approve** when the request names a specific chat. Permanent approvals apply to that account, tool, and chat, except Stars-spending requests (`buy_paid_media` and sends with `allow_paid_stars`), which always require one-time approval. `/pending` lists waiting requests, `/always` and `/folders` let owners review and revoke grants, and `/reset_always` removes permanent chat approvals after confirmation. Folder grants can authorize specific paths outside configured roots. Protected paths stay blocked.

Send `/language` in the bot's private chat to choose English or Persian. Each owner's choice survives a service restart. The bot updates that chat's command descriptions, menus and open approval prompts. Other owners keep their own language.

`/accounts` lists configured account labels and their last observed connection status. It does not open a new session.

Use `/bypass` to see the current setting and choose a duration. The presets are `1h`, `6h`, `1d`, `7d` and `30d` (30 days). Send `/bypass 2h30m` or `/bypass 90m` for a custom duration. `/bypass forever` keeps prompts off until you send `/bypass off`. Only a configured owner can change this setting. It skips approval prompts for otherwise permitted requests. Protected paths and approval chats stay blocked, sealed approval codes stay redacted, and chat allowlists and Telegram permissions still apply.

The default wait is 300 seconds. Set `TELEGRAM_APPROVAL_TIMEOUT_SECONDS` to a value from 5 to 3,600 seconds, and give your MCP client enough time to wait. `TELEGRAM_APPROVAL_BOT_USERNAME` optionally supplies the bot's username so the service can protect it before the first Bot API lookup. The bot chat is off-limits to MCP tools.

If the bot is unset or the service cannot deliver a prompt to any owner, use `Numera-Telegram-mcp approve <fingerprint>` in your terminal and retry the same operation. A denial or an expired prompt does not run the operation.

### Secret chats

[Numera Grammers Secret Chat v0.9.5](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v0.9.5) provides native MTProto 2.0 secret chats over the same account connection as ordinary chats. The server commits incoming encrypted updates to durable storage before acknowledging them. All [39 secret-chat tools](docs/COMMANDS.md#secret-chat-tools) (including `rekey_secret_chat`, `retry_pending_secret_messages`, `send_secret_screenshot_notification`, and `set_secret_accepting_requests`) are subject to the same MCP exposure filters and safeguards. When the connected backend receives a `ChatRequested` update, it automatically attempts the incoming handshake. Use `accept_secret_chat` with a known `chat_id` to accept a pending incoming request explicitly. This tool changes chat state and is subject to owner approval.

On first open of an account with a supported legacy secret-chat store, the server verifies the authorization identity, makes a read-only backup and migrates the store before starting normal update consumption. An imported session without a cached self identity may first need a request that suppresses updates to verify its owner. See [secret-chat store migration](docs/MIGRATION.md#secret-chat-store-migration).

## Numera Telegram Operator plugin

This checkout contains the `numera-telegram-operator` 3.10.10 plugin. It keeps the same six workflow skills and declarative client routes; see the installation guide for the available routes and their verification limits. The skills cover chat migration, backup and restore, access audits, bot and Mini App reconstruction, full bot cloning with parity checks, and reproducing message formatting and custom emoji. The plugin bundles no MCP server configuration. [Configure the MCP server separately](#connect-an-mcp-client) and authorize the account. For plugin setup, see [installation](docs/operator-plugin.md).

## Docker

```bash
docker build --tag Numera-Telegram-mcp:local .
docker run --rm -i --env-file .env --volume Numera-Telegram-mcp-state:/data Numera-Telegram-mcp:local serve
```

Keep the state volume when replacing the container. For a shared HTTPS service, set the token and certificate paths before running `docker compose up --build -d`. Compose mounts the certificate and key read-only, binds port `8765` to loopback, and keeps private state in its `telegram-state` volume. See [Docker installation](docs/INSTALL.md#docker).

## Benchmarks

Both measurements come from five cold runs on the same Windows 11 x64 host. The Python baseline uses [main at `72a4aed`](https://github.com/KiaroSama/Numera-Telegram-mcp/commit/72a4aed8901fcce97b97797342aad3dcdfdc530a), where startup measures module import and tool registration (`3,440 ms` import; `4,830 ms` process wall) and disk footprint includes `.venv/`, package source and scripts. The Rust 3.0.0 release build measures cold stdio `initialize` plus `tools/list` for all 352 native tools, live process working-set RSS via `GetProcessMemoryInfo`, 50,000 `serde_json` UTF-8 string serializations, and the compiled executable size (`34.73 MB` for `Numera-Telegram-mcp.exe`; `51.42 MB` for all three binaries combined).

| Measurement | Python baseline | Rust 3.0.0 | Delta |
| --- | ---: | ---: | ---: |
| Median cold startup and tool listing | 3,440.09 ms | 36.53 ms | -98.94% (94.2x faster) |
| Median working-set RSS | 124.32 MB | 15.98 MB | -87.15% (7.8x lower) |
| Median time to serialize 50,000 JSON strings | 126.97 ms | 6.77 ms | -94.67% (18.8x faster) |
| Runtime disk footprint | 206.01 MB | 34.73 MB | -83.14% (5.9x smaller) |

The repository-size badge shows the size GitHub reports for the repository. The disk footprint above measures the installed runtime.

## Development

```bash
cargo fmt --all --check
git diff --check
```

[CI](.github/workflows/tests.yml) checks the four release targets, enforces a >85% application-core line coverage gate, and runs the Windows launcher tests. CI also includes [CodeQL](.github/workflows/codeql.yml) and [Gitleaks](.github/workflows/gitleaks.yml) workflows. Offline tests do not establish live Telegram behavior. See [contributing](CONTRIBUTING.md) for the CI evidence and the reproduction bundle.

## Author

[KiaroSama](https://github.com/KiaroSama) ([Kiaro.Sama.Dev@gmail.com](mailto:Kiaro.Sama.Dev@gmail.com))

## License

Copyright KiaroSama. Numera Telegram mcp is licensed under [GPL-3.0-or-later](LICENSE).

## Donate

Send donations only on the network listed for the address.

| Currency | Network | Address |
| --- | --- | --- |
| Bitcoin (BTC) | Bitcoin | `bc1qmth5m03pu5hujw5xw5jmywam3jj3sqwqupesdt` |
| USDT, BNB, USDC, etc. | BEP20 | `0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef` |
| USDT, TRX, USDC, etc. | TRC20 | `TWBA3xFTqgZAeAYMxqo85xWnzvty3DcAhw` |
| Ethereum (ETH) | ERC20 | `0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef` |
| TON | TON | `UQCN8Umo_OfOWqImZetQsrNStPcmLkMAKajFyiCOhso23NDb` |
| Litecoin (LTC) | LTC | `ltc1qntqnnrunadurnw4cshv3qgspywrueyyeyngwuy` |
| Solana (SOL) | Solana | `7B2wkczUjmkDhETwQuknBL8sUsbuV7nErxc317TmQuwR` |
| Polygon (POL) | Polygon | `0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef` |
