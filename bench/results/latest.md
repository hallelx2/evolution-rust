# evolution-rust vs Node Evolution API

Generated: `2026-12-26T17:15:50Z`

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
| evolution-rust | 19.12 | 8865864 |
| Node baseline | 45.57 | 124728450 |

## RSS scaling (KB)

| Instances | Rust idle | Rust active | Node idle | Node active |
|---:|---:|---:|---:|---:|
| 1 | 10240 | 10368 | 48264 | 48792 |
| 10 | 10264 | 10456 | 49224 | 49900 |
| 50 | 10616 | 10812 | 49904 | 55816 |

## Request latency (ms)

| Operation | Rust p50 | Rust p95 | Rust p99 | Node p50 | Node p95 | Node p99 |
|---|---:|---:|---:|---:|---:|---:|
| instance_status | 0.19 | 0.22 | 0.28 | 0.28 | 0.84 | 1.38 |
| list_chats | 0.19 | 0.22 | 0.31 | 0.38 | 0.55 | 0.70 |
| get_messages | 0.20 | 0.23 | 0.26 | 0.40 | 0.62 | 0.64 |
| send_text | 0.41 | 0.49 | 0.59 | 0.29 | 0.52 | 0.64 |

## Inbound / write burst

| Target | msgs/sec | CPU % | Peak RSS KB |
|---|---:|---:|---:|
| evolution-rust | 2427.5 | 72.8 | 11236 |
| Node baseline | 2649.1 | 79.5 | 57816 |

