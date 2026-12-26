# evolution-rust vs Node Evolution API

Generated: `2026-12-26T14:07:51Z`

## Methodology

- Rust target: release `evolution-server` with `WHATSAPP_ENGINE=mock`.
- Node target: local `bench/node-baseline` unless `NODE_TARGET_URL` is set.
- Latency: sequential HTTP samples after one warmup; p50/p95/p99 use linear interpolation.
- RSS: `/proc/<pid>/status` `VmRSS` after instance create (idle) and after status+chat reads (active).
- Burst: 200 sequential writes. Node uses `POST /webhook/messages`. evolution-rust uses authenticated `POST /api/instances/{id}/messages` because the Slice 4 webhook router is not on `main` yet.
- Cold start: spawn process to first `/health` 200.
- Artifact size: release binary vs `node` executable plus the baseline script.

## Cold start and footprint

| Target | Cold start (ms) | Artifact bytes |
|---|---:|---:|
| evolution-rust | 31.85 | 11399504 |
| Node baseline | 45.01 | 124728450 |

## RSS scaling (KB)

| Instances | Rust idle | Rust active | Node idle | Node active |
|---:|---:|---:|---:|---:|
| 1 | 8440 | 8480 | 48144 | 48680 |
| 10 | 8268 | 8312 | 49116 | 49792 |
| 50 | 8328 | 8372 | 49812 | 55728 |

## Request latency (ms)

| Operation | Rust p50 | Rust p95 | Rust p99 | Node p50 | Node p95 | Node p99 |
|---|---:|---:|---:|---:|---:|---:|
| instance_status | 0.42 | 0.50 | 0.61 | 0.29 | 0.78 | 1.11 |
| list_chats | 0.36 | 0.46 | 0.55 | 0.22 | 0.35 | 0.52 |
| get_messages | 0.28 | 0.33 | 0.37 | 0.25 | 0.32 | 0.36 |
| send_text | 0.89 | 1.02 | 1.07 | 0.23 | 0.32 | 0.40 |

## Inbound / write burst

| Target | msgs/sec | CPU % | Peak RSS KB |
|---|---:|---:|---:|
| evolution-rust | 1024.4 | 61.5 | 8688 |
| Node baseline | 2871.0 | 86.1 | 57424 |

