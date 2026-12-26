# mcp-worker

Cloudflare Worker (`workers-rs`) that fronts the stateless MCP `2026-07-28`
server.

The Worker:

1. Requires a scoped `Authorization: Bearer` token.
2. Validates that token at the edge by calling `GET {UPSTREAM_URL}/api/me`.
3. Enforces `Mcp-Method` / `Mcp-Name` (and `MCP-Protocol-Version`) against the
   JSON-RPC body.
4. Forwards the POST to `{UPSTREAM_URL}/mcp` with the original bearer token and
   `X-Evolution-Service-Secret: {UPSTREAM_SERVICE_SECRET}`.

This crate is excluded from the default host workspace so
`cargo test --workspace` stays native. Check it with:

```bash
rustup target add wasm32-unknown-unknown
cargo check --manifest-path crates/mcp-worker/Cargo.toml --target wasm32-unknown-unknown
```

Configure secrets with Wrangler; do not commit them:

```bash
npx wrangler secret put UPSTREAM_SERVICE_SECRET
```

Set `UPSTREAM_URL` in `wrangler.toml` `[vars]` to the HTTPS origin of
`evolution-server`. The origin must also set `MCP_SERVICE_SECRET` to the same
value as `UPSTREAM_SERVICE_SECRET`.
