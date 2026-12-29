#!/usr/bin/env python3
"""evolution-rust against the real Evolution API 2.3.7, both storing messages.

Evolution API runs from its official image with Postgres, on its built-in
EVOLUTION channel, which stores and sends without a paired phone. evolution-rust
runs with the mock engine and SQLite. Neither side talks to WhatsApp, so this
measures the server around the WhatsApp connection, not the connection itself.

Needs Docker and a release build. Run: bench/real/run.sh
"""

import json
import os
import secrets
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release"
LOADGEN = TARGET / "examples" / "loadgen"
RUST_IMAGE = os.environ.get("BENCH_IMAGE", "evolution-rust:local")
API_IMAGE = "evoapicloud/evolution-api:v2.3.7"
PG_IMAGE = "postgres:16-alpine"
RUST = "evobench-rust"
API, PG, RUST_PORT, API_PORT, PG_PORT = "evobench-api", "evobench-pg", 18090, 18080, 55432
MESSAGES = int(os.environ.get("BENCH_MESSAGES", "2000"))
READS = int(os.environ.get("BENCH_READS", "4000"))
CLIENTS = int(os.environ.get("BENCH_CLIENTS", "32"))
REPEATS = int(os.environ.get("BENCH_REPEATS", "3"))
TICKS = os.sysconf("SC_CLK_TCK")
LINE = "5511000000000"
IDLE_S = 15
# evolution-rust gets through a round in a tenth of a second, too short to time.
LONGER = 10
CROWD = 256
WARM_READS = 40000
KEY = secrets.token_hex(16)


def sh(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout.strip()


def call(url, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data=data, headers=headers or {})
    request.add_header("content-type", "application/json")
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.loads(response.read() or b"null")


def wait_up(url, seconds=90):
    started = time.perf_counter()
    while time.perf_counter() - started < seconds:
        try:
            urllib.request.urlopen(url, timeout=1).read()
            return time.perf_counter() - started
        except urllib.error.HTTPError:
            return time.perf_counter() - started  # refused, but answered
        except (urllib.error.URLError, OSError):
            time.sleep(0.005)
    raise SystemExit(f"{url} did not start")


def load(port, total, method, path, headers, body="", clients=CLIENTS):
    with tempfile.NamedTemporaryFile("w", suffix=".json") as spec:
        json.dump({"method": method, "path": path, "headers": headers, "body": body}, spec)
        spec.flush()
        out = json.loads(sh(str(LOADGEN), f"127.0.0.1:{port}", str(clients), str(total), spec.name))
    if out["errors"]:
        raise SystemExit(f"{method} {path}: {out['errors']} errors, not a valid run")
    return out


class Containers:
    """What both sides are measured with: the kernel's own count per container."""

    def watch(self, *names):
        self.cgroups = [Path(f"/sys/fs/cgroup/system.slice/docker-{sh('docker', 'inspect', '-f', '{{.Id}}', name)}.scope")
                        for name in names]

    def memory_mb(self):
        total = 0
        for group in self.cgroups:
            stat = dict(line.split() for line in (group / "memory.stat").read_text().splitlines())
            total += int(stat["anon"]) + int(stat["shmem"])
        return total / 1e6

    def cpu(self):
        return sum(int((group / "cpu.stat").read_text().split()[1]) for group in self.cgroups) / 1e6

    def size_mb(self):
        return sum(int(sh("docker", "image", "inspect", "-f", "{{.Size}}", image)) for image in self.images) / 1e6


class Evolution(Containers):
    """The API container plus the Postgres it needs."""

    port = API_PORT
    images = (API_IMAGE, PG_IMAGE)

    def start(self):
        env = {
            "SERVER_PORT": API_PORT, "SERVER_TYPE": "http",
            "SERVER_URL": f"http://localhost:{API_PORT}",
            "DATABASE_PROVIDER": "postgresql",
            "DATABASE_CONNECTION_URI": f"postgresql://postgres:bench@127.0.0.1:{PG_PORT}/evolution",
            "DATABASE_CONNECTION_CLIENT_NAME": "evobench",
            "DATABASE_SAVE_DATA_INSTANCE": "true", "DATABASE_SAVE_DATA_NEW_MESSAGE": "true",
            "DATABASE_SAVE_DATA_CONTACTS": "true", "DATABASE_SAVE_DATA_CHATS": "true",
            "CACHE_REDIS_ENABLED": "false", "CACHE_LOCAL_ENABLED": "true",
            "AUTHENTICATION_API_KEY": KEY, "TELEMETRY_ENABLED": "false", "LOG_LEVEL": "ERROR",
        }
        self.stop()
        sh("docker", "run", "-d", "--name", PG, "--network", "host", "-e", "POSTGRES_PASSWORD=bench",
           "-e", "POSTGRES_DB=evolution", PG_IMAGE, "-p", str(PG_PORT), "-c", "listen_addresses=127.0.0.1")
        for _ in range(60):
            if subprocess.run(["docker", "exec", PG, "pg_isready", "-h", "127.0.0.1", "-p", str(PG_PORT)],
                              capture_output=True).returncode == 0:
                break
            time.sleep(0.5)
        flags = [part for name, value in env.items() for part in ("-e", f"{name}={value}")]
        sh("docker", "run", "-d", "--name", API, "--network", "host", *flags, API_IMAGE)
        # Its home page asks web.whatsapp.com for a version, so it would time the internet.
        ready = f"http://127.0.0.1:{API_PORT}/instance/fetchInstances"
        wait_up(ready, 300)  # creates its tables first
        # A restart skips first-time migrations' work, so it is the fair cold start.
        sh("docker", "stop", "-t", "2", API)
        began = time.perf_counter()
        sh("docker", "start", API)
        wait_up(ready)
        self.cold = time.perf_counter() - began
        self.headers = {"apikey": KEY}
        call(f"http://127.0.0.1:{API_PORT}/instance/create",
             {"instanceName": "bench", "integration": "EVOLUTION", "number": LINE}, self.headers)
        self.watch(API, PG)

    def stop(self):
        subprocess.run(["docker", "rm", "-f", "-v", API, PG], capture_output=True)

    def ingest(self, run):
        body = {"numberId": LINE, "pushName": "Ada", "messageType": "conversation",
                "key": {"id": f"{run}-{{n}}", "remoteJid": "5511{chat}@s.whatsapp.net", "fromMe": False},
                "message": {"conversation": "hello there, message {n}"}}
        return load(API_PORT, MESSAGES, "POST", "/webhook/evolution", self.headers, json.dumps(body))

    def status(self, clients=CLIENTS):
        return load(API_PORT, READS, "GET", "/instance/connectionState/bench", self.headers, clients=clients)

    def send(self):
        body = json.dumps({"number": "5511{chat}", "text": "reply {n}"})
        return load(API_PORT, MESSAGES, "POST", "/message/sendText/bench", self.headers, body)

    def query(self, sql):
        return int(sh("docker", "exec", PG, "psql", "-h", "/var/run/postgresql", "-p", str(PG_PORT),
                      "-U", "postgres", "evolution", "-Atc", sql))

    def stored(self):
        return self.query("select count(*) from \"Message\" where key->>'fromMe' = 'false'")

    def disk_bytes(self):
        return self.query("select pg_database_size('evolution')")


class Rust(Containers):
    """One container, one SQLite file."""

    port = RUST_PORT
    images = (RUST_IMAGE,)

    def __init__(self, synchronous):
        self.synchronous = synchronous

    def start(self):
        # Same disk as Docker's volumes, not a RAM-backed /tmp.
        self.folder = tempfile.TemporaryDirectory(dir=os.environ.get("BENCH_DISK", str(Path.home() / ".cache")))
        self.db = Path(self.folder.name) / "evolution.db"
        env = {"BIND_ADDR": f"127.0.0.1:{RUST_PORT}", "WHATSAPP_ENGINE": "mock", "BOOTSTRAP_SECRET": KEY,
               "RUST_LOG": "error", "DATABASE_SYNCHRONOUS": self.synchronous}
        flags = [part for name, value in env.items() for part in ("-e", f"{name}={value}")]
        subprocess.run(["docker", "rm", "-f", RUST], capture_output=True)
        sh("docker", "run", "-d", "--name", RUST, "--network", "host", "--user", f"{os.getuid()}:{os.getgid()}",
           "-v", f"{self.folder.name}:/data", *flags, RUST_IMAGE)
        ready = f"http://127.0.0.1:{RUST_PORT}/health"
        wait_up(ready)
        sh("docker", "stop", "-t", "2", RUST)
        began = time.perf_counter()
        sh("docker", "start", RUST)
        wait_up(ready)
        self.cold = time.perf_counter() - began
        self.watch(RUST)
        base = f"http://127.0.0.1:{RUST_PORT}"
        boot = call(f"{base}/api/bootstrap", {"secret": KEY, "organization_name": "Bench", "tenant_name": "Bench"})
        self.headers = {"authorization": f"Bearer {boot['tenant_token']}"}
        made = call(f"{base}/api/tenants/{boot['tenant']['id']}/instances",
                    {"name": "bench", "engine_name": "bench"}, self.headers)
        self.instance = made["id"]
        secret = call(f"{base}/api/instances/{self.instance}/webhook-secret", {}, self.headers)["secret"]
        self.webhook = {"x-webhook-secret": secret}

    def stop(self):
        subprocess.run(["docker", "rm", "-f", RUST], capture_output=True)
        if hasattr(self, "folder"):
            self.folder.cleanup()

    def ingest(self, run):
        body = {"event": "messages.upsert", "data": {
            "key": {"id": f"{run}-{{n}}", "remoteJid": "5511{chat}@s.whatsapp.net", "fromMe": False},
            "pushName": "Ada", "message": {"conversation": "hello there, message {n}"},
            "messageTimestamp": 1798000000}}
        return load(RUST_PORT, MESSAGES, "POST", f"/webhooks/evolution/{self.instance}", self.webhook, json.dumps(body))

    def status(self, clients=CLIENTS):
        return load(RUST_PORT, READS * LONGER, "GET", f"/api/instances/{self.instance}/status", self.headers, clients=clients)

    def send(self):
        body = json.dumps({"to": "5511{chat}", "text": "reply {n}"})
        return load(RUST_PORT, MESSAGES * LONGER, "POST", f"/api/instances/{self.instance}/messages", self.headers, body)

    def stored(self):
        with sqlite3.connect(f"file:{self.db}?mode=ro", uri=True) as db:
            return db.execute("select count(*) from inbound_messages").fetchone()[0]

    def disk_bytes(self):
        with sqlite3.connect(f"file:{self.db}?mode=ro", uri=True) as db:
            return db.execute("pragma page_count").fetchone()[0] * db.execute("pragma page_size").fetchone()[0]


def timed_cpu(target, load_once):
    """Run a load and return its result with the server CPU used per request."""
    before = target.cpu()
    result = load_once()
    return result, (target.cpu() - before) * 1000 / result["ok"]


def measure(target):
    # Let the disk finish what the last run left behind.
    os.sync()
    time.sleep(5)
    target.start()
    try:
        time.sleep(2)
        result = {"cold_start_s": target.cold, "size_mb": target.size_mb(), "idle_mb": target.memory_mb()}
        idle, idle_from = target.cpu(), time.perf_counter()
        time.sleep(IDLE_S)
        result["idle_cpu"] = (target.cpu() - idle) * 100 / (time.perf_counter() - idle_from)
        # Node compiles its busy code as it runs, and its reads kept speeding up for
        # about 30,000 requests. Measure both sides only once they are warm.
        target.ingest("warm")
        target.send()
        for _ in range(WARM_READS // READS):
            target.status()
        runs = []
        for index in range(REPEATS):
            time.sleep(1)
            before, disk, cpu = target.stored(), target.disk_bytes(), target.cpu()
            began = time.perf_counter()
            replies = target.ingest(f"run{index}")
            while target.stored() < before + MESSAGES:
                if time.perf_counter() - began > 120:
                    raise SystemExit(f"only {target.stored() - before} of {MESSAGES} messages were stored")
                time.sleep(0.01)
            stored_s = time.perf_counter() - began
            used = target.cpu() - cpu
            disk = target.disk_bytes() - disk
            status, status_cpu = timed_cpu(target, target.status)
            send, send_cpu = timed_cpu(target, target.send)
            alone, crowd = target.status(1), target.status(CROWD)
            runs.append({
                "stored_per_s": MESSAGES / stored_s, "ingest_p99_ms": replies["p99_ms"],
                "cpu_ms_per_message": used * 1000 / MESSAGES,
                "status_per_s": status["rps"], "status_p99_ms": status["p99_ms"],
                "cpu_ms_per_status": status_cpu, "cpu_ms_per_send": send_cpu,
                "send_per_s": send["rps"], "send_p99_ms": send["p99_ms"],
                "ingest_p50_ms": replies["p50_ms"], "status_p50_ms": status["p50_ms"], "send_p50_ms": send["p50_ms"],
                "disk_kb_per_message": disk / MESSAGES / 1e3, "alone_p50_ms": alone["p50_ms"],
                "crowd_per_s": crowd["rps"], "crowd_p99_ms": crowd["p99_ms"],
            })
        for name in runs[0]:
            result[name] = statistics.median(run[name] for run in runs)
        result["busy_mb"] = target.memory_mb()
        return result
    finally:
        target.stop()


ROWS = [
    ("Messages stored per second", "stored_per_s", True),
    ("CPU per stored message (ms)", "cpu_ms_per_message", False),
    ("Webhook reply, typical (ms)", "ingest_p50_ms", False),
    ("Webhook reply p99 (ms)", "ingest_p99_ms", False),
    ("Status reads per second", "status_per_s", True),
    ("CPU per status read (ms)", "cpu_ms_per_status", False),
    ("Status read, typical (ms)", "status_p50_ms", False),
    ("Status read p99 (ms)", "status_p99_ms", False),
    ("Status read, one client, typical (ms)", "alone_p50_ms", False),
    (f"Status reads per second, {CROWD} clients", "crowd_per_s", True),
    (f"Status read p99, {CROWD} clients (ms)", "crowd_p99_ms", False),
    ("Sends accepted per second", "send_per_s", True),
    ("CPU per send (ms)", "cpu_ms_per_send", False),
    ("Send, typical (ms)", "send_p50_ms", False),
    ("Send p99 (ms)", "send_p99_ms", False),
    ("Memory when idle (MB)", "idle_mb", False),
    ("Memory after load (MB)", "busy_mb", False),
    ("CPU when idle (% of one core)", "idle_cpu", False),
    ("Database growth per message (KB)", "disk_kb_per_message", False),
    ("Start-up (s)", "cold_start_s", False),
    ("Images to download and keep (MB)", "size_mb", False),
]


def main():
    out = Path(__file__).resolve().parent
    quick = "--quick" in sys.argv
    recorded = out / "results.json"
    history = json.loads(recorded.read_text())["evolution_api_runs"] if recorded.exists() else []
    if not quick:
        history.append(measure(Evolution()))
    # Its best figure from every recorded run, so noise on this machine never flatters us.
    node = {name: (max if higher else min)(run[name] for run in history if name in run)
            for _, name, higher in ROWS}
    rust, full = measure(Rust("normal")), measure(Rust("full"))
    lines = render(node, rust, full, len(history))
    if quick:
        print("\n".join(lines[4 : 6 + len(ROWS)]))
        return
    (out / "results.md").write_text("\n".join(lines))
    recorded.write_text(json.dumps({"evolution_api_runs": history, "evolution_rust": rust,
                                    "evolution_rust_full": full}, indent=2) + "\n")
    print("\n".join(lines))


def render(node, rust, full, runs):
    lines = [
        "# evolution-rust vs Evolution API 2.3.7", "",
        f"{time.strftime('%Y-%m-%d', time.gmtime())}, {CLIENTS} clients, {MESSAGES} messages and {READS} reads "
        f"per round, median of {REPEATS} rounds. Regenerate with `bench/real/run.sh`.", "",
        f"| Measure | Evolution API, best of {runs} runs | evolution-rust | Times better | evolution-rust, power-cut safe | Times better |",
        "|---|---:|---:|---:|---:|---:|",
    ]
    for label, name, higher in ROWS:
        cells = [f"{node[name]:,.2f}"]
        for side in (rust, full):
            ratio = side[name] / node[name] if higher else node[name] / side[name]
            cells += [f"{side[name]:,.2f}", f"{ratio:,.1f}x"]
        lines.append(f"| {label} | {' | '.join(cells)} |")
    lines += [
        "", "What each side did:", "",
        "- Neither side was connected to WhatsApp. Real sends are paced by WhatsApp and by the anti-ban rules,",
        "  so send throughput here is server overhead, not messages you could safely send.",
        "- Evolution API stores the message, contact and chat in Postgres, and replies to the webhook before it",
        "  has stored them. evolution-rust checks the sender's secret, stores the message in SQLite and replies",
        "  after commit. Stored-per-second waits for the rows on both sides.",
        "- For a send, Evolution API stores the message and evolution-rust stores an audit entry.",
        "- By default evolution-rust survives a process crash, but a power cut can lose about the last second.",
        "  Postgres's defaults survive both, so the power-cut-safe column (`DATABASE_SYNCHRONOUS=full`) is the",
        "  like-for-like comparison.",
        "- Evolution API's column takes its best figure from every recorded run, because its results moved a lot",
        "  between runs on this machine. evolution-rust's columns are the latest run only.",
        "- The load generator runs on the same machine and takes CPU from both sides, which holds the faster one",
        "  back most. CPU per request does not depend on it, so it is the steadier comparison.",
        f"- evolution-rust gets {LONGER} times as many reads and sends per round, so that a round lasts long enough to",
        "  time. More requests also means more memory in use at the end.",
        "- Both sides run as Docker containers on the host's network, and the kernel counts CPU and memory the",
        "  same way for each: unshared and shared memory, no file cache. Start-up includes Docker's own time.",
        f"- Both sides handle {WARM_READS:,} reads or more before anything is timed, because Node gets faster as it warms up.",
        "- Database growth is Postgres's or SQLite's own size, without their write-ahead logs.",
        "- Evolution API carries more features in its image; size compares what you must deploy.", "",
    ]
    return lines


if __name__ == "__main__":
    sys.exit(main())
