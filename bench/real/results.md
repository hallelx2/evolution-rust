# evolution-rust vs Evolution API 2.3.7

2026-12-29, 32 clients, 2000 messages and 4000 reads per round, median of 3 rounds. Regenerate with `bench/real/run.sh`.

| Measure | Evolution API, best of 5 runs | evolution-rust | Times better | evolution-rust, power-cut safe | Times better |
|---|---:|---:|---:|---:|---:|
| Messages stored per second | 56.86 | 5,279.35 | 92.8x | 894.33 | 15.7x |
| CPU per stored message (ms) | 70.91 | 0.35 | 202.6x | 0.71 | 99.2x |
| Webhook reply p99 (ms) | 932.16 | 24.12 | 38.7x | 57.54 | 16.2x |
| Status reads per second | 2,245.91 | 74,819.66 | 33.3x | 59,613.89 | 26.5x |
| CPU per status read (ms) | 1.20 | 0.05 | 24.0x | 0.05 | 24.0x |
| Status read p99 (ms) | 44.83 | 1.45 | 30.8x | 2.13 | 21.0x |
| Sends accepted per second | 322.24 | 8,882.59 | 27.6x | 1,061.36 | 3.3x |
| CPU per send (ms) | 6.30 | 0.30 | 21.0x | 0.73 | 8.6x |
| Send p99 (ms) | 218.48 | 17.42 | 12.5x | 47.44 | 4.6x |
| Memory when idle (MB) | 238.70 | 13.48 | 17.7x | 13.72 | 17.4x |
| Memory after load (MB) | 512.62 | 36.13 | 14.2x | 36.16 | 14.2x |
| Start-up (s) | 8.18 | 0.01 | 673.4x | 0.01 | 648.8x |
| Install size (MB) | 2,227.56 | 12.46 | 178.8x | 12.46 | 178.8x |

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
