# evolution-rust vs Evolution API 2.3.7

2026-12-29, 32 clients, 2000 messages and 4000 reads per run, median of 3. Regenerate with `bench/real/run.sh`.

| Measure | Evolution API | evolution-rust | Times better |
|---|---:|---:|---:|
| Messages stored per second | 56.86 | 425.53 | 7.5x |
| CPU per stored message (ms) | 94.84 | 1.47 | 64.5x |
| Webhook reply p99 (ms) | 932.16 | 158.88 | 5.9x |
| Status reads per second | 2,245.91 | 25,110.78 | 11.2x |
| Status read p99 (ms) | 44.83 | 4.14 | 10.8x |
| Sends accepted per second | 307.53 | 634.74 | 2.1x |
| Send p99 (ms) | 288.33 | 134.57 | 2.1x |
| Memory when idle (MB) | 243.58 | 12.14 | 20.1x |
| Memory after load (MB) | 515.92 | 32.59 | 15.8x |
| Start-up (s) | 33.35 | 0.01 | 2,609.6x |
| Install size (MB) | 2,227.56 | 10.86 | 205.1x |

What each side did:

- Neither side was connected to WhatsApp. Real sends are paced by WhatsApp and by the anti-ban rules,
  so send throughput here is server overhead, not messages you could safely send.
- Evolution API stores the message, contact and chat in Postgres, and replies to the webhook before it
  has stored them. evolution-rust checks the sender's secret, stores the message in SQLite and replies
  after commit. Stored-per-second waits for the rows on both sides.
- SQLite runs with `synchronous=NORMAL`: a power cut can lose the last moments, a process crash cannot.
  Postgres runs with its defaults, which also survive a power cut.
- Memory is the API plus Postgres (unshared and shared memory, no file cache) against one process's RSS.
- Evolution API carries more features in its image; size compares what you must deploy.
