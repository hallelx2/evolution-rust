import { useEffect, useState, type FormEvent } from "react";
import { api, type CalendarSlot, type Instance } from "../api";
import { Drawer, ErrorState, Hero, Tiny } from "../parts";

export function CalendarView({ tenantScope }: { tenantScope: string }) {
  const [slots, setSlots] = useState<CalendarSlot[]>([]);
  const [mode, setMode] = useState<"week" | "month">("week");
  const [selected, setSelected] = useState<CalendarSlot | null>(null);
  const [creating, setCreating] = useState(false);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    const [slotRows, instanceRows] = await Promise.all([api.calendar(), api.instances()]);
    setSlots(slotRows.filter((slot) => !tenantScope || slot.tenant_id === tenantScope));
    setInstances(instanceRows);
  }

  useEffect(() => {
    reload().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : "Failed to load calendar"),
    );
  }, [tenantScope]);

  const days = mode === "week" ? 7 : 30;
  const today = new Date();
  const cells = Array.from({ length: days }, (_, index) => {
    const date = new Date(today);
    date.setDate(today.getDate() + index);
    const key = date.toISOString().slice(0, 10);
    return {
      key,
      label: date.toLocaleDateString(undefined, { weekday: "short", day: "numeric" }),
      items: slots.filter((slot) => slot.scheduled_at.startsWith(key)),
    };
  });

  return (
    <section className="space-y-4">
      <Hero title="Calendar" copy="Week and month slots across WhatsApp numbers." />
      {error ? <ErrorState message={error} /> : null}
      <div className="flex gap-2">
        {(["week", "month"] as const).map((value) => (
          <button
            key={value}
            onClick={() => setMode(value)}
            className={`btn px-3 py-1.5 text-xs ${
              mode === value
                ? "bg-[var(--accent)] text-[var(--accent-ink)]"
                : "border border-[var(--line)]"
            }`}
          >
            {value}
          </button>
        ))}
        <button
          className="btn bg-[var(--accent)] px-3 py-1.5 text-xs font-semibold text-[var(--accent-ink)]"
          onClick={() => setCreating(true)}
        >
          New slot
        </button>
      </div>
      <div className={`grid gap-2 ${mode === "week" ? "md:grid-cols-7" : "md:grid-cols-5"}`}>
        {cells.map((cell) => (
          <div key={cell.key} className="card min-h-28 p-2">
            <p className="text-xs text-[var(--text-3)]">{cell.label}</p>
            {cell.items.map((item) => (
              <button
                key={item.id}
                onClick={() => setSelected(item)}
                className="mt-2 block w-full rounded-[6px] px-2 py-1 text-left text-xs"
                style={{ background: slotColor(item.status) }}
              >
                {item.title}
              </button>
            ))}
          </div>
        ))}
      </div>
      {selected ? (
        <Drawer title={selected.title} onClose={() => setSelected(null)}>
          <p className="text-sm text-[var(--text-2)]">Status: {selected.status}</p>
          <p className="mono mt-2 text-xs">{selected.recipient}</p>
          <p className="mt-2 text-sm">{selected.body ?? "No body yet."}</p>
          <div className="mt-4 flex flex-wrap gap-2">
            <Tiny
              onClick={() =>
                api.draftSlot(selected.id, selected.body || selected.title).then(reload)
              }
            >
              Draft
            </Tiny>
            <Tiny onClick={() => api.approveSlot(selected.id).then(reload)}>Approve</Tiny>
            <Tiny
              onClick={() =>
                api
                  .rescheduleSlot(selected.id, new Date(Date.now() + 86400000).toISOString())
                  .then(reload)
              }
            >
              Reschedule +1d
            </Tiny>
          </div>
          <p className="mt-3 text-xs text-[var(--text-3)]">
            {instances.find((item) => item.id === selected.instance_id)?.name}
          </p>
        </Drawer>
      ) : null}
      {creating ? (
        <SlotCreateDrawer
          instances={instances}
          tenantScope={tenantScope}
          onClose={() => setCreating(false)}
          onCreated={async () => {
            setCreating(false);
            await reload();
          }}
        />
      ) : null}
    </section>
  );
}

function SlotCreateDrawer({
  instances,
  tenantScope,
  onClose,
  onCreated,
}: {
  instances: Instance[];
  tenantScope: string;
  onClose: () => void;
  onCreated: () => Promise<void>;
}) {
  const [instanceId, setInstanceId] = useState(instances[0]?.id ?? "");
  const [recipient, setRecipient] = useState("");
  const [title, setTitle] = useState("");
  const [when, setWhen] = useState(() => new Date(Date.now() + 3600000).toISOString().slice(0, 16));
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    try {
      await api.planSlots({
        tenant_id: tenantScope || undefined,
        slots: [
          {
            instance_id: instanceId,
            recipient,
            title,
            scheduled_at: new Date(when).toISOString(),
          },
        ],
      });
      await onCreated();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to plan slot");
    }
  }

  return (
    <Drawer title="New slot" onClose={onClose}>
      <form onSubmit={submit} className="space-y-3">
        <select
          value={instanceId}
          onChange={(event) => setInstanceId(event.target.value)}
          className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
        >
          {instances.map((instance) => (
            <option key={instance.id} value={instance.id}>
              {instance.name}
            </option>
          ))}
        </select>
        <input
          value={title}
          onChange={(event) => setTitle(event.target.value)}
          className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          placeholder="Title"
        />
        <input
          value={recipient}
          onChange={(event) => setRecipient(event.target.value)}
          className="input mono w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          placeholder="recipient JID"
        />
        <input
          type="datetime-local"
          value={when}
          onChange={(event) => setWhen(event.target.value)}
          className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
        />
        {error ? <ErrorState message={error} /> : null}
        <button className="btn bg-[var(--accent)] px-3 py-2 text-sm font-semibold text-[var(--accent-ink)]">
          Create idea
        </button>
      </form>
    </Drawer>
  );
}

function slotColor(status: string) {
  if (status === "sent") return "color-mix(in srgb, var(--accent) 20%, transparent)";
  if (status === "failed") return "color-mix(in srgb, var(--red) 20%, transparent)";
  if (status === "queued") return "color-mix(in srgb, var(--sky) 20%, transparent)";
  if (status === "approved") return "color-mix(in srgb, var(--accent) 12%, transparent)";
  return "var(--elevated)";
}
