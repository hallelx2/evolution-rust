import { useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import {
  api,
  getToken,
  setToken,
  type Approval,
  type AuditLog,
  type CalendarSlot,
  type Campaign,
  type Chat,
  type InboundMessage,
  type Instance,
  type InstanceStatus,
  type Me,
  type Message,
  type Organization,
  type PairingQr,
  type Tenant,
} from "./api";

type View = "fleet" | "inbox" | "outreach" | "approvals" | "audit";

const NAV: { id: View; label: string; hint: string }[] = [
  { id: "fleet", label: "Fleet", hint: "Orgs, tenants, numbers" },
  { id: "inbox", label: "Inbox", hint: "Tenant-scoped threads" },
  { id: "outreach", label: "Outreach", hint: "Campaigns & calendar" },
  { id: "approvals", label: "Approvals", hint: "Staged agent sends" },
  { id: "audit", label: "Audit", hint: "Append-only trail" },
];

export default function App() {
  const [tokenInput, setTokenInput] = useState(getToken() ?? "");
  const [me, setMe] = useState<Me | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [view, setView] = useState<View>("fleet");
  const [navOpen, setNavOpen] = useState(false);

  useEffect(() => {
    const path = window.location.pathname.replace(/^\//, "") as View | "";
    if (NAV.some((item) => item.id === path)) setView(path as View);
  }, []);

  useEffect(() => {
    if (!getToken()) return;
    api
      .me()
      .then(setMe)
      .catch(() => {
        setToken(null);
        setMe(null);
      });
  }, []);

  function navigate(next: View) {
    setView(next);
    setNavOpen(false);
    window.history.replaceState({}, "", next === "fleet" ? "/" : `/${next}`);
  }

  async function login(event: FormEvent) {
    event.preventDefault();
    setError(null);
    setToken(tokenInput.trim());
    try {
      setMe(await api.me());
    } catch (err) {
      setToken(null);
      setMe(null);
      setError(err instanceof Error ? err.message : "Unable to sign in");
    }
  }

  if (!me) {
    return (
      <main className="mx-auto flex min-h-screen max-w-md flex-col justify-center px-6">
        <p className="text-xs font-semibold tracking-[0.28em] text-emerald-400 uppercase">
          Evolution Overseer
        </p>
        <h1 className="mt-3 text-3xl font-semibold tracking-tight text-white">
          Sign in to the control plane
        </h1>
        <p className="mt-2 text-sm leading-6 text-slate-400">
          Paste a scoped bearer token. The UI talks only to this binary&apos;s
          `/api` routes.
        </p>
        <form onSubmit={login} className="mt-8 space-y-4">
          <label className="block text-sm text-slate-300">
            Bearer token
            <input
              value={tokenInput}
              onChange={(event) => setTokenInput(event.target.value)}
              className="mt-2 w-full rounded-xl border border-slate-700 bg-slate-950/70 px-3 py-2.5 text-sm text-white outline-none ring-emerald-400/40 focus:ring-2"
              placeholder="evr_..."
              autoComplete="off"
            />
          </label>
          {error ? <p className="text-sm text-rose-300">{error}</p> : null}
          <button
            type="submit"
            className="w-full rounded-xl bg-emerald-400 px-4 py-2.5 text-sm font-semibold text-slate-950 hover:bg-emerald-300"
          >
            Enter Overseer
          </button>
        </form>
      </main>
    );
  }

  return (
    <div className="min-h-screen lg:grid lg:grid-cols-[260px_1fr]">
      <aside
        className={`border-b border-slate-800 bg-slate-950/70 lg:border-r lg:border-b-0 ${
          navOpen ? "block" : "hidden lg:block"
        }`}
      >
        <div className="flex items-center justify-between px-5 py-5">
          <div>
            <p className="text-[11px] font-semibold tracking-[0.28em] text-emerald-400 uppercase">
              Overseer
            </p>
            <p className="mt-1 text-sm text-slate-400">
              {me.scope.kind === "overseer" ? "Organization scope" : "Tenant scope"}
            </p>
          </div>
        </div>
        <nav className="space-y-1 px-3 pb-4">
          {NAV.map((item) => (
            <button
              key={item.id}
              onClick={() => navigate(item.id)}
              className={`flex w-full flex-col rounded-xl px-3 py-2.5 text-left ${
                view === item.id
                  ? "bg-emerald-400/10 text-white"
                  : "text-slate-300 hover:bg-slate-900"
              }`}
            >
              <span className="text-sm font-medium">{item.label}</span>
              <span className="text-xs text-slate-500">{item.hint}</span>
            </button>
          ))}
        </nav>
        <div className="px-5 pb-5">
          <button
            onClick={() => {
              setToken(null);
              setMe(null);
            }}
            className="text-xs text-slate-500 hover:text-slate-300"
          >
            Sign out
          </button>
        </div>
      </aside>
      <div>
        <header className="flex items-center justify-between border-b border-slate-800 px-4 py-3 lg:hidden">
          <p className="text-sm font-semibold text-white">Overseer</p>
          <button
            onClick={() => setNavOpen((open) => !open)}
            className="rounded-lg border border-slate-700 px-3 py-1.5 text-xs text-slate-200"
          >
            Menu
          </button>
        </header>
        <main className="px-4 py-6 sm:px-8">
          {view === "fleet" ? <FleetView me={me} /> : null}
          {view === "inbox" ? <InboxView me={me} /> : null}
          {view === "outreach" ? <OutreachView /> : null}
          {view === "approvals" ? <ApprovalsView /> : null}
          {view === "audit" ? <AuditView me={me} /> : null}
        </main>
      </div>
    </div>
  );
}

function FleetView({ me }: { me: Me }) {
  const [org, setOrg] = useState<Organization | null>(null);
  const [tenants, setTenants] = useState<Tenant[]>([]);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [statuses, setStatuses] = useState<Record<string, InstanceStatus>>({});
  const [qr, setQr] = useState<PairingQr | null>(null);
  const [qrInstance, setQrInstance] = useState<Instance | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    Promise.all([api.organization(), api.tenants(), api.instances()])
      .then(([organization, tenantRows, instanceRows]) => {
        setOrg(organization);
        setTenants(tenantRows);
        setInstances(instanceRows);
        instanceRows.forEach((instance) => {
          api
            .instanceStatus(instance.id)
            .then((status) =>
              setStatuses((current) => ({ ...current, [instance.id]: status })),
            )
            .catch(() => undefined);
        });
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load fleet"),
      );
  }, []);

  const tenantName = useMemo(() => {
    return Object.fromEntries(tenants.map((tenant) => [tenant.id, tenant.name]));
  }, [tenants]);

  async function openQr(instance: Instance) {
    setQrInstance(instance);
    try {
      setQr(await api.instanceQr(instance.id));
    } catch (err) {
      setQr(null);
      setQrInstance(null);
      setError(err instanceof Error ? err.message : "Unable to load pairing code");
    }
  }

  return (
    <section className="space-y-6">
      <Header
        kicker="Fleet"
        title={org?.name ?? "Organization"}
        copy="Live WhatsApp numbers, tenant ownership, and pairing state."
      />
      {error ? <Banner>{error}</Banner> : null}
      <div className="grid gap-4 md:grid-cols-3">
        <Stat label="Tenants" value={String(tenants.length)} />
        <Stat label="Numbers" value={String(instances.length)} />
        <Stat
          label="Scope"
          value={me.scope.kind === "overseer" ? "Overseer" : "Tenant"}
        />
      </div>
      <div className="grid gap-4 lg:grid-cols-2">
        {tenants.map((tenant) => (
          <article
            key={tenant.id}
            className="rounded-2xl border border-slate-800 bg-slate-950/50 p-5"
          >
            <div className="flex items-start justify-between gap-3">
              <div>
                <h2 className="text-lg font-semibold text-white">{tenant.name}</h2>
                <p className="mt-1 font-mono text-xs text-slate-500">{tenant.id}</p>
              </div>
              <span className="rounded-full bg-slate-800 px-2.5 py-1 text-xs text-slate-300">
                {(() => {
                  const count = instances.filter((item) => item.tenant_id === tenant.id).length;
                  return `${count} ${count === 1 ? "line" : "lines"}`;
                })()}
              </span>
            </div>
            <div className="mt-4 space-y-3">
              {instances
                .filter((instance) => instance.tenant_id === tenant.id)
                .map((instance) => {
                  const state = statuses[instance.id]?.state ?? instance.status;
                  return (
                    <div
                      key={instance.id}
                      className="flex items-center justify-between rounded-xl border border-slate-800 bg-slate-900/60 px-3 py-3"
                    >
                      <div>
                        <p className="text-sm font-medium text-white">{instance.name}</p>
                        <p className="text-xs text-slate-500">{instance.engine_name}</p>
                      </div>
                      <div className="flex items-center gap-2">
                        <StatusBadge state={state} />
                        <button
                          onClick={() => openQr(instance)}
                          className="rounded-lg border border-emerald-500/40 px-2.5 py-1 text-xs text-emerald-300 hover:bg-emerald-400/10"
                        >
                          Pair
                        </button>
                      </div>
                    </div>
                  );
                })}
            </div>
          </article>
        ))}
      </div>
      {qr && qrInstance ? (
        <Drawer title={`Pair ${qrInstance.name}`} onClose={() => setQr(null)}>
          <p className="text-sm text-slate-400">
            Scan this code from WhatsApp → Linked devices. Tenant{" "}
            {tenantName[qrInstance.tenant_id] ?? qrInstance.tenant_id}.
          </p>
          <div className="mt-4 rounded-2xl border border-slate-800 bg-slate-950 p-4">
            {qr.base64 ? (
              <img
                alt="WhatsApp pairing QR"
                src={qr.base64.startsWith("data:") ? qr.base64 : `data:image/png;base64,${qr.base64}`}
                className="mx-auto h-56 w-56 rounded-xl bg-white p-3"
              />
            ) : (
              <p className="text-center font-mono text-lg tracking-[0.2em] text-emerald-300">
                {qr.code ?? "QR unavailable"}
              </p>
            )}
            <p className="mt-3 text-center text-xs text-slate-500">
              Engine state: {qr.state}
            </p>
          </div>
        </Drawer>
      ) : null}
    </section>
  );
}

function InboxView({ me }: { me: Me }) {
  const [tenants, setTenants] = useState<Tenant[]>([]);
  const [tenantId, setTenantId] = useState(
    me.scope.kind === "tenant" ? me.scope.tenant_id : "",
  );
  const [instances, setInstances] = useState<Instance[]>([]);
  const [instanceId, setInstanceId] = useState("");
  const [chats, setChats] = useState<Chat[]>([]);
  const [chatId, setChatId] = useState("");
  const [messages, setMessages] = useState<Message[]>([]);
  const [inbound, setInbound] = useState<InboundMessage[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    Promise.all([api.tenants(), api.instances(), api.inbound()])
      .then(([tenantRows, instanceRows, inboundRows]) => {
        setTenants(tenantRows);
        setInstances(instanceRows);
        setInbound(inboundRows);
        setTenantId((current) => {
          if (current) return current;
          if (me.scope.kind === "tenant") return me.scope.tenant_id;
          return tenantRows[0]?.id ?? "";
        });
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load inbox"),
      );
  }, [me.scope]);

  const visibleInstances = instances.filter(
    (instance) => !tenantId || instance.tenant_id === tenantId,
  );

  useEffect(() => {
    if (!instanceId && visibleInstances[0]) setInstanceId(visibleInstances[0].id);
  }, [instanceId, visibleInstances]);

  useEffect(() => {
    if (!instanceId) return;
    api
      .chats(instanceId)
      .then((rows) => {
        const inboundChats = inbound
          .filter((item) => item.instance_id === instanceId)
          .map((item) => ({
            remote_jid: item.chat_id,
            name: item.push_name,
            unread_count: null,
          }));
        const merged = [...rows];
        for (const chat of inboundChats) {
          if (!merged.some((item) => item.remote_jid === chat.remote_jid)) {
            merged.push(chat);
          }
        }
        setChats(merged);
        setChatId((current) => current || merged[0]?.remote_jid || "");
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load chats"),
      );
  }, [inbound, instanceId]);

  useEffect(() => {
    if (!instanceId || !chatId) return;
    api
      .messages(instanceId, chatId)
      .then(setMessages)
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load messages"),
      );
  }, [chatId, instanceId]);

  const thread = [
    ...messages.map((message) => ({
      id: message.id,
      fromMe: message.from_me,
      text: message.text ?? "",
      meta: message.chat_id,
    })),
    ...inbound
      .filter((item) => item.instance_id === instanceId && item.chat_id === chatId)
      .map((item) => ({
        id: item.provider_message_id,
        fromMe: item.from_me,
        text: item.text ?? "",
        meta: item.push_name ?? item.chat_id,
      })),
  ];

  return (
    <section className="space-y-6">
      <Header
        kicker="Inbox"
        title="Unified tenant inbox"
        copy="Switch tenants, inspect chats, and read persisted inbound webhook messages."
      />
      {error ? <Banner>{error}</Banner> : null}
      <div className="flex flex-wrap gap-3">
        <Select
          label="Tenant"
          value={tenantId}
          onChange={setTenantId}
          options={tenants.map((tenant) => ({ value: tenant.id, label: tenant.name }))}
          disabled={me.scope.kind === "tenant"}
        />
        <Select
          label="Number"
          value={instanceId}
          onChange={setInstanceId}
          options={visibleInstances.map((instance) => ({
            value: instance.id,
            label: instance.name,
          }))}
        />
      </div>
      <div className="grid min-h-[520px] overflow-hidden rounded-2xl border border-slate-800 lg:grid-cols-[280px_1fr]">
        <div className="border-b border-slate-800 lg:border-r lg:border-b-0">
          {chats.length === 0 ? (
            <p className="p-4 text-sm text-slate-500">No chats on this number yet.</p>
          ) : (
            chats.map((chat) => (
              <button
                key={chat.remote_jid}
                onClick={() => setChatId(chat.remote_jid)}
                className={`block w-full border-b border-slate-800 px-4 py-3 text-left ${
                  chatId === chat.remote_jid ? "bg-emerald-400/10" : "hover:bg-slate-900"
                }`}
              >
                <p className="text-sm font-medium text-white">
                  {chat.name ?? chat.remote_jid}
                </p>
                <p className="text-xs text-slate-500">{chat.remote_jid}</p>
              </button>
            ))
          )}
        </div>
        <div className="flex flex-col bg-slate-950/40">
          <div className="border-b border-slate-800 px-4 py-3 text-sm text-slate-300">
            {chatId || "Select a chat"}
          </div>
          <div className="flex-1 space-y-3 overflow-y-auto p-4">
            {thread.map((item) => (
              <div
                key={item.id}
                className={`max-w-[80%] rounded-2xl px-3 py-2 text-sm ${
                  item.fromMe
                    ? "ml-auto bg-emerald-400 text-slate-950"
                    : "bg-slate-800 text-slate-100"
                }`}
              >
                <p>{item.text || "(no text)"}</p>
                <p className={`mt-1 text-[11px] ${item.fromMe ? "text-slate-800" : "text-slate-400"}`}>
                  {item.meta}
                </p>
              </div>
            ))}
          </div>
        </div>
      </div>
    </section>
  );
}

function OutreachView() {
  const [campaigns, setCampaigns] = useState<Campaign[] | null>(null);
  const [slots, setSlots] = useState<CalendarSlot[] | null>(null);
  const [mode, setMode] = useState<"week" | "month">("week");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    Promise.all([api.campaigns(), api.calendar()])
      .then(([campaignRows, slotRows]) => {
        setCampaigns(campaignRows);
        setSlots(slotRows);
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load outreach"),
      );
  }, []);

  const days = mode === "week" ? 7 : 30;
  const today = new Date();
  const cells = Array.from({ length: days }, (_, index) => {
    const date = new Date(today);
    date.setDate(today.getDate() + index);
    const key = date.toISOString().slice(0, 10);
    const items = (slots ?? []).filter((slot) => slot.scheduled_for?.startsWith(key));
    return { key, label: date.toLocaleDateString(undefined, { weekday: "short", day: "numeric" }), items };
  });

  return (
    <section className="space-y-6">
      <Header
        kicker="Outreach"
        title="Campaigns and content calendar"
        copy="Pipeline status and scheduled slots appear here when the campaigns slice is available."
      />
      {error ? <Banner>{error}</Banner> : null}
      {campaigns === null ? (
        <EmptySlice name="Campaign API" />
      ) : (
        <div className="grid gap-3 md:grid-cols-3">
          {["draft", "approved", "scheduled", "sending", "paused", "completed"].map((status) => (
            <article key={status} className="rounded-2xl border border-slate-800 bg-slate-950/50 p-4">
              <p className="text-xs tracking-[0.2em] text-slate-500 uppercase">{status}</p>
              <ul className="mt-3 space-y-2">
                {campaigns
                  .filter((campaign) => campaign.status === status)
                  .map((campaign) => (
                    <li key={campaign.id} className="text-sm text-white">
                      {campaign.name}
                    </li>
                  ))}
              </ul>
            </article>
          ))}
        </div>
      )}
      <div className="flex items-center justify-between">
        <h2 className="text-lg font-semibold text-white">Calendar</h2>
        <div className="flex gap-2">
          {(["week", "month"] as const).map((value) => (
            <button
              key={value}
              onClick={() => setMode(value)}
              className={`rounded-lg px-3 py-1.5 text-xs ${
                mode === value ? "bg-emerald-400 text-slate-950" : "border border-slate-700 text-slate-300"
              }`}
            >
              {value}
            </button>
          ))}
        </div>
      </div>
      {slots === null ? (
        <EmptySlice name="Calendar API" />
      ) : (
        <div className={`grid gap-2 ${mode === "week" ? "md:grid-cols-7" : "md:grid-cols-5"}`}>
          {cells.map((cell) => (
            <div key={cell.key} className="min-h-28 rounded-xl border border-slate-800 bg-slate-950/40 p-2">
              <p className="text-xs text-slate-500">{cell.label}</p>
              {cell.items.map((item) => (
                <p key={item.id} className="mt-2 rounded-md bg-emerald-400/10 px-2 py-1 text-xs text-emerald-200">
                  {item.title}
                </p>
              ))}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function ApprovalsView() {
  const [items, setItems] = useState<Approval[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    try {
      setItems(await api.approvals());
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load approvals");
    }
  }

  useEffect(() => {
    void reload();
  }, []);

  async function decide(id: string, decision: "approve" | "reject") {
    try {
      await api.decideApproval(id, decision);
      await reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Decision failed");
    }
  }

  return (
    <section className="space-y-6">
      <Header
        kicker="Approvals"
        title="Staged agent sends"
        copy="Review outbound drafts before they leave the fleet."
      />
      {error ? <Banner>{error}</Banner> : null}
      {items === null ? (
        <EmptySlice name="Approval API" />
      ) : items.length === 0 ? (
        <p className="text-sm text-slate-500">No staged sends waiting for review.</p>
      ) : (
        <div className="space-y-3">
          {items.map((item) => (
            <article
              key={item.id}
              className="flex flex-col gap-3 rounded-2xl border border-slate-800 bg-slate-950/50 p-4 sm:flex-row sm:items-center sm:justify-between"
            >
              <div>
                <p className="text-sm font-medium text-white">{item.preview ?? item.id}</p>
                <p className="text-xs text-slate-500">
                  {item.kind ?? "send"} · {item.status}
                </p>
              </div>
              <div className="flex gap-2">
                <button
                  onClick={() => decide(item.id, "reject")}
                  className="rounded-lg border border-slate-700 px-3 py-1.5 text-xs text-slate-200"
                >
                  Reject
                </button>
                <button
                  onClick={() => decide(item.id, "approve")}
                  className="rounded-lg bg-emerald-400 px-3 py-1.5 text-xs font-semibold text-slate-950"
                >
                  Approve
                </button>
              </div>
            </article>
          ))}
        </div>
      )}
    </section>
  );
}

function AuditView({ me }: { me: Me }) {
  const [logs, setLogs] = useState<AuditLog[]>([]);
  const [tenants, setTenants] = useState<Tenant[]>([]);
  const [action, setAction] = useState("");
  const [tenantId, setTenantId] = useState("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    Promise.all([api.auditLogs(), api.tenants()])
      .then(([rows, tenantRows]) => {
        setLogs(rows);
        setTenants(tenantRows);
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load audit logs"),
      );
  }, []);

  const actions = Array.from(new Set(logs.map((log) => log.action)));
  const filtered = logs.filter((log) => {
    if (action && log.action !== action) return false;
    if (tenantId && log.tenant_id !== tenantId) return false;
    return true;
  });

  return (
    <section className="space-y-6">
      <Header
        kicker="Audit"
        title="Append-only trail"
        copy="Filter mutating control-plane actions by tenant and action."
      />
      {error ? <Banner>{error}</Banner> : null}
      <div className="flex flex-wrap gap-3">
        <Select
          label="Action"
          value={action}
          onChange={setAction}
          options={[{ value: "", label: "All actions" }, ...actions.map((item) => ({ value: item, label: item }))]}
        />
        <Select
          label="Tenant"
          value={tenantId}
          onChange={setTenantId}
          disabled={me.scope.kind === "tenant"}
          options={[
            { value: "", label: "All tenants" },
            ...tenants.map((tenant) => ({ value: tenant.id, label: tenant.name })),
          ]}
        />
      </div>
      <div className="overflow-x-auto rounded-2xl border border-slate-800">
        <table className="min-w-full text-left text-sm">
          <thead className="bg-slate-950/80 text-xs tracking-wide text-slate-500 uppercase">
            <tr>
              <th className="px-4 py-3">When</th>
              <th className="px-4 py-3">Action</th>
              <th className="px-4 py-3">Resource</th>
              <th className="px-4 py-3">Tenant</th>
            </tr>
          </thead>
          <tbody>
            {filtered.map((log) => (
              <tr key={log.id} className="border-t border-slate-800">
                <td className="px-4 py-3 text-slate-400">
                  {new Date(log.created_at).toLocaleString()}
                </td>
                <td className="px-4 py-3 text-white">{log.action}</td>
                <td className="px-4 py-3 text-slate-300">
                  {log.resource_type}
                  {log.resource_id ? ` · ${log.resource_id.slice(0, 8)}` : ""}
                </td>
                <td className="px-4 py-3 font-mono text-xs text-slate-500">
                  {log.tenant_id ?? "org"}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function Header({ kicker, title, copy }: { kicker: string; title: string; copy: string }) {
  return (
    <div>
      <p className="text-[11px] font-semibold tracking-[0.28em] text-emerald-400 uppercase">
        {kicker}
      </p>
      <h1 className="mt-2 text-3xl font-semibold tracking-tight text-white">{title}</h1>
      <p className="mt-2 max-w-2xl text-sm leading-6 text-slate-400">{copy}</p>
    </div>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-2xl border border-slate-800 bg-slate-950/50 p-4">
      <p className="text-xs text-slate-500">{label}</p>
      <p className="mt-2 text-2xl font-semibold text-white">{value}</p>
    </div>
  );
}

function StatusBadge({ state }: { state: string }) {
  const open = state === "open";
  return (
    <span
      className={`rounded-full px-2.5 py-1 text-[11px] font-medium ${
        open ? "bg-emerald-400/15 text-emerald-300" : "bg-amber-400/15 text-amber-200"
      }`}
    >
      {state}
    </span>
  );
}

function Banner({ children }: { children: ReactNode }) {
  return (
    <p className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-sm text-rose-200">
      {children}
    </p>
  );
}

function EmptySlice({ name }: { name: string }) {
  return (
    <div className="rounded-2xl border border-dashed border-slate-700 bg-slate-950/40 p-5 text-sm text-slate-400">
      {name} is not available on this binary yet. The view will populate automatically
      when that slice is merged.
    </div>
  );
}

function Drawer({
  title,
  onClose,
  children,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <div className="fixed inset-0 z-20 flex justify-end bg-slate-950/70">
      <button className="flex-1" onClick={onClose} aria-label="Close pairing drawer" />
      <aside className="h-full w-full max-w-md border-l border-slate-800 bg-slate-950 p-6">
        <div className="flex items-center justify-between">
          <h2 className="text-lg font-semibold text-white">{title}</h2>
          <button onClick={onClose} className="text-sm text-slate-400">
            Close
          </button>
        </div>
        <div className="mt-4">{children}</div>
      </aside>
    </div>
  );
}

function Select({
  label,
  value,
  onChange,
  options,
  disabled,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  options: { value: string; label: string }[];
  disabled?: boolean;
}) {
  return (
    <label className="text-xs text-slate-400">
      {label}
      <select
        value={value}
        disabled={disabled}
        onChange={(event) => onChange(event.target.value)}
        className="mt-1 block min-w-48 rounded-xl border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white"
      >
        {options.map((option) => (
          <option key={option.value || option.label} value={option.value}>
            {option.label}
          </option>
        ))}
      </select>
    </label>
  );
}
