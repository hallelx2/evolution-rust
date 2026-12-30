# evolution-rust

**A self-hosted WhatsApp server in one small program.** Link your numbers by QR
code, then read, reply, automate and schedule from a web page, a REST API, or an
AI agent over MCP.

One container, no Postgres and no Redis. It uses about 3 MB of memory when idle, and
used about 12 MB with one real number linked. It connects to WhatsApp itself, or sits in front of an
[Evolution API](https://github.com/EvolutionAPI/evolution-api) you already run.

![The Fleet page, with two linked numbers](docs/fleet.png)

> [!WARNING]
> This uses WhatsApp's linked-device connection through an unofficial client.
> WhatsApp can restrict or ban numbers that automate, whatever the software. Start
> with a spare number, message people who expect to hear from you, and use Meta's
> official Business API if losing the number would hurt.

## Start it

You need Docker, on amd64 or arm64.

```bash
mkdir evolution && cd evolution
curl -fsSLO https://raw.githubusercontent.com/hallelx2/evolution-rust/main/compose.yaml
echo "BOOTSTRAP_SECRET=$(openssl rand -hex 24)" >> .env
docker compose up -d
```

1. Open <http://localhost:8080>. A new server opens on its setup page.
2. Paste the secret from `.env`, and name your organisation and first team.
3. Save the token it shows. It starts with `evr_`, is shown once, and is how you sign in.
4. Choose **Pair number**, give it a name, and scan the QR code from WhatsApp:
   **Settings → Linked devices → Link a device**.
5. A new number has no daily limit. Set one on the **Safety** page, and turn on
   the warm-up if the number is new to sending.

Only your own machine can reach it. Before opening it to the internet, put an
HTTPS proxy (Caddy, nginx, a tunnel) in front.

To look around without WhatsApp, start a throwaway copy and use `try-it` as the secret:

```bash
docker run --rm -p 127.0.0.1:8080:8080 -e WHATSAPP_ENGINE=mock -e BOOTSTRAP_SECRET=try-it \
  ghcr.io/hallelx2/evolution-rust:latest
```

## What it does

- **Many numbers, many teams.** Each team sees only its own numbers. Tokens
  cover the whole organisation, one team, or one number.
- **An inbox** for every number, with files fetched from WhatsApp on demand.
- **Everything you send:** text, replies, media, polls, locations, contacts,
  reactions, edits and deletes.
- **Automations:** reply, add a note, opt out or notify on keywords, first contact or
  out-of-hours messages.
- **Campaigns and a calendar**, with templates, steps and scheduling.
- **Approvals.** What an agent or a rule writes waits for a person.
  You can let rules reply by themselves, one number at a time.
- **Sending rules.** A daily limit, a warm-up, opt-outs and one switch that stops
  everything cover every message. Campaigns, approved and automatic messages also
  keep quiet hours, wait between messages to the same person, and pause when
  nobody replies.
- **Signed webhooks** in, retried webhooks out, and an audit log that cannot be edited.

![The Inbox](docs/inbox.png)

## Use it from an AI agent

The server speaks MCP over HTTP at `/mcp`. Create a token for one number on the
**Access** page and add it to your client:

```json
{
  "mcpServers": {
    "whatsapp": {
      "url": "http://127.0.0.1:8080/mcp",
      "headers": {
        "Authorization": "Bearer evr_YOUR_TOKEN",
        "MCP-Protocol-Version": "2026-07-28"
      }
    }
  }
}
```

An agent with that token can read its number's chats and draft messages. It
cannot send without approval or change the number's limits.
[All tools](docs/reference.md#human-in-the-loop-approvals-and-ai-native-mcp-2026-07-28).

## Use it over REST

```bash
curl -X POST http://localhost:8080/api/instances/$INSTANCE/messages \
  -H "Authorization: Bearer evr_YOUR_TOKEN" -H "Content-Type: application/json" \
  -d '{"to": "+15551234567", "text": "Hello"}'
```

This needs a team or organisation token and sends at once. It respects pause,
opt-outs and the daily limit, but not quiet hours.
[Every endpoint](docs/reference.md#rest-api-and-webhooks).

## Against Evolution API

Both ran as containers on the same laptop, with Evolution API 2.3.7 on Postgres.
Its column is the best result it managed in any of 11 runs. Ours is the latest
run, in the mode the compose file uses, where stored messages survive a power cut.

| | Evolution API | evolution-rust | |
|---|---:|---:|---|
| Memory when idle | 237 MB | 3 MB | **79x less** |
| CPU per stored message | 71 ms | 0.9 ms | **78x less** |
| Images on disk | 2,228 MB | 82 MB | **27x less** |
| Start-up | 8.2 s | 0.5 s | **18x faster** |
| Webhook reply, typical | 480 ms | 35 ms | **14x faster** |
| Messages stored per second | 66 | 829 | **12x more** |
| Status reads per second | 4,525 | 32,000 | **7x more** |
| Memory after load | 317 MB | 67 MB | **5x less** |
| Sends accepted per second | 332 | 1,067 | **3x more** |
| Database growth per message | 0.33 KB | 1.1 KB | 3x worse |
| CPU when idle, % of one core | 0.04 to 1.5 | 0.5 to 1.7 | usually worse |

Neither was connected to WhatsApp, so this is the cost of the server, not how fast
you can safely send. For status reads we measured with two tools and show Evolution
API's best and our worst. The last two rows are being worked on
([#46](https://github.com/hallelx2/evolution-rust/issues/46)).
[Full results and method](bench/real/results.md); `./bench/real/run.sh` repeats them.

## Run it

| | |
|---|---|
| **Your data** | The `/data` volume: messages, tokens and WhatsApp sessions. Anyone with a copy can use your number. `docker compose down -v` deletes it. |
| **Back up** | `docker compose stop`, then `docker run --rm -v evolution_evolution-data:/data:ro -v "$PWD":/backup alpine tar czf /backup/evolution.tgz -C /data .`, then `docker compose start`. The volume is named after your folder; `docker volume ls` shows it. |
| **Update** | Back up, then `docker compose pull && docker compose up -d`. There is no downgrade. |
| **Use your Evolution API** | Under `environment` in `compose.yaml`, set `WHATSAPP_ENGINE=evolution`, `EVOLUTION_BASE_URL` and `EVOLUTION_API_KEY`. |

Everything else is an [environment variable](docs/reference.md#environment-variables).

## Where it stands

Version 0.1.0, and young.

- The built-in WhatsApp connection has been linked to a real phone, received its
  messages, and reconnected by itself after restarts. **Sending, opening files and
  a full day connected have not been tested on a real number yet**
  ([#32](https://github.com/hallelx2/evolution-rust/issues/32)).
- Channels beyond WhatsApp, voice calls and in-process plugins are not here.
- Known problems are in the [issues](https://github.com/hallelx2/evolution-rust/issues).

## Work on it

```bash
BOOTSTRAP_SECRET=dev cargo run -p evolution-server   # simulated WhatsApp, http://127.0.0.1:8080
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Needs Rust 1.85 or newer. The web page is in `ui/`; after changing it, run
`npm ci && npm run build` there and commit `ui/dist`. How it is built is in the
[reference](docs/reference.md#architecture).

Pull requests are welcome: [CONTRIBUTING.md](CONTRIBUTING.md) says how, and
[good first issues](https://github.com/hallelx2/evolution-rust/labels/good%20first%20issue)
are a place to start. Please report
security problems [privately](https://github.com/hallelx2/evolution-rust/security/advisories/new),
not in an issue.

## Licence

[MIT](LICENSE). Not affiliated with WhatsApp, Meta or the Evolution API project.
WhatsApp support comes from [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust).
