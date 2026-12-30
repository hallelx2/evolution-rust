# Contributing

Issues marked
[good first issue](https://github.com/hallelx2/evolution-rust/labels/good%20first%20issue)
are small and say what to change and how to know it is done. For anything large,
open an issue first. Say on the issue that you are taking it.

## Set up

You need Rust 1.85 or newer, and Node.js only if you change the web page.

```bash
git clone https://github.com/hallelx2/evolution-rust && cd evolution-rust
BOOTSTRAP_SECRET=dev cargo run -p evolution-server
```

Open <http://127.0.0.1:8080> and set it up with the secret `dev`. WhatsApp is
simulated, so you need no phone and cannot message anyone by mistake.

| Where | What |
|---|---|
| `crates/core` | Storage, sending rules, automations and the WhatsApp engines |
| `crates/server` | The REST API, MCP, webhooks and background loops |
| `ui/src/views` | One file per page |
| `docs/reference.md` | How it all works, and every endpoint |

## Before you open a pull request

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

After changing `ui/src`, run `npm ci && npm run build` in `ui/` and commit
`ui/dist`, because the server embeds it.

In the pull request:

- Write `Closes #` and the issue number.
- Add `## Proof`: the commands you ran and what they printed. A fix comes with a
  test that fails without it.
- Add `## Invariant review`: what could go wrong with retries, simultaneous
  requests or another team's token, and why it does not.

## Rules the code keeps

- Every read and write is checked against the caller's token first. A team never
  sees another team's data.
- Tokens are stored only as hashes and never logged.
- Whatever changes something writes an audit entry. Audit entries are never
  changed or deleted.
- A message that may have been sent is never sent again.
- Migrations are only added, never edited: people have already run them.

Never put real phone numbers, messages, tokens or session files in an issue, a
test or a screenshot. Report security problems
[privately](https://github.com/hallelx2/evolution-rust/security/advisories/new).
