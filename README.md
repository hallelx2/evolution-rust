# evolution-rust

Multi-tenant WhatsApp control plane in Rust, embedded Overseer UI, and a
stateless MCP server for Evolution API.

## Layout

| Path | Role |
|---|---|
| `crates/core` | Domain types, SQLite store, scoped repositories, `WhatsAppEngine` |
| `crates/server` | HTTP API, bearer auth, tenant isolation, audit log |
| `crates/mcp-worker` | Placeholder for Slice 2 (stateless MCP + Cloudflare Worker) |
| `ui/` | Placeholder for Slice 4 (embedded Overseer UI) |
| `bench/` | Reproducible Rust vs Node benchmark harness |

## Run

```bash
cargo run -p evolution-server
```

Environment:

- `DATABASE_URL` — SQLite URL (default `sqlite:evolution.db?mode=rwc`)
- `BIND_ADDR` — listen address (default `127.0.0.1:8080`)
- `WHATSAPP_ENGINE` — `mock` (default), `evolution`, or `whatsapp-rust`
- `EVOLUTION_BASE_URL` / `EVOLUTION_API_KEY` — required when `WHATSAPP_ENGINE=evolution`
- `WHATSAPP_RUST_LIVE` — set to `1` with `--features native-whatsapp-rust` to bind a live `whatsapp-rust` session; otherwise the native engine uses an in-process simulated transport
- `WHATSAPP_RUST_STORE_DIR` — session directory for live native instances (default `whatsapp-rust-sessions`)
- `BOOTSTRAP_SECRET` — optional; enables `POST /api/bootstrap` on an empty database

## Test

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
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
