# evolution-rust

Multi-tenant WhatsApp control plane in Rust, embedded Overseer UI, and a
stateless MCP server for Evolution API.

## Layout

| Path | Role |
|---|---|
| `crates/core` | Domain types, SQLite store, scoped repositories, `WhatsAppEngine` |
| `crates/server` | HTTP API, bearer auth, tenant isolation, audit log, `/mcp`, webhooks |
| `crates/mcp-worker` | Cloudflare Worker edge proxy for stateless MCP |
| `ui/` | Overseer UI compiled into `crates/server` via `rust-embed` |
| `bench/` | Reproducible Rust vs Node benchmark harness |

## Run

```bash
# Rebuild the embedded UI after changing ui/
(cd ui && npm ci && npm run build)
cargo run -p evolution-server
```

The release binary serves the Overseer SPA on `/`, REST on `/api/*`, MCP on
`/mcp`, and inbound Evolution webhooks on `/webhooks/evolution/{instance_id}`.

Environment:

- `DATABASE_URL` — SQLite URL (default `sqlite:evolution.db?mode=rwc`)
- `BIND_ADDR` — listen address (default `127.0.0.1:8080`)
- `WHATSAPP_ENGINE` — `mock` (default), `evolution`, or `whatsapp-rust`
- `EVOLUTION_BASE_URL` / `EVOLUTION_API_KEY` — required when `WHATSAPP_ENGINE=evolution`
- `WHATSAPP_RUST_LIVE` — set to `1` with `--features native-whatsapp-rust` to bind a live `whatsapp-rust` session; otherwise the native engine uses an in-process simulated transport
- `WHATSAPP_RUST_STORE_DIR` — session directory for live native instances (default `whatsapp-rust-sessions`)
- `BOOTSTRAP_SECRET` — optional; enables `POST /api/bootstrap` on an empty database
- `MCP_SERVICE_SECRET` — optional; when set, `POST /mcp` also requires `X-Evolution-Service-Secret`
- `WORKER_DISABLED` — set to `1` to skip the paced outbound worker
- `WORKER_ERROR_SPIKE_THRESHOLD` — consecutive send errors that open the per-instance circuit breaker (default `3`)
- Per-instance webhook secrets are rotated with `POST /api/instances/{id}/webhook-secret`

MCP clients POST JSON-RPC to `/mcp` with a scoped bearer token. Direct origin
access can omit the service secret; the Cloudflare Worker always sends it.

## Test

```bash
(cd ui && npm ci && npm run build)
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --manifest-path crates/mcp-worker/Cargo.toml --target wasm32-unknown-unknown
cargo build --release -p evolution-server
```

Native live binding (optional):

```bash
cargo test -p evolution-core --features native-whatsapp-rust
cargo clippy -p evolution-core --features native-whatsapp-rust --all-targets -- -D warnings
```

Benchmarks:

```bash
./bench/run.sh
```
