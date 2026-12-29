# evolution-rust vs Evolution API 2.3.7

2026-12-29, 32 clients, 2000 messages and 4000 reads per round, median of 3 rounds. Regenerate with `bench/real/run.sh`.

| Measure | Evolution API, best of 8 runs | evolution-rust | Times better | evolution-rust, power-cut safe | Times better |
|---|---:|---:|---:|---:|---:|
| Messages stored per second | 65.77 | 2,872.13 | 43.7x | 1,026.48 | 15.6x |
| CPU per stored message (ms) | 70.91 | 0.45 | 157.0x | 0.76 | 93.8x |
| Webhook reply, typical (ms) | 479.51 | 10.18 | 47.1x | 29.86 | 16.1x |
| Webhook reply p99 (ms) | 800.19 | 21.75 | 36.8x | 55.40 | 14.4x |
| Status reads per second | 2,808.49 | 46,735.65 | 16.6x | 38,957.68 | 13.9x |
| CPU per status read (ms) | 0.97 | 0.06 | 16.6x | 0.08 | 12.9x |
| Status read, typical (ms) | 6.77 | 0.55 | 12.3x | 0.65 | 10.4x |
| Status read p99 (ms) | 44.83 | 2.70 | 16.6x | 3.42 | 13.1x |
| Status read, one client, typical (ms) | 0.54 | 0.10 | 5.3x | 0.17 | 3.1x |
| Status reads per second, 256 clients | 4,527.15 | 48,561.45 | 10.7x | 58,108.76 | 12.8x |
| Status read p99, 256 clients (ms) | 118.47 | 16.84 | 7.0x | 15.09 | 7.9x |
| Sends accepted per second | 331.81 | 5,227.91 | 15.8x | 1,138.68 | 3.4x |
| CPU per send (ms) | 6.30 | 0.43 | 14.7x | 0.87 | 7.3x |
| Send, typical (ms) | 94.53 | 4.83 | 19.6x | 25.33 | 3.7x |
| Send p99 (ms) | 210.04 | 24.13 | 8.7x | 53.78 | 3.9x |
| Memory when idle (MB) | 237.63 | 2.97 | 80.1x | 2.97 | 80.1x |
| Memory after load (MB) | 383.60 | 62.58 | 6.1x | 63.21 | 6.1x |
| CPU when idle (% of one core) | 0.04 | 1.10 | 0.0x | 1.74 | 0.0x |
| Database growth per message (KB) | 0.34 | 1.10 | 0.3x | 1.10 | 0.3x |
| Start-up (s) | 8.18 | 0.49 | 16.8x | 0.46 | 17.9x |
| Images to download and keep (MB) | 2,227.56 | 82.15 | 27.1x | 82.15 | 27.1x |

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
- Database growth is Postgres's or SQLite's own size, without their write-ahead logs.
- Evolution API carries more features in its image; size compares what you must deploy.
