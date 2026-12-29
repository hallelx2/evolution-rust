# evolution-rust vs Evolution API 2.3.7

2026-12-29, 32 clients, 2000 messages and 4000 reads per round, median of 3 rounds. Regenerate with `bench/real/run.sh`.

| Measure | Evolution API, best of 3 runs | evolution-rust | Times better | evolution-rust, power-cut safe | Times better |
|---|---:|---:|---:|---:|---:|
| Messages stored per second | 56.86 | 2,972.43 | 52.3x | 983.52 | 17.3x |
| CPU per stored message (ms) | 94.84 | 0.59 | 160.7x | 0.58 | 162.1x |
| Webhook reply p99 (ms) | 932.16 | 20.41 | 45.7x | 58.16 | 16.0x |
| Status reads per second | 2,245.91 | 32,730.66 | 14.6x | 29,823.42 | 13.3x |
| CPU per status read (ms) | 1.22 | 0.11 | 10.6x | 0.13 | 9.6x |
| Status read p99 (ms) | 44.83 | 2.98 | 15.0x | 3.33 | 13.5x |
| Sends accepted per second | 322.24 | 8,275.46 | 25.7x | 1,038.92 | 3.2x |
| CPU per send (ms) | 10.43 | 0.28 | 36.6x | 0.54 | 19.3x |
| Send p99 (ms) | 252.29 | 10.37 | 24.3x | 51.42 | 4.9x |
| Memory when idle (MB) | 242.27 | 12.80 | 18.9x | 12.73 | 19.0x |
| Memory after load (MB) | 512.62 | 32.42 | 15.8x | 32.52 | 15.8x |
| Start-up (s) | 12.72 | 0.01 | 1,021.3x | 0.02 | 626.3x |
| Install size (MB) | 2,227.56 | 10.90 | 204.4x | 10.90 | 204.4x |

What each side did:

- Neither side was connected to WhatsApp. Real sends are paced by WhatsApp and by the anti-ban rules,
  so send throughput here is server overhead, not messages you could safely send.
- Evolution API stores the message, contact and chat in Postgres, and replies to the webhook before it
  has stored them. evolution-rust checks the sender's secret, stores the message in SQLite and replies
  after commit. Stored-per-second waits for the rows on both sides.
- For a send, Evolution API stores the message and evolution-rust stores an audit entry.
- By default evolution-rust survives a process crash, but a power cut can lose about the last second.
  Postgres's defaults survive both, so the power-cut-safe column (`DATABASE_SYNCHRONOUS=full`) is the
  like-for-like comparison.
- Evolution API's column takes its best figure from every recorded run, because its results moved a lot
  between runs on this machine. evolution-rust's columns are the latest run only.
- The load generator runs on the same machine and takes CPU from both sides, which holds the faster one
  back most. CPU per request does not depend on it, so it is the steadier comparison.
- Memory is the API plus Postgres (unshared and shared memory, no file cache) against one process's RSS.
- Evolution API carries more features in its image; size compares what you must deploy.
