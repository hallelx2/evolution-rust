# bench

`real/` compares `evolution-rust` with Evolution API 2.3.7 from its official
image, each with its own database.

```bash
./bench/real/run.sh
```

It needs Docker and takes about twelve minutes. Results go to `real/results.md`
and `real/results.json`. `--quick` skips Evolution API, compares with the
last recorded run and writes nothing.

Neither side is connected to WhatsApp, so this measures the server around
the connection. `real/results.md` lists where the two do different work.

Status reads vary most, and depend on the load tool. One ApacheBench process with 32
clients gave at most 4,525 a second for Evolution API and at least 32,197 for
`evolution-rust`, about 7 times more, where `loadgen` shows 18 to 23 times.
ApacheBench uses one thread and may hold the faster side back. The main README
quotes the lower ratio.

Sends are measured on a number with no daily limit, the default. With a limit, each
send first saves its place in the day's count, so the power-cut-safe mode accepts
about half as many: 451 a second against 909 on 2026-12-30.
