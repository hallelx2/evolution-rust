# evolution-rust vs Evolution API 2.3.7

2026-12-29, 32 clients, 2000 messages and 4000 reads per round, median of 3 rounds. Regenerate with `bench/real/run.sh`.

| Measure | Evolution API, best of 11 runs | evolution-rust | Times better | evolution-rust, power-cut safe | Times better |
|---|---:|---:|---:|---:|---:|
| Messages stored per second | 65.77 | 2,425.25 | 36.9x | 828.92 | 12.6x |
| CPU per stored message (ms) | 70.91 | 0.71 | 100.1x | 0.90 | 78.4x |
| Webhook reply, typical (ms) | 479.51 | 11.79 | 40.7x | 34.65 | 13.8x |
| Webhook reply p99 (ms) | 800.19 | 49.21 | 16.3x | 54.10 | 14.8x |
| Status reads per second | 2,808.49 | 49,486.55 | 17.6x | 63,685.45 | 22.7x |
| CPU per status read (ms) | 0.97 | 0.08 | 12.6x | 0.05 | 18.9x |
| Status read, typical (ms) | 6.77 | 0.54 | 12.5x | 0.43 | 15.7x |
| Status read p99 (ms) | 43.56 | 2.69 | 16.2x | 1.66 | 26.3x |
| Status read, one client, typical (ms) | 0.52 | 0.13 | 3.9x | 0.14 | 3.8x |
| Status reads per second, 256 clients | 4,527.15 | 62,381.80 | 13.8x | 67,246.72 | 14.9x |
| Status read p99, 256 clients (ms) | 99.94 | 14.15 | 7.1x | 11.52 | 8.7x |
| Sends accepted per second | 331.81 | 3,962.25 | 11.9x | 1,067.09 | 3.2x |
| CPU per send (ms) | 6.30 | 0.68 | 9.3x | 0.73 | 8.6x |
| Send, typical (ms) | 94.53 | 7.05 | 13.4x | 25.14 | 3.8x |
| Send p99 (ms) | 201.79 | 31.00 | 6.5x | 49.53 | 4.1x |
| Memory when idle (MB) | 236.79 | 3.19 | 74.3x | 2.99 | 79.2x |
| Memory after load (MB) | 317.49 | 66.94 | 4.7x | 66.51 | 4.8x |
| CPU when idle (% of one core) | 0.04 | 1.62 | 0.0x | 1.39 | 0.0x |
| Database growth per message (KB) | 0.33 | 1.11 | 0.3x | 1.11 | 0.3x |
| Start-up (s) | 8.18 | 0.55 | 14.8x | 0.45 | 18.4x |
| Images to download and keep (MB) | 2,227.56 | 82.16 | 27.1x | 82.16 | 27.1x |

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
- evolution-rust gets 10 times as many reads and sends per round, so that a round lasts long enough to
  time. More requests also means more memory in use at the end.
- Both sides run as Docker containers on the host's network, and the kernel counts CPU and memory the
  same way for each: unshared and shared memory, no file cache. Start-up includes Docker's own time.
- Both sides handle 40,000 reads or more before anything is timed, because Node gets faster as it warms up.
- Database growth is Postgres's or SQLite's own size, without their write-ahead logs.
- Evolution API carries more features in its image; size compares what you must deploy.
