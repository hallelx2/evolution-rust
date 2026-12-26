# evolution-rust vs Node Evolution API

Generated: `2026-12-26T14:40:26Z`

## Methodology

- Rust target: release `evolution-server` with `WHATSAPP_ENGINE=mock`.
- Node target: local `bench/node-baseline` unless `NODE_TARGET_URL` is set.
- Latency: sequential HTTP samples after one warmup; p50/p95/p99 use linear interpolation.
- RSS: `/proc/<pid>/status` `VmRSS` after instance create (idle) and after status+chat reads (active).
- Burst: 200 sequential writes. Node uses `POST /webhook/messages`. evolution-rust uses authenticated `POST /webhooks/evolution/{instance_id}` after warming `/api/*`.
- Cold start: spawn process to first `/health` 200.
- Artifact size: release binary vs `node` executable plus the baseline script.

## Cold start and footprint

| Target | Cold start (ms) | Artifact bytes |
|---|---:|---:|
| evolution-rust | 25.08 | 8262344 |
| Node baseline | 44.33 | 124728450 |

## RSS scaling (KB)

| Instances | Rust idle | Rust active | Node idle | Node active |
|---:|---:|---:|---:|---:|
| 1 | 9500 | 9660 | 48388 | 48920 |
| 10 | 9484 | 9620 | 49356 | 50028 |
| 50 | 9880 | 10012 | 50016 | 55980 |

## Request latency (ms)

| Operation | Rust p50 | Rust p95 | Rust p99 | Node p50 | Node p95 | Node p99 |
|---|---:|---:|---:|---:|---:|---:|
| instance_status | 0.32 | 0.38 | 0.53 | 0.21 | 0.71 | 1.15 |
| list_chats | 0.32 | 0.37 | 0.46 | 0.21 | 0.33 | 0.44 |
| get_messages | 0.31 | 0.43 | 0.51 | 0.25 | 0.32 | 0.40 |
| send_text | 0.48 | 0.63 | 0.64 | 0.22 | 0.30 | 0.37 |

## Inbound / write burst

| Target | msgs/sec | CPU % | Peak RSS KB |
|---|---:|---:|---:|
| evolution-rust | 1602.6 | 72.1 | 10212 |
| Node baseline | 3432.1 | 85.8 | 57552 |

