# bench

Reproducible harness comparing `evolution-rust` with a Node Evolution API
target.

## Run

```bash
./bench/run.sh
```

The driver builds `evolution-server` in release mode, starts that binary with
the mock engine, and starts `bench/node-baseline/server.js`. It writes:

- `bench/results/latest.json`
- `bench/results/latest.md`

## Target a real Evolution API

```bash
NODE_TARGET_URL=https://evolution.example NODE_API_KEY=... NODE_INSTANCE=my-line ./bench/run.sh
```

Remote mode still measures request latency and health. Process RSS, CPU, and
cold start stay local-only because they need a PID on this machine.

## What is measured

- Idle and active RSS at 1, 10, and 50 instances
- p50 / p95 / p99 latency for `instance_status`, `list_chats`, `get_messages`, `send_text`
- Burst throughput, CPU %, and peak RSS
- Cold start to `/health` 200 and artifact size

Environment knobs: `BENCH_LATENCY_SAMPLES` (default 40), `BENCH_BURST_MESSAGES`
(default 200).
