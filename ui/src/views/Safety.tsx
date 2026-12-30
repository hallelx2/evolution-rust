import { useEffect, useState, type FormEvent } from "react";
import { api, type AuditLog, type FleetOverview, type RateLimit } from "../api";
import { ErrorState, HealthCard, Hero, Modal, Progress, Skeleton } from "../parts";

export function SafetyView({ tenantScope }: { tenantScope: string }) {
  const [overview, setOverview] = useState<FleetOverview | null>(null);
  const [limits, setLimits] = useState<Record<string, RateLimit>>({});
  const [alerts, setAlerts] = useState<AuditLog[]>([]);
  const [kill, setKill] = useState(false);
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    const next = await api.fleetOverview();
    setOverview(next);
    const entries = await Promise.all(
      next.instances.map(async (row) => [row.instance.id, await api.rateLimits(row.instance.id)] as const),
    );
    setLimits(Object.fromEntries(entries));
    const logs = await api.auditLogs("?limit=500");
    setAlerts(
      logs.filter((log) =>
        /breaker|pause|kill_switch|quiet|opt.?out|circuit/i.test(log.action),
      ),
    );
  }

  useEffect(() => {
    reload().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : "Failed to load safety"),
    );
  }, []);

  const rows = (overview?.instances ?? []).filter(
    (row) => !tenantScope || row.instance.tenant_id === tenantScope,
  );

  return (
    <section className="space-y-4">
      <Hero title="Safety" copy="Daily limits, warm-up, quiet hours, and the emergency kill-switch." />
      {error ? <ErrorState message={error} /> : null}
      {overview ? (
        <div className="grid gap-3 md:grid-cols-4">
          <HealthCard label="Paused" value={String(overview.paused)} detail="Operator or breaker" />
          <HealthCard label="Tripped" value={String(overview.tripped)} detail="Circuit open" />
          <HealthCard
            label="Sent today"
            value={String(overview.sent_today)}
            detail={
              overview.warmup_cap_total === null
                ? "No overall limit"
                : `Limit ${overview.warmup_cap_total}`
            }
          />
          <HealthCard label="Open breakers" value={String(overview.open_breakers)} detail="Need reset" />
        </div>
      ) : (
        <Skeleton />
      )}
      <WarmupCurve />
      <p className="text-xs text-[var(--text-3)]">
        Limits are yours to set, and start off. WhatsApp can restrict a number that suddenly sends a
        lot, so a warm-up is worth turning on for a new one: 15 messages a day for 3 days, 40 until
        day 7, 80 until day 14, then only your daily limit. A day starts at 00:00 UTC.
      </p>
      <datalist id="time-zones">
        {["UTC", ...Intl.supportedValuesOf("timeZone")].map((zone) => (
          <option key={zone} value={zone} />
        ))}
      </datalist>
      <div className="space-y-3">
        {rows.map((row) => {
          const limit = limits[row.instance.id];
          return (
            <article key={row.instance.id} className="card p-3">
              <div className="flex items-center justify-between">
                <p className="text-sm font-medium">{row.instance.name}</p>
                <button
                  className="switch h-5 w-9 border border-[var(--line)]"
                  style={{ background: row.paused ? "var(--red)" : "var(--elevated)" }}
                  onClick={() =>
                    (row.paused
                      ? api.resumeInstance(row.instance.id)
                      : api.pauseInstance(row.instance.id)
                    ).then(reload)
                  }
                />
              </div>
              <Progress
                value={row.unreplied_outbound}
                max={row.max_unreplied_outbound || 1}
              />
              <p className="mt-1 text-xs text-[var(--text-3)]">
                One-way {row.unreplied_outbound}/{row.max_unreplied_outbound}
              </p>
              {limit ? (
                <LimitEditor
                  key={`${limit.daily_cap}-${limit.warmup_started_at}`}
                  limit={limit}
                  today={row.effective_cap}
                  onSave={(body) => api.patchRateLimits(row.instance.id, body).then(reload)}
                />
              ) : null}
              {limit ? (
                <QuietEditor
                  key={`${limit.quiet_hours_start}-${limit.quiet_hours_end}-${limit.timezone}`}
                  limit={limit}
                  onSave={(body) => api.patchRateLimits(row.instance.id, body).then(reload)}
                />
              ) : null}
            </article>
          );
        })}
      </div>
      <div className="card p-3">
        <p className="text-sm font-medium">Pattern and breaker alerts</p>
        {alerts.length === 0 ? (
          <p className="mt-2 text-sm text-[var(--text-3)]">No safety events in the current log window.</p>
        ) : (
          alerts.slice(0, 12).map((log) => (
            <p key={log.id} className="mt-2 text-xs">
              <span className="mono text-[var(--text-2)]">{log.action}</span>
              <span className="ml-2 text-[var(--text-3)]">
                {new Date(log.created_at).toLocaleString()}
              </span>
            </p>
          ))
        )}
      </div>
      <button
        className="btn bg-[var(--red)] px-3 py-2 text-sm font-semibold text-white"
        onClick={() => setKill(true)}
      >
        Emergency kill-switch
      </button>
      {kill ? (
        <Modal title="Confirm kill-switch" onClose={() => setKill(false)}>
          <p className="text-sm text-[var(--text-2)]">Type STOP to pause every number in scope.</p>
          <input
            value={confirm}
            onChange={(event) => setConfirm(event.target.value)}
            className="input mt-3 w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          />
          <button
            disabled={confirm !== "STOP"}
            className="btn mt-3 bg-[var(--red)] px-3 py-2 text-sm text-white disabled:opacity-40"
            onClick={() =>
              api.killSwitch(true).then(() => {
                setKill(false);
                setConfirm("");
                return reload();
              })
            }
          >
            Pause fleet
          </button>
        </Modal>
      ) : null}
    </section>
  );
}

/** An empty daily limit means none; the warm-up starts on the day it is turned on. */
function LimitEditor({
  limit,
  today,
  onSave,
}: {
  limit: RateLimit;
  today: number | null;
  onSave: (body: { daily_cap: number | null; warmup_started_at?: string | null }) => Promise<void>;
}) {
  const [cap, setCap] = useState(limit.daily_cap === null ? "" : String(limit.daily_cap));
  const [warmup, setWarmup] = useState(limit.warmup_started_at !== null);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    const typed = cap.trim();
    if (typed && !/^[1-9]\d{0,6}$/.test(typed)) {
      setError("Use a whole number above 0, or leave it empty for no limit.");
      return;
    }
    setError(null);
    const changed = warmup !== (limit.warmup_started_at !== null);
    try {
      await onSave({
        daily_cap: typed ? Number(typed) : null,
        ...(changed ? { warmup_started_at: warmup ? new Date().toISOString() : null } : {}),
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to save the limit");
    }
  }

  return (
    <form onSubmit={submit} className="mt-3 flex flex-wrap items-center gap-3">
      <label className="flex items-center gap-2 text-xs text-[var(--text-2)]">
        Messages a day
        <input
          value={cap}
          onChange={(event) => setCap(event.target.value)}
          inputMode="numeric"
          placeholder="No limit"
          className="input w-24 border border-[var(--line)] bg-[var(--bg)] px-2 py-1 text-xs"
        />
      </label>
      <label className="flex items-center gap-2 text-xs text-[var(--text-2)]">
        <input
          type="checkbox"
          checked={warmup}
          onChange={(event) => setWarmup(event.target.checked)}
        />
        Warm up gradually
      </label>
      <button type="submit" className="btn border border-[var(--line)] px-2 py-1 text-xs">
        Save limit
      </button>
      <span className="text-xs text-[var(--text-3)]">
        Now: {today === null ? "no limit" : `${today} a day`}
      </span>
      {error ? (
        <p role="alert" className="w-full text-xs text-[var(--red)]">
          {error}
        </p>
      ) : null}
    </form>
  );
}

function QuietEditor({
  limit,
  onSave,
}: {
  limit: RateLimit;
  onSave: (body: {
    quiet_hours_start: number | null;
    quiet_hours_end: number | null;
    timezone: string;
  }) => Promise<void>;
}) {
  const [start, setStart] = useState(String(limit.quiet_hours_start ?? ""));
  const [end, setEnd] = useState(String(limit.quiet_hours_end ?? ""));
  const [tz, setTz] = useState(limit.timezone);
  const [error, setError] = useState<string | null>(null);
  // Older versions could save a window the worker ignores, such as 22 to 24.
  const inDay = (hour: number | null) => hour !== null && hour >= 0 && hour <= 23;
  const on =
    inDay(limit.quiet_hours_start) &&
    inDay(limit.quiet_hours_end) &&
    limit.quiet_hours_start !== limit.quiet_hours_end;

  async function submit(event: FormEvent) {
    event.preventDefault();
    const [from, until] = [start.trim(), end.trim()];
    const hour = /^([01]?\d|2[0-3])$/;
    if ((from || until) && !(hour.test(from) && hour.test(until) && Number(from) !== Number(until))) {
      setError("Use two different hours from 0 to 23, or leave both empty to turn quiet hours off.");
      return;
    }
    setError(null);
    try {
      await onSave({
        quiet_hours_start: from ? Number(from) : null,
        quiet_hours_end: until ? Number(until) : null,
        timezone: tz.trim(),
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to save quiet hours");
    }
  }

  return (
    <form onSubmit={submit} className="mt-3 flex flex-wrap items-center gap-3">
      <label className="flex items-center gap-2 text-xs text-[var(--text-2)]">
        Quiet from
        <input
          value={start}
          onChange={(event) => setStart(event.target.value)}
          inputMode="numeric"
          placeholder="Off"
          className="input w-16 border border-[var(--line)] bg-[var(--bg)] px-2 py-1 text-xs"
        />
      </label>
      <label className="flex items-center gap-2 text-xs text-[var(--text-2)]">
        until
        <input
          value={end}
          onChange={(event) => setEnd(event.target.value)}
          inputMode="numeric"
          placeholder="Off"
          className="input w-16 border border-[var(--line)] bg-[var(--bg)] px-2 py-1 text-xs"
        />
      </label>
      <label className="flex items-center gap-2 text-xs text-[var(--text-2)]">
        Time zone
        <input
          value={tz}
          onChange={(event) => setTz(event.target.value)}
          list="time-zones"
          className="input border border-[var(--line)] bg-[var(--bg)] px-2 py-1 text-xs"
        />
      </label>
      <button type="submit" className="btn border border-[var(--line)] px-2 py-1 text-xs">
        Save quiet hours
      </button>
      <span className="text-xs text-[var(--text-3)]">
        Now: {on ? `${limit.quiet_hours_start}:00 to ${limit.quiet_hours_end}:00` : "off"}
      </span>
      {error ? (
        <p role="alert" className="w-full text-xs text-[var(--red)]">
          {error}
        </p>
      ) : null}
    </form>
  );
}

function WarmupCurve() {
  return (
    <svg viewBox="0 0 240 80" className="card h-24 w-full p-2">
      <polyline
        fill="none"
        stroke="var(--accent)"
        strokeWidth="1.5"
        points="10,60 50,60 90,45 140,30 220,18"
      />
      <text x="10" y="76" fill="var(--text-3)" fontSize="8">
        T1 15
      </text>
      <text x="70" y="76" fill="var(--text-3)" fontSize="8">
        T2 40
      </text>
      <text x="130" y="76" fill="var(--text-3)" fontSize="8">
        T3 80
      </text>
      <text x="190" y="76" fill="var(--text-3)" fontSize="8">
        T4
      </text>
    </svg>
  );
}
