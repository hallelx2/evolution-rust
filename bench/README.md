# bench

`real/` compares `evolution-rust` with Evolution API 2.3.7 from its official
image, each with its own database.

```bash
./bench/real/run.sh
```

It needs Docker and takes about six minutes. Results go to `real/results.md`
and `real/results.json`. `--quick` skips Evolution API, compares with the
last recorded run and writes nothing.

Neither side is connected to WhatsApp, so this measures the server around
the connection. `real/results.md` lists where the two do different work.
