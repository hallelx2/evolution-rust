# evolution-rust

Multi-tenant WhatsApp control plane in Rust, embedded Overseer UI, and a
stateless MCP server for Evolution API.

## Layout

| Path | Role |
|---|---|
| `crates/core` | Domain types, SQLite store, scoped repositories, `WhatsAppEngine` |
| `crates/server` | HTTP API, bearer auth, tenant isolation, audit log |
| `crates/mcp-worker` | Placeholder for Slice 2 (stateless MCP + Cloudflare Worker) |
| `ui/` | Overseer UI compiled into `crates/server` via `rust-embed` |
| `bench/` | Placeholder for Slice 5 (benchmark harness) |

## Run

```bash
# Rebuild the embedded UI after changing ui/
(cd ui && npm ci && npm run build)
cargo run -p evolution-server
```

The release binary serves the Overseer SPA on `/`, REST on `/api/*`, and inbound
Evolution webhooks on `/webhooks/evolution/{instance_id}`.

Environment:

- `DATABASE_URL` — SQLite URL (default `sqlite:evolution.db?mode=rwc`)
- `BIND_ADDR` — listen address (default `127.0.0.1:8080`)
- `WHATSAPP_ENGINE` — `mock` (default) or `evolution`
- `EVOLUTION_BASE_URL` / `EVOLUTION_API_KEY` — required when `WHATSAPP_ENGINE=evolution`
- `BOOTSTRAP_SECRET` — optional; enables `POST /api/bootstrap` on an empty database
- Per-instance webhook secrets are rotated with `POST /api/instances/{id}/webhook-secret`

## Test

```bash
(cd ui && npm ci && npm run build)
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p evolution-server
```
