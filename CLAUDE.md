# evolution-rust

Multi-tenant WhatsApp control plane in Rust, embedded Overseer UI, and a
stateless MCP server for Evolution API.

## GitHub board

- Tracker: GitHub Issues on `hallelx2/evolution-rust`.
- Issues live on `hallelx2/evolution-rust`. Slices: `#1` workspace/auth/engine,
  `#2` MCP, `#3` campaigns, `#4` Overseer UI, `#5` native engine + bench.
- One branch per issue. Never commit to `main`.
- Branches: `cursor/<descriptive-name>-983d` for cloud agents, or
  `<user>/<issue>-<short-title>` locally.
- Conventional Commits (`feat`, `fix`, `chore`, `ci`, `docs`, `test`,
  `refactor`). Subject is imperative, lowercase, no trailing period.
- PR bodies close issues with `Closes #<issue>`.
- Every PR includes `## Proof` with actual command/test output and
  `## Invariant review` auditing tenant isolation, token handling, and error
  paths.
- CI: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  and `cargo test --workspace`.

Set `"tracker": "github"` so shipping rules apply in this repo.

## Invariants

- Zero unscoped tenant reads or writes: handlers resolve `InstanceId` (or
  tenant/org IDs) against the caller's `AuthScope` before any engine call.
- Bearer tokens are stored only as SHA-256 hashes and never logged.
- Mutating API calls append an `AuditLog` row. Audit rows are never updated or
  deleted.
