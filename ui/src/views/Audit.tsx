import { useCallback, useEffect, useMemo, useState } from "react";
import { api, PAGE_SIZE, type AuditLog, type Tenant } from "../api";
import { Drawer, Empty, ErrorState, Hero, Tiny } from "../parts";

export function AuditView({
  tenants,
  tenantScope,
}: {
  tenants: Tenant[];
  tenantScope: string;
}) {
  const [logs, setLogs] = useState<AuditLog[]>([]);
  const [outcome, setOutcome] = useState("");
  const [action, setAction] = useState("");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<AuditLog | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [hasEarlier, setHasEarlier] = useState(false);

  const load = useCallback(
    (before?: string) => {
      const params = new URLSearchParams();
      if (tenantScope) params.set("tenant_id", tenantScope);
      if (outcome) params.set("outcome", outcome);
      if (action) params.set("action", action);
      if (before) params.set("before", before);
      return api.auditLogs(`?${params}`);
    },
    [action, outcome, tenantScope],
  );

  useEffect(() => {
    let current = true;
    load()
      .then((rows) => {
        if (!current) return;
        setLogs(rows);
        setHasEarlier(rows.length === PAGE_SIZE);
      })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : "Failed to load audit logs");
      });
    return () => {
      current = false;
    };
  }, [load]);

  async function loadEarlier() {
    const oldest = logs.at(-1);
    if (!oldest) return;
    try {
      const rows = await load(oldest.id);
      // Ignore the answer if the filters changed meanwhile.
      setLogs((now) => (now.at(-1)?.id === oldest.id ? [...now, ...rows] : now));
      setHasEarlier(rows.length === PAGE_SIZE);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load audit logs");
    }
  }

  const filtered = logs.filter((log) =>
    search ? JSON.stringify(log).toLowerCase().includes(search.toLowerCase()) : true,
  );
  const buckets = useMemo(() => {
    const allowed = filtered.filter((log) => (log.outcome ?? "allowed") === "allowed").length;
    const blocked = filtered.filter((log) => log.outcome === "blocked").length;
    const failed = filtered.filter((log) => log.outcome === "failed").length;
    return [allowed, blocked, failed];
  }, [filtered]);

  return (
    <section className="space-y-4">
      <Hero title="Audit" copy="Append-only control-plane events." />
      {error ? <ErrorState message={error} /> : null}
      <OutcomeChart allowed={buckets[0]} blocked={buckets[1]} failed={buckets[2]} />
      <div className="flex flex-wrap gap-2">
        <select
          value={outcome}
          onChange={(event) => setOutcome(event.target.value)}
          className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-1.5 text-sm"
        >
          <option value="">All outcomes</option>
          <option value="allowed">allowed</option>
          <option value="blocked">blocked</option>
          <option value="failed">failed</option>
        </select>
        <input
          value={action}
          onChange={(event) => setAction(event.target.value)}
          className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-1.5 text-sm"
          placeholder="action"
        />
        <input
          value={search}
          onChange={(event) => setSearch(event.target.value)}
          className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-1.5 text-sm"
          placeholder="Search"
        />
      </div>
      {filtered.length === 0 ? (
        <Empty title="No events" copy="Mutating API calls append rows here." />
      ) : (
        <div className="card overflow-x-auto">
          <table className="min-w-full text-left text-sm">
            <thead className="text-xs text-[var(--text-3)]">
              <tr>
                <th className="px-3 py-2">When</th>
                <th className="px-3 py-2">Action</th>
                <th className="px-3 py-2">Outcome</th>
                <th className="px-3 py-2">Tenant</th>
              </tr>
            </thead>
            <tbody>
              {filtered.map((log) => (
                <tr
                  key={log.id}
                  className="cursor-pointer border-t border-[var(--line)]"
                  onClick={() => setSelected(log)}
                >
                  <td className="px-3 py-2 text-[var(--text-2)]">
                    {new Date(log.created_at).toLocaleString()}
                  </td>
                  <td className="mono px-3 py-2 text-xs">{log.action}</td>
                  <td className="px-3 py-2">{log.outcome ?? "allowed"}</td>
                  <td className="px-3 py-2">
                    {tenants.find((tenant) => tenant.id === log.tenant_id)?.name ?? "org"}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {hasEarlier ? <Tiny onClick={() => void loadEarlier()}>Show earlier</Tiny> : null}
      {selected ? (
        <Drawer title={selected.action} onClose={() => setSelected(null)}>
          <pre className="mono overflow-x-auto text-xs">{JSON.stringify(selected, null, 2)}</pre>
        </Drawer>
      ) : null}
    </section>
  );
}

function OutcomeChart({
  allowed,
  blocked,
  failed,
}: {
  allowed: number;
  blocked: number;
  failed: number;
}) {
  const total = Math.max(1, allowed + blocked + failed);
  return (
    <div className="card p-3">
      <svg viewBox="0 0 240 28" className="h-8 w-full">
        <rect x="0" y="8" width={(allowed / total) * 240} height="12" fill="var(--accent)" />
        <rect
          x={(allowed / total) * 240}
          y="8"
          width={(blocked / total) * 240}
          height="12"
          fill="var(--amber)"
        />
        <rect
          x={((allowed + blocked) / total) * 240}
          y="8"
          width={(failed / total) * 240}
          height="12"
          fill="var(--red)"
        />
      </svg>
      <p className="mt-2 text-xs text-[var(--text-3)]">
        Allowed {allowed} · Blocked {blocked} · Failed {failed}
      </p>
    </div>
  );
}
