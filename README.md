# evolution-rust

Multi-tenant WhatsApp fleet control plane in a single Rust binary, with an
embedded Overseer UI, anti-ban outreach and content-calendar engine, HMAC
webhook router, and a stateless MCP `2026-07-28` HTTP server. A Rust WASM
Cloudflare Worker (`crates/mcp-worker`) sits in front of that MCP endpoint as
an optional edge proxy.

`evolution-rust` is the control plane for Evolution API: it owns tenants,
scoped tokens, approvals, pacing, and audit, and talks to WhatsApp through a
pluggable `WhatsAppEngine`. The default local engine is an in-memory mock.
Production deployments typically proxy an existing Evolution API process, or
compile the feature-flagged native `whatsapp-rust` 0.9 adapter.

The release binary is about 12 MB (25 MB with the built-in WhatsApp
connection) and already contains the nine-view
Overseer SPA. Node is required only to rebuild `ui/`; the deployed process
is the Rust binary plus SQLite.

Workspace version is `0.1.0`, under the MIT license (`LICENSE`).

## Self-host with Docker

One container and one volume, on amd64 or arm64. No Postgres, no Redis.

```bash
mkdir evolution && cd evolution
# Save compose.yaml from this repository here, then:
echo "BOOTSTRAP_SECRET=$(openssl rand -hex 24)" >> .env
docker compose up -d
```

Open `http://localhost:8080`. A new server opens on setup: enter the secret
from `.env`. The token it shows once, starting with `evr_`, is how you sign in.
Then choose **Pair number** and scan the QR code.

Or without Compose:

```bash
docker run -d --name evolution --restart unless-stopped \
  -p 127.0.0.1:8080:8080 -v evolution-data:/data \
  -e BOOTSTRAP_SECRET="$(openssl rand -hex 24 | tee bootstrap-secret.txt)" \
  ghcr.io/hallelx2/evolution-rust:latest
```

- **Your data** is the `/data` volume: the SQLite database and the WhatsApp
  sessions. Replacing the container keeps it; `docker compose down -v` deletes
  it. Anyone holding a copy can use your WhatsApp number, so guard backups.
- **Back up** with the server stopped, so the files agree with each other:
  `docker compose stop`, then
  `docker run --rm -v evolution_evolution-data:/data:ro -v "$PWD":/backup alpine tar czf /backup/evolution.tgz -C /data .`,
  then `docker compose start`. The volume is named after the folder that holds
  `compose.yaml`; `docker volume ls` shows it.
- **Update** with `docker compose pull && docker compose up -d`. The database
  is upgraded at start, so take a backup first: there is no downgrade.
- **On the internet**, put an HTTPS proxy (Caddy, nginx, a tunnel) in front.
  The port is open to your own machine only until you change it.
- The image connects to WhatsApp itself. That connection has not had a long
  run on a real number yet (#32), and automating a personal number can get it
  restricted, so start with a spare one. To use an Evolution API server you
  already run, set `WHATSAPP_ENGINE=evolution`, `EVOLUTION_BASE_URL` and
  `EVOLUTION_API_KEY`. To try the interface with no WhatsApp at all, set
  `WHATSAPP_ENGINE=mock`.
- It runs as user 65532 with no shell. A folder used in place of the volume
  must be writable by that user.

Publish a new version with `docker/publish.sh`.

## Why Rust / architecture

A WhatsApp fleet control plane spends most of its time on authenticated
SQLite reads, HMAC verification, and small JSON responses. Rust keeps that
hot path in one process: Tokio + Axum for HTTP, SQLx for SQLite WAL, and
`rust-embed` for the SPA. The release profile uses thin LTO, one codegen
unit, symbol stripping, and `panic = "abort"`.

The hot path is:

- Dedicated single-writer SQLite pool (one connection) plus a read-only WAL
  reader pool (four connections) so authenticated reads do not contend with
  writes.
- Durable group-commit write coalescer for inbound webhook inserts and
  audit-log appends. Callers return only after `COMMIT`. A failed batch is
  retried one write at a time, so a bad write fails only its own caller.
- SQLite checkpoints run on a connection of their own once a second, so no
  write waits for the disk to sync.
- Subscriber deliveries are committed with the message and sent by a
  background loop, so a slow subscriber never delays the inbound reply.
- In-memory duplicate-webhook short-circuiting (`INBOUND_DEDUP_CAPACITY` =
  4096). `UNIQUE(instance_id, provider_message_id)` remains the durable
  source of truth.
- Fast auth and instance caches keyed by raw `[u8; 32]` SHA-256 digests.
  HMAC webhook checks decode the signature to 32 bytes and verify with
  `Mac::verify_slice`.
- Borrowed webhook JSON parsing (`WebhookEnvelope<'_>`) so the inbound
  handler does not allocate owned copies of event and key fields.
- Gzip-served embedded UI assets when the client sends
  `Accept-Encoding: gzip`. Compressed bytes are cached in process.

```
                    +---------------------------+
                    |  AI agents / MCP clients  |
                    +-------------+-------------+
                                  |
           +----------------------+----------------------+
           |                                             |
           v                                             v
 +------------------------+                 +------------------------+
 | crates/mcp-worker      |                 | POST /mcp              |
 | Cloudflare Worker      |  --forward-->   | evolution-server       |
 | (WASM edge proxy)      |                 | (direct origin)        |
 +------------------------+                 +-----------+------------+
                                                        |
 +------------------------+                             |
 | Human operators        |                             |
 | Overseer UI  /         | ---- /api/* --------------->|
 | rust-embed SPA         |                             |
 +------------------------+                             |
                                                        v
                                          +---------------------------+
                                          | evolution-server          |
                                          | scoped auth, isolation,   |
                                          | approvals, worker, audit  |
                                          +------+-------------+------+
                                                 |             |
                         WhatsAppEngine trait    |             | SQLite WAL
                                                 v             v
                    +-------------------+   +---------------------------+
                    | EvolutionAdapter  |   | writer pool (1 conn)      |
                    |  -> evolution-api |   | reader pool (4, read-only)|
                    | MockEngine        |   | group-commit coalescer    |
                    | WhatsappRustEngine|   | auth/instance/webhook     |
                    |  whatsapp-rust 0.9|   | caches, inbound dedup     |
                    +---------+---------+   | audit_logs (append-only)  |
                                            +---------------------------+
                              |
                              v
                    WhatsApp numbers / instances
```

Request flow:

1. Operators open `/`. The binary serves the embedded SPA (gzip when the
   client accepts it), then the SPA calls `/api/*` with
   `Authorization: Bearer evr_…`.
2. Agents POST JSON-RPC to `/mcp` on the origin, or to the Cloudflare Worker,
   which validates the bearer token against `GET {UPSTREAM_URL}/api/me` and
   forwards to `{UPSTREAM_URL}/mcp`.
3. Handlers resolve `InstanceId` (or tenant/org IDs) against the caller's
   `AuthScope` before any engine call.
4. Inbound Evolution events arrive at `POST /webhooks/evolution/{instance_id}`
   and are authenticated with the per-instance webhook secret. Duplicate
   `provider_message_id` values can short-circuit from the in-memory ring
   before a second SQLite insert.
5. Approved replies, campaigns and calendar jobs are claimed by the in-process outbound
   worker, paced, and sent through `WhatsAppEngine`.

### Workspace map

| Path | Role |
|---|---|
| `crates/core` | Domain types, SQLite store, scoped repositories, anti-ban matchers, `WhatsAppEngine` adapters |
| `crates/server` | HTTP API, bearer auth, tenant isolation, audit log, `/mcp`, webhooks, embedded UI, outbound worker |
| `crates/mcp-worker` | Cloudflare Worker (`workers-rs`) edge proxy for stateless MCP. Excluded from the default Cargo workspace |
| `ui/` | React + Vite + Tailwind Overseer UI, compiled into `crates/server` via `rust-embed` |
| `bench/` | Reproducible Rust vs Node benchmark harness |

Host workspace members are `crates/core` and `crates/server`. `crates/mcp-worker`
is checked separately for `wasm32-unknown-unknown`. Minimum Rust versions:
workspace `1.85`, worker crate `1.91`.

## Core capabilities

### Multi-tenant fleet and multi-number onboarding

One Overseer organization contains many tenants. Each tenant owns one or more
WhatsApp instances (numbers). Overseer tokens can list and filter the whole
org; TenantAdmin tokens stay inside one tenant; InstanceAgent tokens stay on
one instance.

Onboarding a number:

1. Create the instance (`POST /api/instances` or
   `POST /api/tenants/{tenant_id}/instances`).
2. Fetch a pairing QR from `GET /api/instances/{instance_id}/qr`. The
   Evolution adapter calls `GET /instance/connect/{engine_name}` on the
   upstream API. If the engine returns a pairing code without an image, the
   server renders an SVG QR data URL.
3. Watch connection state on the Fleet view (`GET /api/fleet/overview` and
   `GET /api/fleet/status`).

Per-instance controls (Overseer / TenantAdmin):

- Pause / resume sending: `POST /api/instances/{id}/pause`,
  `POST /api/instances/{id}/resume`
- Circuit-breaker reset: `POST /api/instances/{id}/breaker/reset`
- Daily limit, warm-up, quiet hours and timezone:
  `PATCH /api/instances/{id}/rate-limits` (`daily_cap`, `warmup_started_at`,
  `quiet_hours_start`, `quiet_hours_end`, `timezone`)
- Emergency kill-switch: `POST /api/fleet/kill-switch` with
  `{ "paused": true }` for every instance in the caller's scope, or
  `{ "paused": true, "instance_id": "…" }` for one number. The Safety view
  requires typing `STOP` before it fires the fleet-wide pause.

**A new number has no daily limit and no warm-up.** Set either on the Safety
page, or with `PATCH`: `{"daily_cap": 60}`, or `{"daily_cap": null}` for none.
Warm-up is on while `warmup_started_at` holds its first day. WhatsApp can
restrict a number that suddenly sends a lot, so turn it on for a new one. Tokens
for one number cannot change its limits.

While warm-up is on, the tiers shown in the UI come from `warmup_day` / `warmup_daily_cap` in
`crates/core/src/outreach.rs` and `warmup_tier` in `crates/server/src/fleet.rs`:

| Tier | Instance age | Daily cap |
|---|---|---|
| T1 | days 1–3 | 15 (or the configured `daily_cap`, whichever is lower) |
| T2 | days 4–7 | 40 |
| T3 | days 8–14 | 80 |
| T4 | day 15+ | configured `daily_cap`, or no limit |

The start date is day 1. Quiet hours accept hours `0..=23` in the instance
timezone. Supported timezone labels include `UTC`, `GMT`, `UTC+1`,
`UTC-05:30`, and named zones such as `Africa/Lagos`, `Europe/London`,
`America/New_York`, and `Asia/Kolkata` (see `normalize_timezone`).

### Scoped auth and security

Bearer tokens are generated as `evr_` plus 32 random bytes hex-encoded
(`generate_token`). Only the SHA-256 hex digest is stored. Token list
responses expose metadata and the `evr_` prefix; they never include the raw
secret or the full hash.

| Scope (`POST /api/tokens`) | UI label | Reach |
|---|---|---|
| `overseer` | Overseer | Whole organization |
| `tenant` or `tenant_admin` | TenantAdmin | One tenant |
| `instance` or `instance_agent` | InstanceAgent | One WhatsApp instance |

InstanceAgent tokens can read their instance and stage outbound drafts
(`POST /api/instances/{id}/stage-send`, MCP `stage_send`). Live REST send
(`POST /api/instances/{id}/messages` and `/actions`), fleet pause/resume, breaker reset,
kill-switch, token issue/list/revoke, webhook rotation, and approval
decisions require Overseer or TenantAdmin (`AuthScope::can_administer`).

Auth resolution hashes the presented bearer token to a raw `[u8; 32]`
SHA-256 digest and looks it up in an in-memory cache
(`AUTH_CACHE_CAPACITY` = 4096). Persistence still stores the hex digest.
Revoking a token writes `revoked_at` and evicts that hash immediately, so
the next request is unauthorized. Per-instance webhook auth uses a second
in-memory cache that is invalidated on secret rotation. Instance records
used on the hot path are cached the same way; a cache hit still enforces
`AuthScope` before returning. HMAC verification decodes the presented
signature into 32 bytes and checks it with `Mac::verify_slice`.

Every repository query takes `AuthScope`. Cross-tenant instance IDs return
forbidden. Mutating API calls append an `audit_logs` row. Outcomes are
`allowed`, `blocked`, or `failed`. SQLite triggers abort `UPDATE` and
`DELETE` on `audit_logs` (`audit_logs is append-only`).

Inbound Evolution webhooks are public (no bearer token) and authenticated
per instance:

- HMAC-SHA256 of the raw body, presented as `x-hub-signature-256`
  (`sha256=` prefix optional). Also accepted: `x-webhook-signature`,
  `x-evolution-signature`.
- Shared-secret headers: `x-webhook-secret`, `x-evolution-secret`,
  `x-evolution-webhook-secret`.

`POST /api/instances/{id}/webhook-secret` rotates the secret (`whsec_…`).
When a previous secret exists, the default grace window is **24 hours**
(`grace_hours`, default 24). During that window both the new and previous
secrets verify.

Empty databases can be initialized with `POST /api/bootstrap` when
`BOOTSTRAP_SECRET` is set. The handler creates one organization, one tenant,
an Overseer token, and a TenantAdmin token. A second bootstrap on a
non-empty database returns conflict.

### Human-in-the-loop approvals and AI-native MCP (`2026-07-28`)

Outbound agent traffic is draft-gated by default. MCP `stage_send` and the
inbox `POST /api/instances/{id}/stage-send` write a `staged_sends` row in
`draft` and do not call the engine. A live MCP send needs an administrator
token and auto-send switched on for the number
(`PUT /api/instances/{id}/auto-send`, or the Automations view). An agent
token's message is a draft either way.

The Approvals view unifies three queues:

- staged sends in `draft`, and approved ones that could not be sent, with
  the reason
- campaigns still in `draft` with `submitted_for_approval = 1`
- calendar slots in `drafted`

Operators can approve, reject, or request an edit
(`POST /api/approvals/{id}/approve|reject|request-edit`). Request-edit
moves a staged send to `needs_edit` and stores the note.

Approving a staged reply queues it for the outbound worker, once, and it is
sent word for word. It passes the same pause, breaker, quiet hours, opt-out,
daily cap and pacing checks as a campaign, and goes ahead of campaigns. The
recipient cooldown (24 hours by default) applies only while the person has
not written back since your last message. Replies approved before
migration 13 are not sent on upgrade.

MCP is JSON-RPC 2.0 over `POST /mcp` (and `POST /mcp/`). `GET /mcp` returns
405. Protocol version is `2026-07-28`. Server name is `evolution-rust`,
version `0.1.0`.

JSON-RPC methods:

| Method | Role |
|---|---|
| `server/discover` | Protocol `2026-07-28` discovery (`ttlMs` 3,600,000) |
| `initialize` | Compatibility handshake; returns `protocolVersion` `2026-07-28` |
| `tools/list` | Deterministic, name-sorted tool list (`ttlMs` 300,000) |
| `tools/call` | Invoke one tool; `Mcp-Name` must match `params.name` |

Required headers on protocol `2026-07-28` (except `initialize`, which may
omit `MCP-Protocol-Version`):

- `MCP-Protocol-Version: 2026-07-28`
- `Mcp-Method: <json-rpc method>`
- `Mcp-Name: <tool name>` on `tools/call`

When `MCP_SERVICE_SECRET` is set, `POST /mcp` also requires
`X-Evolution-Service-Secret`. Direct origin clients can omit that header
when the env var is unset. The Cloudflare Worker always sends it.

Registered tools (`tools/list` order):

| Tool | Purpose |
|---|---|
| `add_recipients` | Add recipient phone numbers or JIDs to a draft campaign |
| `check_numbers` | Which phone numbers are on WhatsApp. Administrators only |
| `create_campaign` | Create a draft outreach campaign on an owned instance |
| `draft_calendar_item` | Draft the outbound body for a planned calendar slot |
| `draft_sequence` | Replace the draft message sequence for a draft campaign |
| `get_calendar` | List content-calendar slots in the caller's scope |
| `get_thread_context` | Recent messages and contact notes for a thread (`limit` default 50, clamp 1–200) |
| `instance_health` | Connection health for an owned instance |
| `list_groups` | Groups an owned instance is in |
| `list_instances` | Instances visible to the authenticated scope |
| `list_threads` | Inbox threads for an owned instance |
| `mark_read` | Mark messages read. Administrators only |
| `pause_campaign` | Pause a sending campaign |
| `plan_calendar_slots` | Plan one or more calendar slots |
| `reschedule_slot` | Move a slot that has not been queued or sent |
| `search_messages` | Case-insensitive substring search on an owned instance |
| `send_message` | Any chat action, at once. Administrators only, and only with auto-send enabled. Requests are limited to 2 MB, so send larger files over REST |
| `set_presence` | Typing or recording indicator. Administrators only |
| `stage_send` | Stage outbound text as a draft unless auto-send is enabled |
| `submit_campaign_for_approval` | Submit a draft campaign after recipients and a sequence exist |
| `upsert_contact_notes` | Create or replace operator notes for a contact |

Copy-pasteable origin call (`tools/list`):

```bash
curl -sS -X POST http://127.0.0.1:8080/mcp \
  -H "Authorization: Bearer evr_YOUR_TOKEN" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -H "MCP-Protocol-Version: 2026-07-28" \
  -H "Mcp-Method: tools/list" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/list",
    "params": {
      "_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "curl", "version": "0.0.1" },
        "io.modelcontextprotocol/clientCapabilities": {}
      }
    }
  }'
```

Stage a draft send:

```bash
curl -sS -X POST http://127.0.0.1:8080/mcp \
  -H "Authorization: Bearer evr_YOUR_TOKEN" \
  -H "Content-Type: application/json" \
  -H "MCP-Protocol-Version: 2026-07-28" \
  -H "Mcp-Method: tools/call" \
  -H "Mcp-Name: stage_send" \
  -d '{
    "jsonrpc": "2.0",
    "id": 2,
    "method": "tools/call",
    "params": {
      "name": "stage_send",
      "arguments": {
        "instance_id": "INSTANCE_UUID",
        "to": "15551234567",
        "text": "Hello from Overseer"
      }
    }
  }'
```

Example MCP client JSON (HTTP transport against the origin):

```json
{
  "mcpServers": {
    "evolution": {
      "url": "http://127.0.0.1:8080/mcp",
      "headers": {
        "Authorization": "Bearer evr_YOUR_TOKEN",
        "MCP-Protocol-Version": "2026-07-28"
      }
    }
  }
}
```

Point the same client at the Worker URL after deploying `crates/mcp-worker`.
The Worker still requires the scoped bearer token; it injects
`X-Evolution-Service-Secret` on the upstream hop.

Campaign state machine (`crates/core/src/outreach.rs`):

`draft → approved → scheduled → sending → paused → completed`, with
`paused → sending` resume and `sending → completed` when the queue drains.

Calendar slot state machine (`crates/core/src/calendar.rs`):

`idea → drafted → approved → queued → sent | failed`. Drafted slots can
return to `idea`. Reschedule is allowed in `idea`, `drafted`, and
`approved`.

### Anti-ban and behavioral pattern engine

Constants below are taken from `crates/core/src/anti_ban.rs`,
`crates/core/src/outreach.rs`, and `crates/server/src/worker.rs`.

**Warm-up ramp.** See the T1–T4 table above. The worker consumes one send
from the warm-up-adjusted daily cap with `try_consume_daily_send`. The UTC
date key resets `sent_count` at midnight UTC.

**Burst-and-rest pacing** (`BurstRestConfig::default`):

| Constant | Default |
|---|---|
| `burst_min` | 2 |
| `burst_max` | 5 |
| `typing_ms_per_char` | 35 |
| `typing_ms_min` | 400 |
| `typing_ms_max` | 4,000 |
| `rest_ms_min` | 8,000 |
| `rest_ms_max` | 25,000 |

After `burst_target` sends (chosen in `2..=5`), the instance rests for
8–25 seconds. During a burst, each send waits a typing delay of
`chars * 35` ms, clamped to 400–4,000 ms. Pacing state is stored in
`instance_pacing_state`.

**Spintax.** Templates use `{a|b|c}` groups, including nested groups. The
choice is SHA-256 of `idempotency_key:group_index`, so retries of the same
job stay identical while different recipients/steps can diverge.
Idempotency keys are `tenant_id:recipient:step_id`.

**Content similarity.** Bodies are lowercased, punctuation-stripped, and
whitespace-collapsed. Jaccard similarity on the token sets blocks a send
when at least **3** bodies score **≥ 0.85**. The worker first compares the
candidate against the last **6 hours** of sends plus other queued bodies on
the same instance. `evaluate_pre_send` then re-checks content inside the
one-hour `PatternMatchConfig` window.

**Cadence regularity.** After at least **5** timestamps, a coefficient of
variation **≤ 0.08** on inter-arrival seconds pauses the instance
(`robotic send cadence detected`).

**Velocity spike.** Hourly baseline is the mean of non-empty buckets from
1–6 hours ago. A spike is flagged when baseline **≥ 4.0** and the current
hour count is **> 3.0 × baseline**.

**One-way outbound ratio.** Each successful send increments
`unreplied_outbound`. An inbound reply resets it to 0,
either from the webhook or through `POST /api/instances/{id}/inbound-replies`. When unreplied outbound
reaches `max_unreplied_outbound` (default **50**), the instance pauses
with reason `one-way outbound ratio exceeded`.

**Recipient opt-out and cooldown.** Opted-out recipients skip the job.
Cooldown defaults to **86,400** seconds since `last_outbound_at`. Inbox
replies lock when the contact is opted out or in cooldown.

**Quiet hours.** If both `quiet_hours_start` and `quiet_hours_end` are set
and differ, jobs defer while the local hour is inside the window. Windows
may wrap midnight (`22` → `7`).

**Disconnect / error circuit breaker.** If engine state is not `open`, the
worker trips the instance breaker (`instance disconnected`). Consecutive
send errors trip the breaker at `WORKER_ERROR_SPIKE_THRESHOLD` (default
**3**). An open breaker pauses the instance and any `sending` campaigns on
it. Resume is rejected until `POST /api/instances/{id}/breaker/reset`.

**Worker loop defaults:** poll every 500 ms and take up to 25 due jobs per
number. Each number sends in its own lane, so one that is slow, resting or
hung never holds up another. Claims older than 30 seconds are reclaimed.
Pause, breaker, parent state and opt-out are checked again in the statement
that commits a job to `sending`, so a kill-switch during the typing delay
stops the message and gives its daily cap back. Rests put the job back in the
queue. Engine calls time out after 30 seconds. A send with no confirmation,
or one left in `sending` after a crash, is marked failed and never repeated.
Set `WORKER_DISABLED=1` to skip spawning the worker.

**Schedules.** No job leaves before its campaign's `scheduled_at`. A step
waits `delay_secs` after the previous step was actually sent, and steps never
go out of order.

Pattern, cadence, or velocity blocks pause that instance only and append
`worker.pattern_pause`. Other numbers keep sending.

Rate-limit defaults stored per instance (`RateLimitDefaults`):

| Field | Default |
|---|---|
| `daily_cap` / `warmup_started_at` | unset: no limit |
| `min_recipient_cooldown_secs` | 86,400 |
| `max_unreplied_outbound` | 50 |
| `quiet_hours_start` / `quiet_hours_end` | unset |
| `jitter_ms_min` / `jitter_ms_max` | 250 / 1,500 |
| `timezone` | `UTC` |

`POST /api/instances/{id}/rate-limits` can update those stored fields.
The live worker delay path uses `BurstRestConfig`, not the stored jitter
pair.

### Embedded nine-view Overseer UI

The SPA is compiled from `ui/` and served from `/` plus client routes
(`/inbox`, `/automations`, `/approvals`, `/campaigns`, `/calendar`, `/safety`, `/access`,
`/audit`). Sign-in is a scoped bearer token stored in `localStorage`
(`overseer.token`). Dark/light mode persists as `overseer.theme`.
`Cmd+K` / `Ctrl+K` opens the view palette.

| View | Path | What it does |
|---|---|---|
| Fleet Overview | `/` | Connected numbers, warm-up caps, 24h heartbeat, QR pairing, pause/resume, breaker reset |
| Unified Inbox | `/inbox` | Threads across numbers, inbound messages, draft-gated replies, opt-out/cooldown lock |
| Automations | `/automations` | Rules on incoming messages, auto-send for each number |
| Approvals Queue | `/approvals` | Staged sends, submitted campaigns, drafted calendar slots, risk meters, approve / request-edit / reject |
| Outreach Campaigns | `/campaigns` | Create drafts, recipients, spintax sequences, submit / approve / schedule / pause / resume |
| Content Calendar | `/calendar` | Week and month slots, draft, approve, reschedule |
| Anti-Ban & Safety Console | `/safety` | Warm-up curve, quiet hours, one-way ratio, pattern alerts, kill-switch |
| Access / MCP / Webhooks | `/access` | Token issue/revoke, MCP connect snippets, webhook subscriptions, 24h secret rotation |
| Audit Log | `/audit` | Append-only events filtered by tenant, outcome, and action |

`ui/dist` is committed so `cargo build -p evolution-server` can embed the
SPA without a Node rebuild. Rebuild the UI after changing `ui/src`.
When the browser sends `Accept-Encoding: gzip`, the server gzip-compresses
embedded assets and reuses the compressed bytes from an in-process cache.

## Quickstart and deployment

### Prerequisites

- Rust toolchain meeting workspace `rust-version = "1.85"` (`rustfmt` and
  `clippy` for CI)
- Node.js and npm, only to rebuild `ui/`
- Python 3 and Docker, to run `./bench/real/run.sh`
- Optional: Wrangler, `wasm32-unknown-unknown`, and `worker-build` to deploy
  `crates/mcp-worker`
- Optional native engine: `libsqlite3-dev` and `pkg-config` (CI installs
  these for `--features native-whatsapp-rust`)

### Build and run locally

```bash
# Rebuild the embedded UI after changing ui/
(cd ui && npm ci && npm run build)

# Default: mock WhatsApp engine, SQLite file evolution.db, bind 127.0.0.1:8080
cargo run --release -p evolution-server
```

Native adapter (simulated transport unless `WHATSAPP_RUST_LIVE` is set):

```bash
WHATSAPP_ENGINE=whatsapp-rust \
  cargo run --release -p evolution-server --features native-whatsapp-rust
```

Live `whatsapp-rust` sessions:

```bash
WHATSAPP_ENGINE=whatsapp-rust \
WHATSAPP_RUST_LIVE=1 \
WHATSAPP_RUST_STORE_DIR=whatsapp-rust-sessions \
  cargo run --release -p evolution-server --features native-whatsapp-rust
```

`WHATSAPP_RUST_LIVE=1` without the Cargo feature fails at engine selection.
Accepted live values: `1`, `true`, `TRUE`, `yes`.

Proxy an existing Evolution API:

```bash
WHATSAPP_ENGINE=evolution \
EVOLUTION_BASE_URL=https://evolution.example \
EVOLUTION_API_KEY=... \
  cargo run --release -p evolution-server
```

Bootstrap an empty database:

```bash
BOOTSTRAP_SECRET=dev-bootstrap cargo run --release -p evolution-server

curl -sS -X POST http://127.0.0.1:8080/api/bootstrap \
  -H "Content-Type: application/json" \
  -d '{
    "secret": "dev-bootstrap",
    "organization_name": "Acme",
    "tenant_name": "Sales"
  }'
```

The response includes `overseer_token` and `tenant_token`. Paste the
Overseer token into the UI at `http://127.0.0.1:8080/`.

Health check: `GET /health` returns
`{"status":"ok","service":"evolution-server"}`.

### Environment variables

Verified from `crates/server/src/main.rs`, `crates/server/src/worker.rs`,
`crates/core/src/engine/mod.rs`, and `crates/core/src/engine/whatsapp_rust.rs`.
Tracing also honors `RUST_LOG` through `EnvFilter::from_default_env()`.

| Variable | Default | Purpose |
|---|---|---|
| `DATABASE_URL` | `sqlite:evolution.db?mode=rwc` | SQLite URL. File databases use WAL |
| `BIND_ADDR` | `127.0.0.1:8080` | Listen address |
| `WHATSAPP_ENGINE` | `mock` | `mock`, `evolution`, `whatsapp-rust`, or alias `native-whatsapp-rust` |
| `EVOLUTION_BASE_URL` | — | Required when `WHATSAPP_ENGINE=evolution` |
| `EVOLUTION_API_KEY` | — | Required when `WHATSAPP_ENGINE=evolution`; sent as the `apikey` header |
| `WHATSAPP_RUST_LIVE` | unset | `1` / `true` / `TRUE` / `yes` binds a live native session |
| `WHATSAPP_RUST_STORE_DIR` | `whatsapp-rust-sessions` | Directory for live native session databases |
| `BOOTSTRAP_SECRET` | unset | Enables `POST /api/bootstrap`, and setup in the browser, on an empty database |
| `MCP_SERVICE_SECRET` | unset | When set, `POST /mcp` requires `X-Evolution-Service-Secret` |
| `DATABASE_SYNCHRONOUS` | `normal` | `full` also survives a power cut, with slower writes |
| `WORKER_DISABLED` | unset | `1` skips the paced outbound worker |
| `WORKER_ERROR_SPIKE_THRESHOLD` | `3` | Consecutive send errors that open the per-instance circuit breaker |
| `RUST_LOG` | tracing default | Log filter for `tracing-subscriber` |

Cloudflare Worker (`crates/mcp-worker/wrangler.toml` and `src/lib.rs`):

| Name | Where | Purpose |
|---|---|---|
| `UPSTREAM_URL` | `[vars]` | HTTPS origin of `evolution-server` |
| `UPSTREAM_SERVICE_SECRET` | Wrangler secret (or var fallback) | Must match origin `MCP_SERVICE_SECRET` |

Benchmark knobs (`bench/real/run.py`): `BENCH_MESSAGES` (default 2000),
`BENCH_READS` (4000), `BENCH_CLIENTS` (32), `BENCH_REPEATS` (3) and
`BENCH_DISK` (folder for the SQLite file, default `~/.cache`).

Per-instance webhook secrets are rotated with
`POST /api/instances/{id}/webhook-secret`; they are not process env vars.

### Deploy the Cloudflare Worker

```bash
cd crates/mcp-worker
# Set UPSTREAM_URL in wrangler.toml [vars] to the HTTPS origin.
npx wrangler secret put UPSTREAM_SERVICE_SECRET
npx wrangler deploy
```

The origin must set `MCP_SERVICE_SECRET` to the same value. The Worker:

1. Accepts `POST /mcp` or `POST /`.
2. Requires `Authorization: Bearer …`.
3. Validates the token with `GET {UPSTREAM_URL}/api/me`.
4. Enforces `MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name`.
5. Forwards to `{UPSTREAM_URL}/mcp` with the original bearer token and
   `X-Evolution-Service-Secret`.

Check the crate without deploying:

```bash
rustup target add wasm32-unknown-unknown
cargo check --manifest-path crates/mcp-worker/Cargo.toml --target wasm32-unknown-unknown
```

### Tests and benchmarks

CI (`.github/workflows/ci.yml`) runs:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
rustup target add wasm32-unknown-unknown
cargo check --manifest-path crates/mcp-worker/Cargo.toml --target wasm32-unknown-unknown
cargo clippy -p evolution-core -p evolution-server --features native-whatsapp-rust --all-targets -- -D warnings
cargo test -p evolution-core --features native-whatsapp-rust
```

`cargo test --workspace` does not rebuild `ui/`; keep `ui/dist/index.html`
present (`crates/server/build.rs` panics if it is missing).

```bash
./bench/real/run.sh           # about six minutes, needs Docker
./bench/real/run.sh --quick   # evolution-rust only, against the last recorded run
```

This builds the release binary, runs the official Evolution API 2.3.7 image
with Postgres, puts the same load on both, and writes
`bench/real/results.md` and `bench/real/results.json`.

## REST API and webhook reference

Authenticated routes require `Authorization: Bearer evr_…`. Public routes
are `GET /health`, `GET /api/bootstrap`, `POST /api/bootstrap` (when
`BOOTSTRAP_SECRET` is set),
and `POST /webhooks/evolution/{instance_id}`.

Error bodies are `{ "error": "<code>", "message": "<text>" }` with codes
`unauthorized`, `forbidden`, `not_found`, `invalid_request`, `conflict`,
`engine_error`, `internal`.

### Fleet / instances

| Method | Path | Notes |
|---|---|---|
| `GET` | `/api/me` | Token id and scope |
| `GET` | `/api/organization` | Caller's organization |
| `GET` `POST` | `/api/tenants` | List / create tenants |
| `GET` | `/api/tenants/{tenant_id}` | One tenant |
| `GET` `POST` | `/api/tenants/{tenant_id}/instances` | List / create (`name`, `engine_name`) |
| `GET` `POST` | `/api/instances` | List visible instances; `POST` pairs a number (`name`, optional `engine_name`, `tenant_id`). The engine is the server's own, from `WHATSAPP_ENGINE` |
| `GET` | `/api/instances/{instance_id}` | Instance record |
| `GET` | `/api/instances/{instance_id}/status` | Engine connection state |
| `GET` | `/api/instances/{instance_id}/qr` | Pairing QR / code |
| `POST` | `/api/instances/{instance_id}/pairing-code` | `{ "phone": "+234…" }` returns a code to type on the phone. Administrators only |
| `GET` | `/api/instances/{instance_id}/chats` | Engine chat list |
| `GET` | `/api/instances/{instance_id}/messages?chat_id=` | Engine messages |
| `POST` | `/api/instances/{instance_id}/messages` | Live text send (`to`, `text`); InstanceAgent forbidden |
| `POST` | `/api/instances/{instance_id}/actions` | Send or change anything else (`to`, `action`), see below. Administrators only |
| `POST` | `/api/instances/{instance_id}/read` | Mark up to 100 messages read (`chat_id`, `messages`). Administrators only |
| `POST` | `/api/instances/{instance_id}/presence` | `presence`: `typing`, `recording` or `paused`. Administrators only |
| `POST` | `/api/instances/{instance_id}/numbers` | Which of up to 50 `numbers` are on WhatsApp. Administrators only |
| `GET` | `/api/instances/{instance_id}/groups` | Groups the number is in |
| `GET` | `/api/fleet/status` | Map of instance id → engine status |
| `GET` | `/api/fleet/overview` | Fleet health, warm-up, breakers, approval counts |
| `POST` | `/api/fleet/kill-switch` | `{ "paused": bool, "instance_id"?: uuid }` |
| `POST` | `/api/instances/{instance_id}/pause` | Operator pause |
| `POST` | `/api/instances/{instance_id}/resume` | Resume if breaker is closed |
| `POST` | `/api/instances/{instance_id}/breaker/reset` | Close breaker and unpause |
| `GET` | `/api/instances/{instance_id}/heartbeat` | 24 hourly send buckets |
| `GET` `POST` `PATCH` | `/api/instances/{instance_id}/rate-limits` | Read / configure / patch caps, quiet hours, timezone |

#### Chat actions

`action.type` picks what happens. All of them work on every engine:

| `type` | Fields |
|---|---|
| `text` | `text` |
| `reply` | `text`, `to` (the message answered), `quoted_text` |
| `media` | `kind` (`image`, `video`, `audio`, `voice`, `document`, `sticker`), `mimetype`, `data` (base64, up to 16 MB), `caption`, `file_name` |
| `location` | `latitude`, `longitude`, `name`, `address` |
| `contact` | `name`, `phone` |
| `poll` | `question`, `options` (2 to 12), `choices` |
| `reaction` | `message`, `emoji` (empty removes it) |
| `edit` | `message_id`, `text` |
| `delete` | `message`; deletes for everyone |

A message is named by `{ "id", "from_me", "participant" }`; `participant` is
its author, needed in groups.

```bash
curl -sS -X POST http://127.0.0.1:8080/api/instances/$INSTANCE/actions \
  -H "Authorization: Bearer evr_YOUR_TOKEN" -H "Content-Type: application/json" \
  -d '{"to":"+234 801 234 5678","action":{"type":"poll","question":"When?","options":["Mon","Tue"]}}'
```

A paused number, a tripped breaker or an opted-out contact refuses every
direct send with `409`, over REST and MCP. Deleting a message still works.
An opt-out holds however the number is written (`+234 801…`, `234801…`,
`234801…@s.whatsapp.net`).

### Inbox and approvals

| Method | Path | Notes |
|---|---|---|
| `GET` | `/api/inbound-messages` | Optional `tenant_id`, `instance_id`, `chat_id`, `limit`, `before` |
| `GET` | `/api/inbound-messages/{message_id}/media` | The file of a received message, up to 16 MB |
| `POST` | `/api/instances/{instance_id}/stage-send` | Draft outbound (`to`, `text`); InstanceAgent allowed |
| `GET` | `/api/instances/{instance_id}/recipient-state?recipient=` | Opt-out and cooldown |
| `POST` | `/api/instances/{instance_id}/inbound-replies` | Reset unreplied outbound counter (not with a token for one number) |
| `POST` | `/api/tenants/{tenant_id}/recipient-suppressions` | Opt out a recipient |
| `GET` | `/api/approvals` | Unified draft queue |
| `GET` | `/api/approvals/{approval_id}` | Detail, spintax preview, risk meters |
| `POST` | `/api/approvals/{approval_id}/approve` | Admin only |
| `POST` | `/api/approvals/{approval_id}/reject` | Admin only |
| `POST` | `/api/approvals/{approval_id}/request-edit` | `{ "note": "…" }` |

Inbound messages, deliveries and audit logs come newest first, 100 rows at a
time and never more than 500. For the next page, pass the last row's id as
`before`.

### Outreach and calendar

| Method | Path | Notes |
|---|---|---|
| `GET` `POST` | `/api/campaigns` | List / create (`instance_id`, `name`, optional `tenant_id`) |
| `GET` | `/api/campaigns/{campaign_id}` | Campaign plus recipients and steps |
| `POST` | `/api/campaigns/{campaign_id}/recipients` | `{ "recipients": ["…"] }` |
| `POST` | `/api/campaigns/{campaign_id}/sequence` | `{ "steps": [{ "body", "delay_secs" }] }` |
| `POST` | `/api/campaigns/{campaign_id}/submit` | Submit draft for approval |
| `POST` | `/api/campaigns/{campaign_id}/approve` | Approve submitted draft |
| `POST` | `/api/campaigns/{campaign_id}/schedule` | `{ "scheduled_at"?: RFC3339 }` and enqueue jobs |
| `POST` | `/api/campaigns/{campaign_id}/pause` | Pause a sending campaign |
| `POST` | `/api/campaigns/{campaign_id}/resume` | Resume a paused campaign |
| `GET` | `/api/calendar` | Optional `tenant_id`, `from`, `to` |
| `POST` | `/api/calendar/slots` | Plan slots |
| `POST` | `/api/calendar/slots/{slot_id}/draft` | `{ "body": "…" }` |
| `POST` | `/api/calendar/slots/{slot_id}/approve` | Approve a drafted slot and enqueue its outbound job |
| `POST` | `/api/calendar/slots/{slot_id}/reschedule` | `{ "scheduled_at": RFC3339 }` |

A received message says what it is in `kind`: `text`, `image`, `video`,
`audio`, `voice`, `document`, `sticker`, `location`, `contact`, `poll`,
`reaction` or `other`. A file adds `media`, with the `mimetype`, `size`,
`file_name` and `view_once` its sender gave. A caption is the message's `text`,
so automation rules see it. Messages stored before this version have neither.

The file is not stored. It is fetched from WhatsApp, or from Evolution API,
when somebody asks. WhatsApp deletes its copy after some weeks; the native
engine then asks the phone to upload it again, which works while the phone is
online and still has the file. View-once files are never fetched. The sender
picks the type of a file, so anything but common pictures, sound, video and PDF
is served as `application/octet-stream`.

Leave **Webhook Base64** off in Evolution API. It puts the whole file in the
webhook, and a webhook over 2 MB is refused.

### Automations

| Method | Path | Notes |
|---|---|---|
| `GET` `POST` | `/api/automations` | List / create. An Overseer token names the `tenant_id` |
| `GET` `PUT` `DELETE` | `/api/automations/{rule_id}` | Read / replace / delete |
| `GET` `PUT` | `/api/instances/{instance_id}/auto-send` | `{ "enabled": true }` lets rule replies and administrator MCP sends skip approval |

Administrators only, except reading the auto-send flag. A tenant can have
100 rules.

```json
{
  "name": "Closed",
  "instance_id": null,
  "when": [{ "type": "out_of_hours", "open": 9, "close": 17,
             "timezone": "Africa/Lagos", "days": ["mon", "tue", "wed", "thu", "fri"] }],
  "then": [{ "type": "reply", "text": "We open at nine." }]
}
```

Every entry in `when` must hold:

| `type` | Fields |
|---|---|
| `keyword` | `words`; matches whole words or phrases, ignoring case. `whole_message` for STOP |
| `regex` | `pattern` |
| `first_contact` | none; nothing was sent or received in the chat before |
| `out_of_hours` | `open`, `close` (hours, 0 to 23), `timezone`, `days` (empty is every day) |

| `then` | Fields |
|---|---|
| `reply` | `text`; sent word for word |
| `opt_out` | none; runs before any reply |
| `note` | `text`; added to the contact's notes |
| `notify` | `subscription_id`; an `automation.matched` event for that subscriber |

A reply is a draft unless auto-send is on. It stays a draft when the number is
paused or the message is over ten minutes old. A sent one goes through the
outbound worker, so it waits for quiet hours to end. No reply is written when
the contact opted out, is in cooldown (counted from your last message,
whoever wrote it), or already has an automatic reply waiting.

Rules never see your own messages, groups or broadcasts. A chat gets at most
three automatic replies in 24 hours, even with no cooldown, so two bots
cannot keep each other talking. Each message is acted on once: it is queued
in the transaction that stores it, and everything the rules do commits with
its removal. Every action, and every reply held back, is in the audit log as
`automation.run`.

### Access, tokens, webhooks

| Method | Path | Notes |
|---|---|---|
| `GET` `POST` | `/api/tokens` | List metadata / issue (`scope`, optional `tenant_id`, `instance_id`, `name`, `expires_at`) |
| `POST` | `/api/tokens/{token_id}/revoke` | Revoke and evict auth cache |
| `GET` `POST` | `/api/webhooks/subscriptions` | Tenant subscriber URLs (`http://` or `https://`) |
| `GET` | `/api/webhooks/deliveries` | Deliveries with status, attempts and last error. Optional `tenant_id`, `limit`, `before` |
| `POST` | `/api/instances/{instance_id}/webhook-secret` | Rotate; optional `{ "grace_hours": 24 }` |
| `POST` | `/webhooks/evolution/{instance_id}` | Inbound Evolution events; HMAC or shared secret |
| `GET` | `/api/bootstrap` | Public. `{ "needs_setup": true }` until the first organization exists |
| `POST` | `/api/bootstrap` | Empty-database init |

Inbound handler behavior: authenticate the instance, ignore events other
than `messages.upsert` / `messages_upsert`, parse the JSON, short-circuit duplicates from the in-memory ring when
possible, insert unique `(instance_id, provider_message_id)` rows through
the durable write coalescer, and queue one delivery per tenant subscription
in the same transaction.

Deliveries POST a normalized `messages.upsert` payload, or an
`automation.matched` one when a rule notifies the subscriber. Each subscriber has
its own lane, so a slow one delays only itself. A failed delivery is retried
after 5 s, 30 s, 2 min, 10 min, 1 h and 6 h, then marked `failed`. Delivery
is at least once: a repeat carries the same `id`, so receivers should drop
an `id` they have already handled.

### Audit

| Method | Path | Notes |
|---|---|---|
| `GET` | `/api/audit-logs` | Optional `tenant_id`, `outcome`, `action`, `instance_id`, `limit`, `before` |

### MCP

| Method | Path | Notes |
|---|---|---|
| `POST` | `/mcp` | JSON-RPC (`/mcp/` accepted) |
| `GET` | `/mcp` | 405 Method Not Allowed |

## Measured performance benchmarks

2026-12-29, 32 clients, 2000 messages and 4000 reads per round, median of 3 rounds. Regenerate with `bench/real/run.sh`.

| Measure | Evolution API, best of 8 runs | evolution-rust | Times better | evolution-rust, power-cut safe | Times better |
|---|---:|---:|---:|---:|---:|
| Messages stored per second | 65.77 | 2,872.13 | 43.7x | 1,026.48 | 15.6x |
| CPU per stored message (ms) | 70.91 | 0.45 | 157.0x | 0.76 | 93.8x |
| Webhook reply, typical (ms) | 479.51 | 10.18 | 47.1x | 29.86 | 16.1x |
| Webhook reply p99 (ms) | 800.19 | 21.75 | 36.8x | 55.40 | 14.4x |
| Status reads per second | 2,808.49 | 46,735.65 | 16.6x | 38,957.68 | 13.9x |
| CPU per status read (ms) | 0.97 | 0.06 | 16.6x | 0.08 | 12.9x |
| Status read, typical (ms) | 6.77 | 0.55 | 12.3x | 0.65 | 10.4x |
| Status read p99 (ms) | 44.83 | 2.70 | 16.6x | 3.42 | 13.1x |
| Status read, one client, typical (ms) | 0.54 | 0.10 | 5.3x | 0.17 | 3.1x |
| Status reads per second, 256 clients | 4,527.15 | 48,561.45 | 10.7x | 58,108.76 | 12.8x |
| Status read p99, 256 clients (ms) | 118.47 | 16.84 | 7.0x | 15.09 | 7.9x |
| Sends accepted per second | 331.81 | 5,227.91 | 15.8x | 1,138.68 | 3.4x |
| CPU per send (ms) | 6.30 | 0.43 | 14.7x | 0.87 | 7.3x |
| Send, typical (ms) | 94.53 | 4.83 | 19.6x | 25.33 | 3.7x |
| Send p99 (ms) | 210.04 | 24.13 | 8.7x | 53.78 | 3.9x |
| Memory when idle (MB) | 237.63 | 2.97 | 80.1x | 2.97 | 80.1x |
| Memory after load (MB) | 383.60 | 62.58 | 6.1x | 63.21 | 6.1x |
| CPU when idle (% of one core) | 0.04 | 1.10 | 0.0x | 1.74 | 0.0x |
| Database growth per message (KB) | 0.34 | 1.10 | 0.3x | 1.10 | 0.3x |
| Start-up (s) | 8.18 | 0.49 | 16.8x | 0.46 | 17.9x |
| Images to download and keep (MB) | 2,227.56 | 82.15 | 27.1x | 82.15 | 27.1x |

Measured on a laptop running on battery. Two rows are worse than Evolution API's,
and #46 tracks them: idle CPU and disk per message.

### What each side did

- Neither side was connected to WhatsApp. Real sends are paced by WhatsApp and by the anti-ban rules,
  so send throughput here is server overhead, not messages you could safely send.
- Evolution API stores the message, contact and chat in Postgres, and replies to the webhook before it
  has stored them. evolution-rust checks the sender's secret, stores the message in SQLite and replies
  after commit. Stored-per-second waits for the rows on both sides.
- For a send, Evolution API stores the message and evolution-rust stores an audit entry.
- By default evolution-rust survives a process crash, but a power cut can lose about the last second.
  Postgres's defaults survive both, so the power-cut-safe column (`DATABASE_SYNCHRONOUS=full`) is the
  like-for-like comparison.
- Evolution API's column takes its best figure from every recorded run, because its results moved a lot
  between runs on this machine. evolution-rust's columns are the latest run only.
- The load generator runs on the same machine and takes CPU from both sides, which holds the faster one
  back most. CPU per request does not depend on it, so it is the steadier comparison.
- evolution-rust gets 10 times as many reads and sends per round, so that a round lasts long enough to
  time. More requests also means more memory in use at the end.
- Both sides run as Docker containers on the host's network, and the kernel counts CPU and memory the
  same way for each: unshared and shared memory, no file cache. Start-up includes Docker's own time.
- Database growth is Postgres's or SQLite's own size, without their write-ahead logs.
- Evolution API carries more features in its image; size compares what you must deploy.

## Roadmap / planned extras

These items are follow-on work. They are not implemented as finished
product surfaces on `main`.

- **Native `whatsapp-rust` on a real number.** The native engine pairs by QR
  or phone number, stores incoming messages before it acknowledges them, and
  sends every chat action. No long run against a real number has been
  recorded, and no file has been downloaded from one yet (#32).
- **A plugin layer.** Rules act on incoming messages and webhooks carry them
  to other services, but there is no registry for code that runs inside the
  process.

## Persistence notes

`Store::connect` opens a dedicated single-writer SQLite pool (one
connection) and a read-only WAL reader pool (four connections). File
databases enable WAL, foreign keys, a 5-second busy timeout,
`synchronous = NORMAL`, an 8 MB cache, in-memory temp storage, and a
32 MiB mmap. In-memory SQLite shares the writer pool because private
`:memory:` databases are per-connection. Inbound webhook inserts and
audit-log appends go through a durable group-commit write coalescer:
callers wait until `COMMIT`. A process crash loses nothing that was
acknowledged; a power cut can lose about the last second. Set
`DATABASE_SYNCHRONOUS=full` to survive that too, at the cost shown in the
benchmark. Duplicate inbound webhooks can short-circuit
from an in-memory ring (`INBOUND_DEDUP_CAPACITY` = 4096);
`UNIQUE(instance_id, provider_message_id)` remains the durable source of
truth. Migrations live in `crates/core/migrations/` and run automatically
at startup.

## Engine adapters

`WhatsAppEngine` methods: `instance_status`, `list_chats`, `get_messages`,
`send_text`, `perform` (every chat action), `mark_read`, `set_presence`,
`check_numbers`, `list_groups`, `fetch_media`, `pairing_qr` and
`pairing_code`. One suite,
`crates/core/tests/engine_conformance.rs`, runs against all three engines.

| Engine | Selection | Behavior |
|---|---|---|
| `MockEngine` | `WHATSAPP_ENGINE=mock` (default) | In-memory instances, chats, and messages |
| `EvolutionAdapter` | `WHATSAPP_ENGINE=evolution` | Evolution API v2.3.7 REST: connection state, find chats, find messages, every chat action, connect/QR |
| `WhatsappRustEngine` | `WHATSAPP_ENGINE=whatsapp-rust` | Simulated transport by default; live crate with the Cargo feature and `WHATSAPP_RUST_LIVE` |

Callers pass the engine-native instance name only after the control plane
has resolved ownership.

With the live native engine, a message is acknowledged to WhatsApp only after
it is committed here, so a crash or a full disk means WhatsApp sends it again,
not that it is lost. When the phone unlinks a session, its files are renamed to
`{engine_name}.unlinked-{time}.db` on the next pairing request and a new device
is created.
