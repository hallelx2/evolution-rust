import { useEffect, useState, type FormEvent } from "react";
import { api, type FleetOverview, type Instance, type PairingQr, type Tenant } from "../api";
import {
  Bars,
  Empty,
  ErrorState,
  HealthCard,
  Hero,
  Modal,
  Pill,
  Progress,
  Skeleton,
  Tiny,
} from "../parts";

export function FleetView({
  tenantScope,
  tenants,
}: {
  tenantScope: string;
  tenants: Tenant[];
}) {
  const [overview, setOverview] = useState<FleetOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pair, setPair] = useState(false);
  const [pairing, setPairing] = useState<{ id: string; name: string } | null>(null);

  async function reload() {
    try {
      setOverview(await api.fleetOverview());
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load fleet");
    }
  }

  useEffect(() => {
    void reload();
  }, []);

  const rows = (overview?.instances ?? []).filter(
    (row) => !tenantScope || row.instance.tenant_id === tenantScope,
  );
  const tenantName = Object.fromEntries(tenants.map((tenant) => [tenant.id, tenant.name]));

  if (!overview && !error) return <Skeleton />;

  return (
    <section className="space-y-4">
      <Hero title="Fleet" copy="Connected WhatsApp numbers, daily limits, and pairing." />
      {error ? <ErrorState message={error} /> : null}
      {overview ? (
        <div className="grid gap-3 md:grid-cols-4">
          <HealthCard
            label="Health"
            value={`${overview.connected} connected`}
            detail={`${overview.reconnecting} reconnecting · ${overview.paused} paused · ${overview.tripped} tripped`}
          />
          <HealthCard
            label="Sent today"
            value={
              overview.warmup_cap_total === null
                ? String(overview.sent_today)
                : `${overview.sent_today} / ${overview.warmup_cap_total}`
            }
            detail="Set daily limits in Safety"
          />
          <HealthCard
            label="Open breakers"
            value={String(overview.open_breakers)}
            detail="Reset from the row actions"
          />
          <HealthCard
            label="Awaiting approvals"
            value={String(overview.awaiting_approvals)}
            detail="Drafts, campaigns, calendar"
          />
        </div>
      ) : null}
      <div className="flex justify-end">
        <button
          className="btn bg-[var(--accent)] px-3 py-1.5 text-sm font-semibold text-[var(--accent-ink)]"
          onClick={() => setPair(true)}
        >
          Pair number
        </button>
      </div>
      {rows.length === 0 ? (
        <Empty title="No numbers" copy="Pair a WhatsApp number to start the fleet." />
      ) : (
        <div className="card overflow-x-auto">
          <table className="min-w-full text-left text-sm">
            <thead className="text-xs text-[var(--text-3)]">
              <tr>
                <th className="px-3 py-2">Number</th>
                <th className="px-3 py-2">Tenant</th>
                <th className="px-3 py-2">Health</th>
                <th className="px-3 py-2">Warm-up</th>
                <th className="px-3 py-2">Sent today</th>
                <th className="px-3 py-2">24h</th>
                <th className="px-3 py-2">Breaker</th>
                <th className="px-3 py-2">Actions</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={row.instance.id} className="border-t border-[var(--line)]">
                  <td className="px-3 py-2">
                    <p>{row.instance.name}</p>
                    <p className="mono text-xs text-[var(--text-3)]">
                      {row.instance.engine_name} · {row.instance.engine_kind ?? "engine"}
                    </p>
                  </td>
                  <td className="px-3 py-2">{tenantName[row.instance.tenant_id] ?? row.instance.tenant_id}</td>
                  <td className="px-3 py-2">
                    <Pill tone={healthTone(row.health)}>{row.health}</Pill>
                  </td>
                  <td className="px-3 py-2">
                    {row.warmup_day === null ? "Off" : `${row.warmup_tier} · day ${row.warmup_day}`}
                  </td>
                  <td className="px-3 py-2">
                    {row.effective_cap === null ? null : (
                      <Progress value={row.sent_today} max={row.effective_cap} />
                    )}
                    <p className="text-xs text-[var(--text-3)]">
                      {row.effective_cap === null
                        ? `${row.sent_today} sent · no limit`
                        : `${row.sent_today}/${row.effective_cap}`}
                    </p>
                  </td>
                  <td className="px-3 py-2">
                    <Bars values={row.heartbeat} />
                  </td>
                  <td className="px-3 py-2">
                    <Pill tone={row.circuit_open ? "red" : "zinc"}>
                      {row.circuit_open ? "open" : "closed"}
                    </Pill>
                  </td>
                  <td className="px-3 py-2">
                    <div className="flex flex-wrap gap-1">
                      <Tiny onClick={() => setPairing({ id: row.instance.id, name: row.instance.name })}>QR</Tiny>
                      {row.paused ? (
                        <Tiny onClick={() => api.resumeInstance(row.instance.id).then(reload)}>
                          Resume
                        </Tiny>
                      ) : (
                        <Tiny onClick={() => api.pauseInstance(row.instance.id).then(reload)}>
                          Pause
                        </Tiny>
                      )}
                      <Tiny onClick={() => api.resetBreaker(row.instance.id).then(reload)}>
                        Reset
                      </Tiny>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {pair ? (
        <PairModal
          tenants={tenants}
          onClose={() => setPair(false)}
          onCreated={async (instance) => {
            setPair(false);
            await reload();
            setPairing({ id: instance.id, name: instance.name });
          }}
        />
      ) : null}
      {pairing ? (
        <PairingDialog
          id={pairing.id}
          name={pairing.name}
          onClose={() => {
            setPairing(null);
            void reload();
          }}
        />
      ) : null}
    </section>
  );
}

function PairingDialog({
  id,
  name,
  onClose,
}: {
  id: string;
  name: string;
  onClose: () => void;
}) {
  const [qr, setQr] = useState<PairingQr | null>(null);
  const [phone, setPhone] = useState("");
  const [code, setCode] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // WhatsApp replaces the QR code within a minute, so keep asking.
  useEffect(() => {
    let open = true;
    let timer = 0;
    async function poll() {
      try {
        const next = await api.instanceQr(id);
        if (!open) return;
        setQr(next);
        setError(null);
        if (next.state === "open") return;
      } catch (err) {
        if (!open) return;
        setError(err instanceof Error ? err.message : "Could not get a QR code");
      }
      timer = window.setTimeout(() => void poll(), 4000);
    }
    void poll();
    return () => {
      open = false;
      window.clearTimeout(timer);
    };
  }, [id]);

  async function requestCode() {
    setBusy(true);
    try {
      setCode((await api.pairingCode(id, phone)).code);
      setError(null);
    } catch (err) {
      setCode(null);
      setError(err instanceof Error ? err.message : "Could not get a pairing code");
    } finally {
      setBusy(false);
    }
  }

  const linked = qr?.state === "open";
  return (
    <Modal title={`Pair ${name}`} onClose={onClose}>
      {linked ? (
        <p className="text-sm">This number is linked.</p>
      ) : (
        <>
          <p className="text-sm text-[var(--text-2)]">
            On your phone, open WhatsApp, then Linked devices, and scan this code.
          </p>
          {qr?.base64 ? (
            <img
              alt="Pairing QR"
              className="mx-auto mt-4 h-48 w-48 bg-white p-2"
              src={qr.base64.startsWith("data:") ? qr.base64 : `data:image/png;base64,${qr.base64}`}
            />
          ) : (
            <p className="mt-4 text-center text-sm text-[var(--text-3)]">
              {qr ? "No QR code yet" : "Asking WhatsApp for a code"}
            </p>
          )}
          <form
            className="mt-4 border-t border-[var(--line)] pt-4"
            onSubmit={(event) => {
              event.preventDefault();
              void requestCode();
            }}
          >
            <label className="text-sm text-[var(--text-2)]" htmlFor="pair-phone">
              Or link with the phone number
            </label>
            <div className="mt-2 flex gap-2">
              <input
                id="pair-phone"
                className="input min-w-0 flex-1 border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
                type="tel"
                placeholder="+234 801 234 5678"
                value={phone}
                onChange={(event) => setPhone(event.target.value)}
              />
              <button className="btn px-3 py-1.5 text-sm" disabled={busy || !phone.trim()}>
                Get code
              </button>
            </div>
            {code ? (
              <p className="mt-3 text-center">
                <span className="mono text-lg">{code}</span>
                <span className="block text-xs text-[var(--text-3)]">
                  Type it on your phone within three minutes.
                </span>
              </p>
            ) : null}
          </form>
        </>
      )}
      {error ? (
        <div className="mt-3">
          <ErrorState message={error} />
        </div>
      ) : null}
    </Modal>
  );
}

function PairModal({
  tenants,
  onClose,
  onCreated,
}: {
  tenants: Tenant[];
  onClose: () => void;
  onCreated: (instance: Instance) => void;
}) {
  const [tenantId, setTenantId] = useState(tenants[0]?.id ?? "");
  const [name, setName] = useState("");
  const [nameError, setNameError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    setError(null);
    if (!name.trim()) {
      setNameError("Give this number a name.");
      return;
    }
    setBusy(true);
    try {
      const instance = await api.createInstance({ tenant_id: tenantId, name: name.trim() });
      onCreated(instance);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to pair number");
      setBusy(false);
    }
  }

  return (
    <Modal title="Pair number" onClose={onClose}>
      <form onSubmit={submit} className="space-y-3">
        <label className="block text-sm text-[var(--text-2)]">
          Team or client
          <select
            value={tenantId}
            onChange={(event) => setTenantId(event.target.value)}
            className="input mt-2 w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          >
            {tenants.map((tenant) => (
              <option key={tenant.id} value={tenant.id}>
                {tenant.name}
              </option>
            ))}
          </select>
        </label>
        <label className="block text-sm text-[var(--text-2)]">
          Display name
          <input
            value={name}
            onChange={(event) => {
              setName(event.target.value);
              setNameError(null);
            }}
            aria-invalid={nameError !== null}
            aria-describedby={nameError ? "pair-name-error" : undefined}
            data-autofocus
            className="input mt-2 w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
            placeholder="Sales phone"
          />
        </label>
        {nameError ? (
          <p id="pair-name-error" role="alert" className="text-sm text-[var(--red)]">
            {nameError}
          </p>
        ) : null}
        {error ? <ErrorState message={error} /> : null}
        <button disabled={busy} className="btn bg-[var(--accent)] px-3 py-2 text-sm font-semibold text-[var(--accent-ink)]">
          {busy ? "Creating…" : "Create and show QR"}
        </button>
      </form>
    </Modal>
  );
}

function healthTone(health: string): "green" | "amber" | "red" | "sky" | "zinc" {
  if (health === "connected") return "green";
  if (health === "paused") return "amber";
  if (health === "tripped") return "red";
  return "sky";
}
