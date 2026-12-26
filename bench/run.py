#!/usr/bin/env python3
"""Reproducible evolution-rust vs Node Evolution API benchmark harness.

The default run starts a release `evolution-server` and the local Node
baseline. Set NODE_TARGET_URL to point the Node half at a real
`hallelx2/evolution-api` deployment. Remote targets skip local process
metrics that require a PID.
"""

from __future__ import annotations

import json
import os
import signal
import socket
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
BENCH = Path(__file__).resolve().parent
RESULTS = BENCH / "results"
RUST_BIN = ROOT / "target" / "release" / "evolution-server"
NODE_SERVER = BENCH / "node-baseline" / "server.js"

LATENCY_SAMPLES = int(os.environ.get("BENCH_LATENCY_SAMPLES", "40"))
BURST_MESSAGES = int(os.environ.get("BENCH_BURST_MESSAGES", "200"))
INSTANCE_COUNTS = [1, 10, 50]
CHAT_ID = "5511999999999@s.whatsapp.net"


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def http_json(
    method: str,
    url: str,
    *,
    headers: dict[str, str] | None = None,
    body: Any = None,
    timeout: float = 5.0,
) -> tuple[int, Any, float]:
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(url, data=data, method=method)
    for key, value in (headers or {}).items():
        req.add_header(key, value)
    if body is not None:
        req.add_header("content-type", "application/json")
    started = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read()
            elapsed_ms = (time.perf_counter() - started) * 1000.0
            parsed: Any
            if not raw:
                parsed = None
            else:
                try:
                    parsed = json.loads(raw.decode("utf-8"))
                except json.JSONDecodeError:
                    parsed = raw.decode("utf-8", errors="replace")
            return int(resp.status), parsed, elapsed_ms
    except urllib.error.HTTPError as err:
        elapsed_ms = (time.perf_counter() - started) * 1000.0
        raw = err.read()
        try:
            parsed = json.loads(raw.decode("utf-8")) if raw else None
        except json.JSONDecodeError:
            parsed = raw.decode("utf-8", errors="replace")
        return int(err.code), parsed, elapsed_ms


def wait_health(url: str, timeout_s: float = 20.0) -> float:
    started = time.perf_counter()
    deadline = started + timeout_s
    last_error = "no attempt"
    while time.perf_counter() < deadline:
        try:
            status, _, _ = http_json("GET", url, timeout=0.5)
            if status == 200:
                return (time.perf_counter() - started) * 1000.0
            last_error = f"status {status}"
        except Exception as err:  # noqa: BLE001 - startup probe
            last_error = str(err)
        time.sleep(0.02)
    raise RuntimeError(f"{url} did not become healthy: {last_error}")


def rss_kb(pid: int) -> int:
    status = Path(f"/proc/{pid}/status").read_text(encoding="utf-8")
    for line in status.splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    raise RuntimeError(f"VmRSS missing for pid {pid}")


def cpu_times(pid: int) -> tuple[int, int]:
    stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    # comm may contain spaces; split after the closing parenthesis.
    rest = stat[stat.rfind(")") + 2 :].split()
    utime = int(rest[11])
    stime = int(rest[12])
    return utime, stime


def percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    if len(ordered) == 1:
        return ordered[0]
    rank = (len(ordered) - 1) * pct
    low = int(rank)
    high = min(low + 1, len(ordered) - 1)
    weight = rank - low
    return ordered[low] * (1.0 - weight) + ordered[high] * weight


def summarize(samples: list[float]) -> dict[str, float]:
    return {
        "count": float(len(samples)),
        "min_ms": min(samples) if samples else 0.0,
        "max_ms": max(samples) if samples else 0.0,
        "mean_ms": statistics.fmean(samples) if samples else 0.0,
        "p50_ms": percentile(samples, 0.50),
        "p95_ms": percentile(samples, 0.95),
        "p99_ms": percentile(samples, 0.99),
    }


def dir_size(path: Path) -> int:
    if path.is_file():
        return path.stat().st_size
    total = 0
    if not path.exists():
        return 0
    for child in path.rglob("*"):
        if child.is_file():
            total += child.stat().st_size
    return total


class Process:
    def __init__(self, args: list[str], env: dict[str, str], cwd: Path | None = None):
        self.proc = subprocess.Popen(
            args,
            cwd=str(cwd or ROOT),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )

    @property
    def pid(self) -> int:
        return int(self.proc.pid)

    def stop(self) -> None:
        if self.proc.poll() is not None:
            return
        self.proc.send_signal(signal.SIGTERM)
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)


def rust_headers(token: str) -> dict[str, str]:
    return {"authorization": f"Bearer {token}"}


def node_headers(api_key: str) -> dict[str, str]:
    return {"apikey": api_key}


def bootstrap_rust(base: str, secret: str) -> dict[str, Any]:
    status, body, _ = http_json(
        "POST",
        f"{base}/api/bootstrap",
        body={
            "secret": secret,
            "organization_name": "Bench Org",
            "tenant_name": "Bench Tenant",
        },
    )
    if status != 201:
        raise RuntimeError(f"bootstrap failed: {status} {body}")
    return body


def create_rust_instances(base: str, token: str, tenant_id: str, count: int) -> list[str]:
    ids: list[str] = []
    for index in range(count):
        status, body, _ = http_json(
            "POST",
            f"{base}/api/tenants/{tenant_id}/instances",
            headers=rust_headers(token),
            body={"name": f"line-{index + 1}", "engine_name": f"bench-{index + 1}"},
        )
        if status != 201:
            raise RuntimeError(f"create instance failed: {status} {body}")
        ids.append(body["id"])
    return ids


def create_node_instances(base: str, api_key: str, count: int) -> list[str]:
    names: list[str] = []
    for index in range(count):
        name = f"bench-{index + 1}"
        status, body, _ = http_json(
            "POST",
            f"{base}/instance/create",
            headers=node_headers(api_key),
            body={"instanceName": name},
        )
        if status not in (200, 201):
            raise RuntimeError(f"node create instance failed: {status} {body}")
        names.append(name)
    return names


def measure_rust_latency(base: str, token: str, instance_id: str) -> dict[str, Any]:
    headers = rust_headers(token)
    # Warm a chat so get_messages has a record.
    http_json(
        "POST",
        f"{base}/api/instances/{instance_id}/messages",
        headers=headers,
        body={"to": "5511999999999", "text": "warmup"},
    )
    ops = {
        "instance_status": lambda: http_json(
            "GET", f"{base}/api/instances/{instance_id}/status", headers=headers
        ),
        "list_chats": lambda: http_json(
            "GET", f"{base}/api/instances/{instance_id}/chats", headers=headers
        ),
        "get_messages": lambda: http_json(
            "GET",
            f"{base}/api/instances/{instance_id}/messages?chat_id={CHAT_ID}",
            headers=headers,
        ),
        "send_text": lambda: http_json(
            "POST",
            f"{base}/api/instances/{instance_id}/messages",
            headers=headers,
            body={"to": "5511999999999", "text": "bench"},
        ),
    }
    return measure_ops(ops)


def measure_node_latency(base: str, api_key: str, instance: str) -> dict[str, Any]:
    headers = node_headers(api_key)
    ops = {
        "instance_status": lambda: http_json(
            "GET", f"{base}/instance/connectionState/{instance}", headers=headers
        ),
        "list_chats": lambda: http_json(
            "POST",
            f"{base}/chat/findChats/{instance}",
            headers=headers,
            body={"where": {}},
        ),
        "get_messages": lambda: http_json(
            "POST",
            f"{base}/chat/findMessages/{instance}",
            headers=headers,
            body={"where": {"key": {"remoteJid": CHAT_ID}}},
        ),
        "send_text": lambda: http_json(
            "POST",
            f"{base}/message/sendText/{instance}",
            headers=headers,
            body={"number": "5511999999999", "text": "bench"},
        ),
    }
    return measure_ops(ops)


def measure_ops(ops: dict[str, Any]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for name, call in ops.items():
        samples: list[float] = []
        for _ in range(LATENCY_SAMPLES):
            status, body, elapsed = call()
            if status >= 400:
                raise RuntimeError(f"{name} failed: {status} {body}")
            samples.append(elapsed)
        out[name] = summarize(samples)
    return out


def rotate_webhook_secret(base: str, token: str, instance_id: str) -> str:
    status, body, _ = http_json(
        "POST",
        f"{base}/api/instances/{instance_id}/webhook-secret",
        headers=rust_headers(token),
    )
    if status not in (200, 201) or not isinstance(body, dict) or "secret" not in body:
        raise RuntimeError(f"webhook secret rotate failed: {status} {body}")
    return str(body["secret"])


def rust_burst(
    base: str, token: str, instance_id: str, pid: int, webhook_secret: str
) -> dict[str, Any]:
    headers = rust_headers(token)
    # Keep /api/* writes in the measurement mix, then exercise the real
    # inbound webhook router for the burst itself.
    status, body, _ = http_json(
        "POST",
        f"{base}/api/instances/{instance_id}/messages",
        headers=headers,
        body={"to": "5511999999999", "text": "burst-api-warmup"},
    )
    if status >= 400:
        raise RuntimeError(f"api burst warmup failed: {status} {body}")
    webhook_headers = {"x-webhook-secret": webhook_secret}
    return run_burst(
        pid,
        lambda i: http_json(
            "POST",
            f"{base}/webhooks/evolution/{instance_id}",
            headers=webhook_headers,
            body={
                "event": "messages.upsert",
                "data": {
                    "key": {
                        "remoteJid": CHAT_ID,
                        "fromMe": False,
                        "id": f"burst-{i}",
                    },
                    "pushName": "Bench",
                    "message": {"conversation": f"burst-{i}"},
                    "messageTimestamp": 1700000000 + i,
                },
            },
        ),
    )


def node_burst(base: str, instance: str, pid: int | None) -> dict[str, Any]:
    return run_burst(
        pid,
        lambda i: http_json(
            "POST",
            f"{base}/webhook/messages",
            body={
                "instance": instance,
                "id": f"burst-{i}",
                "chat_id": CHAT_ID,
                "text": f"burst-{i}",
            },
        ),
    )


def run_burst(pid: int | None, call) -> dict[str, Any]:
    clock_ticks = os.sysconf("SC_CLK_TCK")
    cpu_before = cpu_times(pid) if pid else (0, 0)
    rss_peak = rss_kb(pid) if pid else 0
    started = time.perf_counter()
    ok = 0
    for index in range(BURST_MESSAGES):
        status, body, _ = call(index)
        if status >= 400:
            raise RuntimeError(f"burst request failed: {status} {body}")
        ok += 1
        if pid and index % 20 == 0:
            rss_peak = max(rss_peak, rss_kb(pid))
    elapsed = time.perf_counter() - started
    cpu_pct = 0.0
    if pid:
        cpu_after = cpu_times(pid)
        cpu_delta = (cpu_after[0] + cpu_after[1]) - (cpu_before[0] + cpu_before[1])
        cpu_pct = (cpu_delta / clock_ticks) / elapsed * 100.0 if elapsed > 0 else 0.0
        rss_peak = max(rss_peak, rss_kb(pid))
    return {
        "messages": ok,
        "elapsed_s": elapsed,
        "msgs_per_sec": (ok / elapsed) if elapsed > 0 else 0.0,
        "cpu_pct": cpu_pct,
        "peak_rss_kb": rss_peak,
    }


def scale_rust(binary: Path) -> dict[str, Any]:
    results = {}
    for count in INSTANCE_COUNTS:
        port = free_port()
        db = Path(f"/tmp/evolution-rust-bench-{count}.db")
        for suffix in ("", "-shm", "-wal"):
            candidate = Path(str(db) + suffix)
            if candidate.exists():
                candidate.unlink()
        env = os.environ.copy()
        env.update(
            {
                "BIND_ADDR": f"127.0.0.1:{port}",
                "DATABASE_URL": f"sqlite:{db}?mode=rwc",
                "WHATSAPP_ENGINE": "mock",
                "BOOTSTRAP_SECRET": "bench-secret",
                "WORKER_DISABLED": "1",
                "RUST_LOG": "error",
            }
        )
        proc = Process([str(binary)], env)
        try:
            base = f"http://127.0.0.1:{port}"
            wait_health(f"{base}/health")
            boot = bootstrap_rust(base, "bench-secret")
            token = boot["overseer_token"]
            tenant_id = boot["tenant"]["id"]
            ids = create_rust_instances(base, token, tenant_id, count)
            time.sleep(0.15)
            idle = rss_kb(proc.pid)
            headers = rust_headers(token)
            for instance_id in ids:
                status, body, _ = http_json(
                    "GET",
                    f"{base}/api/instances/{instance_id}/status",
                    headers=headers,
                )
                if status != 200:
                    raise RuntimeError(f"status during scale failed: {status} {body}")
                http_json(
                    "GET",
                    f"{base}/api/instances/{instance_id}/chats",
                    headers=headers,
                )
            active = rss_kb(proc.pid)
            results[str(count)] = {
                "idle_rss_kb": idle,
                "active_rss_kb": active,
                "idle_rss_kb_per_instance": idle / count,
                "active_rss_kb_per_instance": active / count,
            }
        finally:
            proc.stop()
    return results


def scale_node(api_key: str) -> dict[str, Any]:
    results = {}
    for count in INSTANCE_COUNTS:
        port = free_port()
        env = os.environ.copy()
        env.update({"BIND_ADDR": f"127.0.0.1:{port}", "API_KEY": api_key})
        proc = Process(["node", str(NODE_SERVER)], env)
        try:
            base = f"http://127.0.0.1:{port}"
            wait_health(f"{base}/health")
            names = create_node_instances(base, api_key, count)
            time.sleep(0.15)
            idle = rss_kb(proc.pid)
            headers = node_headers(api_key)
            for name in names:
                http_json(
                    "GET",
                    f"{base}/instance/connectionState/{name}",
                    headers=headers,
                )
                http_json(
                    "POST",
                    f"{base}/chat/findChats/{name}",
                    headers=headers,
                    body={"where": {}},
                )
            active = rss_kb(proc.pid)
            results[str(count)] = {
                "idle_rss_kb": idle,
                "active_rss_kb": active,
                "idle_rss_kb_per_instance": idle / count,
                "active_rss_kb_per_instance": active / count,
            }
        finally:
            proc.stop()
    return results


def cold_start_rust(binary: Path) -> float:
    port = free_port()
    db = Path("/tmp/evolution-rust-bench-cold.db")
    for suffix in ("", "-shm", "-wal"):
        candidate = Path(str(db) + suffix)
        if candidate.exists():
            candidate.unlink()
    env = os.environ.copy()
    env.update(
        {
            "BIND_ADDR": f"127.0.0.1:{port}",
            "DATABASE_URL": f"sqlite:{db}?mode=rwc",
            "WHATSAPP_ENGINE": "mock",
            "RUST_LOG": "error",
        }
    )
    started = time.perf_counter()
    proc = Process([str(binary)], env)
    try:
        wait_health(f"http://127.0.0.1:{port}/health")
        return (time.perf_counter() - started) * 1000.0
    finally:
        proc.stop()


def cold_start_node() -> float:
    port = free_port()
    env = os.environ.copy()
    env.update({"BIND_ADDR": f"127.0.0.1:{port}", "API_KEY": "bench-node-key"})
    started = time.perf_counter()
    proc = Process(["node", str(NODE_SERVER)], env)
    try:
        wait_health(f"http://127.0.0.1:{port}/health")
        return (time.perf_counter() - started) * 1000.0
    finally:
        proc.stop()


def fmt_ms(value: float) -> str:
    return f"{value:.2f}"


def fmt_kb(value: float) -> str:
    return f"{value:.0f}"


def write_markdown(report: dict[str, Any]) -> str:
    rust = report["targets"]["evolution_rust"]
    node = report["targets"]["node"]
    lines = [
        "# evolution-rust vs Node Evolution API",
        "",
        f"Generated: `{report['generated_at']}`",
        "",
        "## Methodology",
        "",
        "- Rust target: release `evolution-server` with `WHATSAPP_ENGINE=mock`.",
        "- Node target: local `bench/node-baseline` unless `NODE_TARGET_URL` is set.",
        "- Latency: sequential HTTP samples after one warmup; p50/p95/p99 use linear interpolation.",
        "- RSS: `/proc/<pid>/status` `VmRSS` after instance create (idle) and after status+chat reads (active).",
        "- Burst: 200 sequential writes. Node uses `POST /webhook/messages`. "
        "evolution-rust uses authenticated `POST /webhooks/evolution/{instance_id}` after warming `/api/*`.",
        "- Cold start: spawn process to first `/health` 200.",
        "- Artifact size: release binary vs `node` executable plus the baseline script.",
        "",
        "## Cold start and footprint",
        "",
        "| Target | Cold start (ms) | Artifact bytes |",
        "|---|---:|---:|",
        f"| evolution-rust | {fmt_ms(rust['cold_start_ms'])} | {rust['artifact_bytes']} |",
        f"| Node baseline | {fmt_ms(node['cold_start_ms'])} | {node['artifact_bytes']} |",
        "",
        "## RSS scaling (KB)",
        "",
        "| Instances | Rust idle | Rust active | Node idle | Node active |",
        "|---:|---:|---:|---:|---:|",
    ]
    for count in INSTANCE_COUNTS:
        key = str(count)
        r = rust["memory"][key]
        n = node["memory"].get(key, {})
        lines.append(
            f"| {count} | {fmt_kb(r['idle_rss_kb'])} | {fmt_kb(r['active_rss_kb'])} | "
            f"{fmt_kb(n.get('idle_rss_kb', 0))} | {fmt_kb(n.get('active_rss_kb', 0))} |"
        )
    lines += [
        "",
        "## Request latency (ms)",
        "",
        "| Operation | Rust p50 | Rust p95 | Rust p99 | Node p50 | Node p95 | Node p99 |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for op in ("instance_status", "list_chats", "get_messages", "send_text"):
        r = rust["latency"][op]
        n = node["latency"][op]
        lines.append(
            f"| {op} | {fmt_ms(r['p50_ms'])} | {fmt_ms(r['p95_ms'])} | {fmt_ms(r['p99_ms'])} | "
            f"{fmt_ms(n['p50_ms'])} | {fmt_ms(n['p95_ms'])} | {fmt_ms(n['p99_ms'])} |"
        )
    rb = rust["burst"]
    nb = node["burst"]
    lines += [
        "",
        "## Inbound / write burst",
        "",
        "| Target | msgs/sec | CPU % | Peak RSS KB |",
        "|---|---:|---:|---:|",
        f"| evolution-rust | {rb['msgs_per_sec']:.1f} | {rb['cpu_pct']:.1f} | {rb['peak_rss_kb']} |",
        f"| Node baseline | {nb['msgs_per_sec']:.1f} | {nb['cpu_pct']:.1f} | {nb['peak_rss_kb']} |",
        "",
    ]
    return "\n".join(lines) + "\n"


def main() -> int:
    RESULTS.mkdir(parents=True, exist_ok=True)
    if not RUST_BIN.exists():
        print("building release evolution-server...", flush=True)
        subprocess.check_call(
            ["cargo", "build", "-p", "evolution-server", "--release"], cwd=ROOT
        )

    node_url = os.environ.get("NODE_TARGET_URL", "").rstrip("/")
    node_key = os.environ.get("NODE_API_KEY", "bench-node-key")
    remote_node = bool(node_url)

    rust_port = free_port()
    rust_db = Path("/tmp/evolution-rust-bench-main.db")
    for suffix in ("", "-shm", "-wal"):
        candidate = Path(str(rust_db) + suffix)
        if candidate.exists():
            candidate.unlink()
    rust_env = os.environ.copy()
    rust_env.update(
        {
            "BIND_ADDR": f"127.0.0.1:{rust_port}",
            "DATABASE_URL": f"sqlite:{rust_db}?mode=rwc",
            "WHATSAPP_ENGINE": "mock",
            "BOOTSTRAP_SECRET": "bench-secret",
            "WORKER_DISABLED": "1",
            "RUST_LOG": "error",
        }
    )

    rust_cold = cold_start_rust(RUST_BIN)
    node_cold = 0.0 if remote_node else cold_start_node()

    rust_proc = Process([str(RUST_BIN)], rust_env)
    node_proc: Process | None = None
    try:
        rust_base = f"http://127.0.0.1:{rust_port}"
        wait_health(f"{rust_base}/health")
        boot = bootstrap_rust(rust_base, "bench-secret")
        rust_ids = create_rust_instances(
            rust_base, boot["overseer_token"], boot["tenant"]["id"], 1
        )
        rust_latency = measure_rust_latency(
            rust_base, boot["tenant_token"], rust_ids[0]
        )
        webhook_secret = rotate_webhook_secret(
            rust_base, boot["tenant_token"], rust_ids[0]
        )
        rust_burst_stats = rust_burst(
            rust_base,
            boot["tenant_token"],
            rust_ids[0],
            rust_proc.pid,
            webhook_secret,
        )

        if remote_node:
            node_base = node_url
            wait_health(f"{node_base}/health")
            instance = os.environ.get("NODE_INSTANCE", "bench-1")
            node_latency = measure_node_latency(node_base, node_key, instance)
            node_burst_stats = node_burst(node_base, instance, None)
            node_memory: dict[str, Any] = {}
            node_pid_note = "remote target; process RSS/CPU omitted"
        else:
            node_port = free_port()
            node_env = os.environ.copy()
            node_env.update(
                {"BIND_ADDR": f"127.0.0.1:{node_port}", "API_KEY": node_key}
            )
            node_proc = Process(["node", str(NODE_SERVER)], node_env)
            node_base = f"http://127.0.0.1:{node_port}"
            wait_health(f"{node_base}/health")
            names = create_node_instances(node_base, node_key, 1)
            node_latency = measure_node_latency(node_base, node_key, names[0])
            node_burst_stats = node_burst(node_base, names[0], node_proc.pid)
            node_memory = scale_node(node_key)
            node_pid_note = "local node-baseline process"

        rust_memory = scale_rust(RUST_BIN)
        node_bin = Path(subprocess.check_output(["which", "node"], text=True).strip())
        report = {
            "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "methodology": {
                "latency_samples": LATENCY_SAMPLES,
                "burst_messages": BURST_MESSAGES,
                "instance_counts": INSTANCE_COUNTS,
                "rust_engine": "mock",
                "node_target": node_url or "local-baseline",
                "node_process": node_pid_note,
            },
            "targets": {
                "evolution_rust": {
                    "cold_start_ms": rust_cold,
                    "artifact_bytes": RUST_BIN.stat().st_size,
                    "memory": rust_memory,
                    "latency": rust_latency,
                    "burst": rust_burst_stats,
                },
                "node": {
                    "cold_start_ms": node_cold,
                    "artifact_bytes": node_bin.stat().st_size + NODE_SERVER.stat().st_size,
                    "memory": node_memory,
                    "latency": node_latency,
                    "burst": node_burst_stats,
                },
            },
        }
        json_path = RESULTS / "latest.json"
        md_path = RESULTS / "latest.md"
        json_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        md_path.write_text(write_markdown(report), encoding="utf-8")
        print(md_path.read_text(encoding="utf-8"))
        print(f"wrote {json_path}")
        print(f"wrote {md_path}")
        return 0
    finally:
        rust_proc.stop()
        if node_proc is not None:
            node_proc.stop()


if __name__ == "__main__":
    sys.exit(main())
