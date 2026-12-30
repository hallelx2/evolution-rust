import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  type FormEvent,
  type ReactNode,
} from "react";
import {
  api,
  ApiError,
  getToken,
  PAGE_SIZE,
  setToken,
  type Approval,
  type ApprovalDetail,
  type AuditLog,
  type CalendarSlot,
  type Campaign,
  type CampaignDetail,
  type Chat,
  type FleetOverview,
  type InboundMessage,
  type Instance,
  type Me,
  type Message,
  type PairingQr,
  type RateLimit,
  type Tenant,
  type TokenMeta,
  type WebhookDelivery,
  type WebhookSub,
  type Action,
  type AutomationRule,
  type Condition,
  type RuleInput,
} from "./api";

type View =
  | "fleet"
  | "inbox"
  | "approvals"
  | "automations"
  | "campaigns"
  | "calendar"
  | "safety"
  | "access"
  | "audit";

const NAV: { group: string; items: { id: View; path: string; label: string }[] }[] =
  [
    {
      group: "Operate",
      items: [
        { id: "fleet", path: "/", label: "Fleet" },
        { id: "inbox", path: "/inbox", label: "Inbox" },
        { id: "automations", path: "/automations", label: "Automations" },
      ],
    },
    {
      group: "Outreach",
      items: [
        { id: "approvals", path: "/approvals", label: "Approvals" },
        { id: "campaigns", path: "/campaigns", label: "Campaigns" },
        { id: "calendar", path: "/calendar", label: "Calendar" },
      ],
    },
    {
      group: "Governance",
      items: [
        { id: "safety", path: "/safety", label: "Safety" },
        { id: "access", path: "/access", label: "Access" },
        { id: "audit", path: "/audit", label: "Audit" },
      ],
    },
  ];

function NavIcon({ id }: { id: View }) {
  const common = {
    width: 16,
    height: 16,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.5,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
  };
  if (id === "fleet") {
    return (
      <svg {...common}>
        <rect x="3" y="4" width="7" height="7" rx="1.5" />
        <rect x="14" y="4" width="7" height="7" rx="1.5" />
        <rect x="3" y="13" width="7" height="7" rx="1.5" />
        <rect x="14" y="13" width="7" height="7" rx="1.5" />
      </svg>
    );
  }
  if (id === "inbox") {
    return (
      <svg {...common}>
        <path d="M4 6h16v12H4z" />
        <path d="M4 13h4l2 3h4l2-3h4" />
      </svg>
    );
  }
  if (id === "automations") {
    return (
      <svg {...common}>
        <path d="M13 3L5 14h6l-1 7 8-11h-6l1-7z" />
      </svg>
    );
  }
  if (id === "approvals") {
    return (
      <svg {...common}>
        <path d="M9 11l2 2 4-4" />
        <rect x="4" y="4" width="16" height="16" rx="2" />
      </svg>
    );
  }
  if (id === "campaigns") {
    return (
      <svg {...common}>
        <path d="M4 10v4h3l6 4V6L7 10H4z" />
        <path d="M16 9.5a4 4 0 010 5" />
      </svg>
    );
  }
  if (id === "calendar") {
    return (
      <svg {...common}>
        <rect x="4" y="5" width="16" height="15" rx="2" />
        <path d="M8 3v4M16 3v4M4 10h16" />
      </svg>
    );
  }
  if (id === "safety") {
    return (
      <svg {...common}>
        <path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6l8-3z" />
      </svg>
    );
  }
  if (id === "access") {
    return (
      <svg {...common}>
        <circle cx="8" cy="12" r="3" />
        <path d="M11 12h9M17 12v3" />
      </svg>
    );
  }
  return (
    <svg {...common}>
      <path d="M8 6h12M8 12h12M8 18h12" />
      <path d="M4 6h.01M4 12h.01M4 18h.01" />
    </svg>
  );
}

const PATH_VIEW: Record<string, View> = {
  "/": "fleet",
  "/inbox": "inbox",
  "/approvals": "approvals",
  "/automations": "automations",
  "/campaigns": "campaigns",
  "/calendar": "calendar",
  "/safety": "safety",
  "/access": "access",
  "/audit": "audit",
};

export default function App() {
  const [settingUp, setSettingUp] = useState(false);
  const [needsSetup, setNeedsSetup] = useState<boolean | null>(null);
  const [tokenInput, setTokenInput] = useState(getToken() ?? "");
  const [me, setMe] = useState<Me | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [view, setView] = useState<View>(PATH_VIEW[window.location.pathname] ?? "fleet");
  const [collapsed, setCollapsed] = useState(
    typeof window !== "undefined" ? window.innerWidth < 768 : false,
  );
  const [theme, setTheme] = useState<"dark" | "light">(
    (document.documentElement.getAttribute("data-theme") as "dark" | "light") ||
      "dark",
  );
  const [tenants, setTenants] = useState<Tenant[]>([]);
  const [tenantScope, setTenantScope] = useState("");
  const [palette, setPalette] = useState(false);
  const [alert, setAlert] = useState<string | null>(null);

  useEffect(() => {
    const onPop = () =>
      setView(PATH_VIEW[window.location.pathname] ?? "fleet");
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPalette((open) => !open);
      }
      if (event.key === "Escape") setPalette(false);
    };
    const onResize = () => {
      if (window.innerWidth < 768) setCollapsed(true);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
    };
  }, []);

  // An empty server opens on setup: there is no token to sign in with yet.
  function askIfNew() {
    api
      .needsSetup()
      .then((isNew) => {
        setNeedsSetup(isNew);
        setSettingUp(isNew);
      })
      .catch(() => setNeedsSetup(null));
  }

  useEffect(() => {
    if (!getToken()) {
      askIfNew();
      return;
    }
    api
      .me()
      .then(async (next) => {
        setMe(next);
        const [tenantRows, overview] = await Promise.all([
          api.tenants(),
          api.fleetOverview().catch(() => null),
        ]);
        setTenants(tenantRows);
        if (next.scope.kind !== "overseer") setTenantScope(next.scope.tenant_id);
        if (overview?.open_breakers) setAlert("breaker open");
        else if (overview?.paused) setAlert("paused");
        else setAlert(null);
      })
      .catch(() => {
        setToken(null);
        setMe(null);
        askIfNew();
      });
  }, []);

  function navigate(next: View) {
    const path = NAV.flatMap((group) => group.items).find((item) => item.id === next)
      ?.path;
    setView(next);
    window.history.pushState({}, "", path ?? "/");
    setPalette(false);
  }

  function toggleTheme() {
    const next = theme === "dark" ? "light" : "dark";
    setTheme(next);
    document.documentElement.setAttribute("data-theme", next);
    localStorage.setItem("overseer.theme", next);
  }

  async function login(event: FormEvent) {
    event.preventDefault();
    const token = tokenInput.trim();
    if (!token.startsWith("evr_")) {
      setError(
        needsSetup === false
          ? "That is not a sign-in token. Tokens start with evr_. The setup secret from .env only works once, and this server is already set up."
          : "That is not a sign-in token. Tokens start with evr_. If this is the setup secret from .env, use “New server? Set it up” below.",
      );
      return;
    }
    await signIn(token);
  }

  async function signIn(token: string) {
    setError(null);
    setToken(token);
    try {
      const next = await api.me();
      setMe(next);
      setNeedsSetup(false);
      setSettingUp(false);
      setTenants(await api.tenants());
    } catch (err) {
      setToken(null);
      setMe(null);
      setError(err instanceof Error ? err.message : "Unable to sign in");
    }
  }

  if (!me) {
    return (
      <main className="mx-auto flex min-h-screen max-w-md flex-col justify-center px-6">
        <p className="text-xs font-semibold tracking-[0.18em] text-[var(--accent)] uppercase">
          Overseer
        </p>
        {settingUp ? (
          <FirstSetup onSignIn={signIn} onCancel={() => setSettingUp(false)} />
        ) : (
          <>
        <h1 className="mt-3 text-2xl font-semibold">Sign in</h1>
        <p className="mt-2 text-sm text-[var(--text-2)]">
          Paste your token. It starts with <code className="mono">evr_</code> and was shown once,
          when this server was set up or the token was issued.
        </p>
        <form onSubmit={login} className="mt-8 space-y-4">
          <label className="block text-sm text-[var(--text-2)]">
            Sign-in token
            <input
              value={tokenInput}
              onChange={(event) => setTokenInput(event.target.value)}
              className="input mt-2 w-full border border-[var(--line)] bg-[var(--surface)] px-3 py-2 text-sm"
              placeholder="evr_..."
              autoComplete="off"
            />
          </label>
          {error ? <p className="text-sm text-[var(--red)]">{error}</p> : null}
          <button
            type="submit"
            className="btn w-full bg-[var(--accent)] px-4 py-2 text-sm font-semibold text-[var(--accent-ink)]"
          >
            Continue
          </button>
        </form>
        {needsSetup === false ? null : (
          <button
            type="button"
            onClick={() => {
              setError(null);
              setSettingUp(true);
            }}
            className="mt-6 text-left text-sm text-[var(--text-2)] underline"
          >
            New server? Set it up
          </button>
        )}
          </>
        )}
      </main>
    );
  }

  const sidebar = collapsed ? 64 : 232;

  return (
    <div className="min-h-screen" style={{ display: "grid", gridTemplateColumns: `${sidebar}px 1fr` }}>
      <aside className="border-r border-[var(--line)] bg-[var(--surface)]">
        <div className="flex items-center justify-between px-3 py-4">
          {!collapsed ? (
            <div>
              <p className="text-[11px] font-semibold tracking-[0.16em] text-[var(--accent)] uppercase">
                Overseer
              </p>
              <p className="text-xs text-[var(--text-3)]">
                {me.scope.kind === "overseer"
                  ? "Organization"
                  : me.scope.kind === "tenant"
                    ? "Tenant"
                    : "Instance"}
              </p>
            </div>
          ) : null}
          <button
            className="btn border border-[var(--line)] px-2 py-1 text-xs"
            onClick={() => setCollapsed((value) => !value)}
          >
            {collapsed ? ">" : "<"}
          </button>
        </div>
        <nav className="space-y-4 px-2 pb-4">
          {NAV.map((group) => (
            <div key={group.group}>
              {!collapsed ? (
                <p className="px-2 pb-1 text-[11px] tracking-[0.14em] text-[var(--text-3)] uppercase">
                  {group.group}
                </p>
              ) : null}
              {group.items.map((item) => (
                <button
                  key={item.id}
                  onClick={() => navigate(item.id)}
                  aria-label={item.label}
                  className={`mb-1 flex w-full items-center gap-2 rounded-[8px] px-2 py-2 text-left text-sm ${
                    view === item.id
                      ? "bg-[var(--elevated)] text-[var(--accent)]"
                      : "text-[var(--text-2)] hover:bg-[var(--hover)]"
                  }`}
                >
                  <NavIcon id={item.id} />
                  {collapsed ? null : item.label}
                </button>
              ))}
            </div>
          ))}
        </nav>
      </aside>
      <div className="min-w-0">
        <header className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--line)] px-4 py-3">
          <div className="flex items-center gap-2">
            <select
              value={tenantScope}
              disabled={me.scope.kind !== "overseer"}
              onChange={(event) => setTenantScope(event.target.value)}
              className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-1.5 text-sm"
            >
              {me.scope.kind === "overseer" ? (
                <option value="">All tenants</option>
              ) : null}
              {tenants.map((tenant) => (
                <option key={tenant.id} value={tenant.id}>
                  {tenant.name}
                </option>
              ))}
            </select>
            {alert ? (
              <span className="badge bg-[var(--red)]/15 px-2 py-1 text-xs text-[var(--red)]">
                {alert}
              </span>
            ) : null}
          </div>
          <div className="flex items-center gap-2">
            <button
              className="btn border border-[var(--line)] px-2 py-1 text-xs text-[var(--text-2)]"
              onClick={() => setPalette(true)}
            >
              Cmd+K
            </button>
            <button
              className="btn border border-[var(--line)] px-2 py-1 text-xs"
              onClick={toggleTheme}
            >
              {theme === "dark" ? "Light" : "Dark"}
            </button>
            <button
              className="text-xs text-[var(--text-3)]"
              onClick={() => {
                setToken(null);
                setMe(null);
              }}
            >
              Sign out
            </button>
          </div>
        </header>
        <main className="px-4 py-5">
          {view === "fleet" ? <FleetView tenantScope={tenantScope} tenants={tenants} /> : null}
          {view === "inbox" ? <InboxView tenantScope={tenantScope} /> : null}
          {view === "approvals" ? <ApprovalsView /> : null}
          {view === "automations" ? (
            <AutomationsView tenantScope={tenantScope} tenants={tenants} />
          ) : null}
          {view === "campaigns" ? <CampaignsView tenantScope={tenantScope} /> : null}
          {view === "calendar" ? <CalendarView tenantScope={tenantScope} /> : null}
          {view === "safety" ? <SafetyView tenantScope={tenantScope} /> : null}
          {view === "access" ? <AccessView me={me} tenants={tenants} /> : null}
          {view === "audit" ? <AuditView tenants={tenants} tenantScope={tenantScope} /> : null}
        </main>
      </div>
      {palette ? (
        <Palette
          onClose={() => setPalette(false)}
          onGo={navigate}
        />
      ) : null}
    </div>
  );
}

function FleetView({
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

function InboxView({ tenantScope }: { tenantScope: string }) {
  const [instances, setInstances] = useState<Instance[]>([]);
  const [stored, setStored] = useState<InboundMessage[]>([]);
  const [hasEarlier, setHasEarlier] = useState(false);
  const [instanceId, setInstanceId] = useState("");
  const [chats, setChats] = useState<Chat[]>([]);
  const [chatId, setChatId] = useState("");
  const [messages, setMessages] = useState<Message[]>([]);
  const [draft, setDraft] = useState("");
  const [lock, setLock] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    api
      .instances()
      .then((instanceRows) => {
        const visible = instanceRows.filter(
          (instance) => !tenantScope || instance.tenant_id === tenantScope,
        );
        setInstances(visible);
        setInstanceId((current) =>
          visible.some((instance) => instance.id === current) ? current : (visible[0]?.id ?? ""),
        );
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load inbox"),
      )
      .finally(() => setLoading(false));
  }, [tenantScope]);

  useEffect(() => {
    if (!instanceId) return;
    let current = true;
    // The engine knows its own chats. Stored messages add the ones it has
    // forgotten since a restart.
    Promise.all([api.chats(instanceId), api.inbound({ instance_id: instanceId, limit: "500" })])
      .then(([rows, recent]) => {
        if (!current) return;
        const merged = new Map(rows.map((chat) => [chat.remote_jid, chat]));
        for (const item of recent) {
          if (merged.has(item.chat_id)) continue;
          merged.set(item.chat_id, {
            remote_jid: item.chat_id,
            name: item.push_name,
            unread_count: null,
          });
        }
        const list = [...merged.values()];
        setChats(list);
        setChatId((id) => (merged.has(id) ? id : (list[0]?.remote_jid ?? "")));
      })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : "Failed to load chats");
      });
    return () => {
      current = false;
    };
  }, [instanceId]);

  useEffect(() => {
    if (!instanceId || !chatId) return;
    let current = true;
    setMessages([]);
    setStored([]);
    setHasEarlier(false);
    api
      .messages(instanceId, chatId)
      .then((rows) => current && setMessages(rows))
      .catch(() => undefined);
    api
      .inbound({ instance_id: instanceId, chat_id: chatId })
      .then((rows) => {
        if (!current) return;
        setStored(rows);
        setHasEarlier(rows.length === PAGE_SIZE);
      })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : "Failed to load messages");
      });
    api
      .recipientState(instanceId, chatId)
      .then((state) => {
        if (!current) return;
        if (state.opted_out) setLock("Contact opted out. Replies are locked.");
        else if (state.in_cooldown) setLock("Contact is in cooldown. Replies are locked.");
        else setLock(null);
      })
      .catch(() => current && setLock(null));
    return () => {
      current = false;
    };
  }, [chatId, instanceId]);

  async function loadEarlier() {
    const oldest = stored.at(-1);
    if (!oldest) return;
    try {
      const rows = await api.inbound({
        instance_id: instanceId,
        chat_id: chatId,
        before: oldest.id,
      });
      // Ignore the answer if another thread was opened meanwhile.
      setStored((now) => (now.at(-1)?.id === oldest.id ? [...now, ...rows] : now));
      setHasEarlier(rows.length === PAGE_SIZE);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load messages");
    }
  }

  // The engine and the store can both hold a message; show it once, in order.
  // The engine has the latest text, the store knows what kind it was.
  const byId = new Map<string, ThreadItem>();
  for (const item of stored) {
    byId.set(item.provider_message_id, {
      id: item.provider_message_id,
      fromMe: item.from_me,
      text: item.text ?? "",
      at: item.message_timestamp ?? Date.parse(item.created_at) / 1000,
      stored: item,
    });
  }
  for (const message of messages) {
    const known = byId.get(message.id);
    byId.set(message.id, {
      id: message.id,
      fromMe: message.from_me,
      text: message.text || known?.text || "",
      at: message.timestamp ?? known?.at ?? 0,
      stored: known?.stored,
    });
  }
  const thread = [...byId.values()].sort((a, b) => a.at - b.at);

  async function send(event: FormEvent) {
    event.preventDefault();
    if (!draft.trim() || lock || !chatId) return;
    try {
      await api.stageSend(instanceId, chatId, draft.trim());
      setDraft("");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to stage reply");
    }
  }

  if (loading) return <Skeleton />;

  return (
    <section className="space-y-4">
      <Hero title="Inbox" copy="Shared threads across connected numbers. Replies are draft-gated." />
      {error ? <ErrorState message={error} /> : null}
      <select
        value={instanceId}
        onChange={(event) => setInstanceId(event.target.value)}
        className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-1.5 text-sm"
      >
        {instances.map((instance) => (
          <option key={instance.id} value={instance.id}>
            {instance.name}
          </option>
        ))}
      </select>
      <div className="card grid h-[max(520px,calc(100vh-230px))] grid-rows-[160px_1fr] overflow-hidden lg:grid-cols-[240px_1fr_220px] lg:grid-rows-1">
        <div className="min-h-0 overflow-y-auto border-r border-[var(--line)]">
          {chats.length === 0 ? (
            <p className="p-3 text-sm text-[var(--text-3)]">No threads on this number.</p>
          ) : (
            chats.map((chat) => (
              <button
                key={chat.remote_jid}
                onClick={() => setChatId(chat.remote_jid)}
                className={`block w-full border-b border-[var(--line)] px-3 py-2 text-left ${
                  chatId === chat.remote_jid ? "bg-[var(--elevated)]" : "hover:bg-[var(--hover)]"
                }`}
              >
                <p className="text-sm">{chat.name ?? chat.remote_jid}</p>
                <p className="mono text-xs text-[var(--text-3)]">{chat.remote_jid}</p>
              </button>
            ))
          )}
        </div>
        <div className="flex min-h-0 min-w-0 flex-col">
          <div className="border-b border-[var(--line)] px-3 py-2 text-sm">
            {chatId || "Select a thread"}
          </div>
          {/* Reversed, so it opens at the newest message and stays put when
              earlier ones are added above. */}
          <div className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto">
            <div className="mb-auto w-full space-y-2 p-3">
              {hasEarlier ? <Tiny onClick={() => void loadEarlier()}>Show earlier</Tiny> : null}
              {thread.map((item) => (
                <div
                  key={item.id}
                  className={`max-w-[80%] rounded-[10px] px-3 py-2 text-sm ${
                    item.fromMe
                      ? "ml-auto bg-[#065f46] text-white"
                      : "bg-[var(--elevated)]"
                  }`}
                >
                  <MessageBody item={item} />
                </div>
              ))}
            </div>
          </div>
          {lock ? (
            <p className="border-t border-[var(--line)] px-3 py-2 text-sm text-[var(--amber)]">
              {lock}
            </p>
          ) : null}
          <form onSubmit={send} className="flex gap-2 border-t border-[var(--line)] p-3">
            <input
              value={draft}
              disabled={!!lock || !chatId}
              onChange={(event) => setDraft(event.target.value)}
              className="input min-w-0 flex-1 border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
              placeholder="Stage a reply"
            />
            <button
              disabled={!!lock || !chatId}
              className="btn bg-[var(--accent)] px-3 py-2 text-sm font-semibold text-[var(--accent-ink)] disabled:opacity-40"
            >
              Stage
            </button>
          </form>
        </div>
        <aside className="border-l border-[var(--line)] p-3 text-sm">
          <p className="text-xs text-[var(--text-3)]">Contact</p>
          <p className="mono mt-1 text-xs">{chatId || "—"}</p>
          <p className="mt-3 text-xs text-[var(--text-3)]">Instance</p>
          <p className="mt-1">{instances.find((item) => item.id === instanceId)?.name ?? "—"}</p>
        </aside>
      </div>
    </section>
  );
}

function ApprovalsView() {
  const [items, setItems] = useState<Approval[]>([]);
  const [selected, setSelected] = useState<string>("");
  const [detail, setDetail] = useState<ApprovalDetail | null>(null);
  const [note, setNote] = useState("");
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    const rows = await api.approvals();
    setItems(rows);
    setSelected((current) =>
      rows.some((row) => row.id === current) ? current : (rows[0]?.id ?? ""),
    );
  }

  useEffect(() => {
    reload().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : "Failed to load approvals"),
    );
  }, []);

  useEffect(() => {
    if (!selected) {
      setDetail(null);
      return;
    }
    api.approval(selected).then(setDetail).catch(() => setDetail(null));
  }, [selected]);

  async function decide(kind: "approve" | "reject" | "edit") {
    if (!selected) return;
    try {
      if (kind === "edit") await api.requestEdit(selected, note || "Needs edit");
      else await api.decideApproval(selected, kind);
      setNote("");
      await reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Decision failed");
    }
  }

  return (
    <section className="space-y-4">
      <Hero title="Approvals" copy="Inspect staged sends, campaigns, and calendar drafts." />
      {error ? <ErrorState message={error} /> : null}
      {items.length === 0 ? (
        <Empty title="Queue is empty" copy="No drafts are waiting for review." />
      ) : (
        <div className="grid gap-3 lg:grid-cols-[280px_1fr]">
          <div className="card">
            {items.map((item) => (
              <button
                key={item.id}
                onClick={() => setSelected(item.id)}
                className={`block w-full border-b border-[var(--line)] px-3 py-2 text-left ${
                  selected === item.id ? "bg-[var(--elevated)]" : ""
                }`}
              >
                <p className="text-sm">{item.preview ?? item.id}</p>
                <p className="text-xs text-[var(--text-3)]">
                  {item.kind} · {item.status}
                </p>
              </button>
            ))}
          </div>
          <div className="card space-y-3 p-4">
            {detail ? (
              <>
                <div className="max-w-sm rounded-[10px] bg-[#065f46] px-3 py-2 text-sm text-white">
                  {detail.body ?? detail.preview}
                </div>
                {detail.spintax_preview ? (
                  <p className="text-sm text-[var(--text-2)]">{detail.spintax_preview}</p>
                ) : null}
                {detail.variants?.length ? (
                  <ul className="text-xs text-[var(--text-3)]">
                    {detail.variants.map((variant) => (
                      <li key={variant}>{variant}</li>
                    ))}
                  </ul>
                ) : null}
                <p className="text-xs text-[var(--text-3)]">
                  {detail.warmup_day ? `Warm-up day ${detail.warmup_day} · ` : ""}
                  {detail.warmup_cap ? `daily limit ${detail.warmup_cap}` : "no daily limit"}
                </p>
                {detail.risk ? (
                  <div className="grid gap-2 md:grid-cols-2">
                    <Meter label="Similarity" value={detail.risk.content_similarity} max={0.85} />
                    <Meter label="Hourly velocity" value={detail.risk.hourly_velocity} max={20} />
                    <Meter label="Cadence CV" value={detail.risk.cadence_cv ?? 0} max={0.08} />
                    <Meter label="One-way ratio" value={detail.risk.one_way_ratio} max={1} />
                    <p className="text-xs">Quiet hours: {detail.risk.quiet_hours ? "yes" : "no"}</p>
                    <p className="text-xs">Cooldown: {detail.risk.cooldown ? "yes" : "no"}</p>
                  </div>
                ) : null}
                {detail.status === "failed" ? (
                  <>
                    <p className="text-sm text-[var(--red)]">
                      Approved but not sent: {detail.error ?? "unknown reason"}
                    </p>
                    <button
                      className="btn border border-[var(--line)] px-3 py-1.5 text-sm"
                      onClick={() => decide("reject")}
                    >
                      Dismiss
                    </button>
                  </>
                ) : (
                  <>
                    <input
                      value={note}
                      onChange={(event) => setNote(event.target.value)}
                      className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
                      placeholder="Edit note"
                    />
                    <div className="flex gap-2">
                      <button
                        className="btn bg-[var(--accent)] px-3 py-1.5 text-sm font-semibold text-[var(--accent-ink)]"
                        onClick={() => decide("approve")}
                      >
                        Approve
                      </button>
                      <button
                        className="btn border border-[var(--line)] px-3 py-1.5 text-sm"
                        onClick={() => decide("edit")}
                      >
                        Request edit
                      </button>
                      <button
                        className="btn border border-[var(--red)] px-3 py-1.5 text-sm text-[var(--red)]"
                        onClick={() => decide("reject")}
                      >
                        Reject
                      </button>
                    </div>
                  </>
                )}
              </>
            ) : (
              <p className="text-sm text-[var(--text-3)]">Select an item.</p>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

const FIELD = "input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm";

const CONDITIONS: Record<Condition["type"], { label: string; blank: Condition }> = {
  keyword: {
    label: "The message has a word",
    blank: { type: "keyword", words: [], whole_message: false },
  },
  regex: { label: "The message matches a pattern", blank: { type: "regex", pattern: "" } },
  first_contact: { label: "It is their first message", blank: { type: "first_contact" } },
  out_of_hours: {
    label: "It arrives outside opening hours",
    blank: { type: "out_of_hours", open: 9, close: 17, timezone: "Africa/Lagos", days: [] },
  },
};

const ACTIONS: Record<Action["type"], { label: string; blank: Action }> = {
  reply: { label: "Reply", blank: { type: "reply", text: "" } },
  opt_out: { label: "Opt them out", blank: { type: "opt_out" } },
  note: { label: "Add a note to the contact", blank: { type: "note", text: "" } },
  notify: { label: "Tell a webhook", blank: { type: "notify", subscription_id: "" } },
};

const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

function describeCondition(condition: Condition): string {
  switch (condition.type) {
    case "keyword":
      return `${condition.whole_message ? "message is" : "message has"} ${condition.words.join(" or ")}`;
    case "regex":
      return `message matches ${condition.pattern}`;
    case "first_contact":
      return "first message";
    case "out_of_hours":
      return `outside ${condition.open}:00 to ${condition.close}:00 ${condition.timezone}${
        condition.days.length ? `, ${condition.days.join(" ")}` : ""
      }`;
  }
}

function describeAction(action: Action, subs: WebhookSub[]): string {
  switch (action.type) {
    case "reply":
      return `reply "${action.text}"`;
    case "opt_out":
      return "opt them out";
    case "note":
      return `note "${action.text}"`;
    case "notify":
      return `tell ${subs.find((sub) => sub.id === action.subscription_id)?.url ?? "a removed webhook"}`;
  }
}

function AutomationsView({ tenantScope, tenants }: { tenantScope: string; tenants: Tenant[] }) {
  const tenantId = tenantScope || (tenants.length === 1 ? tenants[0].id : "");
  const [rules, setRules] = useState<AutomationRule[] | null>(null);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [subs, setSubs] = useState<WebhookSub[]>([]);
  const [autoSend, setAutoSend] = useState<Record<string, boolean>>({});
  const [editing, setEditing] = useState<{ id?: string; rule: RuleInput } | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    if (!tenantId) return;
    const [ruleRows, instanceRows, subRows] = await Promise.all([
      api.automations(tenantId),
      api.instances(),
      api.subscriptions(),
    ]);
    const lines = instanceRows.filter((row) => row.tenant_id === tenantId);
    const policies = await Promise.all(
      lines.map(async (row) => [row.id, (await api.autoSend(row.id)).enabled] as const),
    );
    setRules(ruleRows);
    setInstances(lines);
    setSubs(subRows.filter((row) => row.tenant_id === tenantId));
    setAutoSend(Object.fromEntries(policies));
    setError(null);
  }

  async function act(work: () => Promise<unknown>) {
    try {
      await work();
      await reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : "That did not work");
    }
  }

  useEffect(() => {
    setRules(null);
    setEditing(null);
    void act(async () => undefined);
  }, [tenantId]);

  const copy = "Act on incoming messages. Replies wait for approval unless auto-send is on.";
  if (!tenantId) {
    return (
      <section className="space-y-4">
        <Hero title="Automations" copy={copy} />
        <Empty title="Choose a tenant" copy="Rules belong to one tenant. Pick it at the top." />
      </section>
    );
  }

  return (
    <section className="space-y-4">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <Hero title="Automations" copy={copy} />
        <button
          className="btn bg-[var(--accent)] px-3 py-1.5 text-sm font-semibold text-[var(--accent-ink)]"
          onClick={() =>
            setEditing({
              rule: {
                name: "",
                instance_id: null,
                enabled: true,
                when: [CONDITIONS.keyword.blank],
                then: [ACTIONS.reply.blank],
              },
            })
          }
        >
          New rule
        </button>
      </div>
      {error ? <ErrorState message={error} /> : null}
      {editing ? (
        <RuleForm
          key={editing.id ?? "new"}
          initial={editing.rule}
          instances={instances}
          subs={subs}
          onCancel={() => setEditing(null)}
          onSave={(rule) =>
            act(async () => {
              if (editing.id) await api.updateAutomation(editing.id, rule);
              else await api.createAutomation(tenantId, rule);
              setEditing(null);
            })
          }
        />
      ) : null}
      {rules === null ? (
        error ? null : <Skeleton />
      ) : rules.length === 0 ? (
        editing ? null : <Empty title="No rules yet" copy="Try one that answers a common question." />
      ) : (
        <div className="card">
          {rules.map(({ id, tenant_id: _, run_count, last_run_at, ...rule }) => (
            <article
              key={id}
              className="flex flex-wrap items-center gap-3 border-b border-[var(--line)] p-3 last:border-b-0"
            >
              <Switch
                label={`${rule.name} enabled`}
                on={rule.enabled}
                onChange={(on) =>
                  act(() => api.updateAutomation(id, toInput({ ...rule, enabled: on })))
                }
              />
              <div className="min-w-0 flex-1 basis-60">
                <p className="text-sm font-medium">{rule.name}</p>
                <p className="break-words text-xs text-[var(--text-2)]">
                  When {rule.when.map(describeCondition).join(" and ")}:{" "}
                  {rule.then.map((action) => describeAction(action, subs)).join(", then ")}
                </p>
                <p className="text-xs text-[var(--text-3)]">
                  {rule.instance_id
                    ? (instances.find((row) => row.id === rule.instance_id)?.name ?? "One number")
                    : "All numbers"}
                  {last_run_at
                    ? ` · matched ${run_count} times, last ${new Date(last_run_at).toLocaleString()}`
                    : " · not matched yet"}
                </p>
              </div>
              <button
                className="btn border border-[var(--line)] px-3 py-1.5 text-sm"
                onClick={() => setEditing({ id, rule: toInput(rule) })}
              >
                Edit
              </button>
              <button
                className="btn border border-[var(--red)] px-3 py-1.5 text-sm text-[var(--red)]"
                onClick={() => act(() => api.deleteAutomation(id))}
              >
                Delete
              </button>
            </article>
          ))}
        </div>
      )}
      <div className="card p-4">
        <h2 className="text-sm font-semibold">Auto-send</h2>
        <p className="mt-1 text-xs text-[var(--text-2)]">
          When on, rule replies and an administrator's MCP sends leave this number without approval.
          Opt-outs, pauses and breakers still stop them. Rule replies also wait for quiet hours and
          the cooldown.
        </p>
        {instances.map((row) => (
          <div key={row.id} className="mt-3 flex items-center gap-3">
            <Switch
              label={`Auto-send on ${row.name}`}
              on={autoSend[row.id] ?? false}
              onChange={(on) => act(() => api.setAutoSend(row.id, on))}
            />
            <span className="text-sm">{row.name}</span>
          </div>
        ))}
      </div>
    </section>
  );
}

/** Only what the API takes. */
function toInput({ name, instance_id, enabled, when, then }: RuleInput): RuleInput {
  return { name, instance_id, enabled, when, then };
}

function Switch({
  label,
  on,
  onChange,
}: {
  label: string;
  on: boolean;
  onChange: (on: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      className="switch relative h-5 w-9 shrink-0 rounded-full border border-[var(--line)]"
      style={{ background: on ? "var(--accent)" : "var(--elevated)" }}
      onClick={() => onChange(!on)}
    >
      <span
        className="absolute top-0.5 h-3.5 w-3.5 rounded-full bg-[var(--text)]"
        style={{ left: on ? 18 : 2 }}
      />
    </button>
  );
}

function RuleForm({
  initial,
  instances,
  subs,
  onSave,
  onCancel,
}: {
  initial: RuleInput;
  instances: Instance[];
  subs: WebhookSub[];
  onSave: (rule: RuleInput) => void;
  onCancel: () => void;
}) {
  const [rule, setRule] = useState(initial);
  const setWhen = (index: number, next: Condition) =>
    setRule({ ...rule, when: rule.when.map((old, at) => (at === index ? next : old)) });
  const setThen = (index: number, next: Action) =>
    setRule({ ...rule, then: rule.then.map((old, at) => (at === index ? next : old)) });

  return (
    <form
      className="card space-y-4 p-4"
      onSubmit={(event) => {
        event.preventDefault();
        onSave(rule);
      }}
    >
      <div className="grid gap-3 md:grid-cols-2">
        <label className="text-xs text-[var(--text-2)]">
          Name
          <input
            required
            maxLength={80}
            className={`${FIELD} mt-1`}
            value={rule.name}
            onChange={(event) => setRule({ ...rule, name: event.target.value })}
          />
        </label>
        <label className="text-xs text-[var(--text-2)]">
          Number
          <select
            className={`${FIELD} mt-1`}
            value={rule.instance_id ?? ""}
            onChange={(event) => setRule({ ...rule, instance_id: event.target.value || null })}
          >
            <option value="">All numbers</option>
            {instances.map((row) => (
              <option key={row.id} value={row.id}>
                {row.name}
              </option>
            ))}
          </select>
        </label>
      </div>
      <Parts
        title="When all of these are true"
        kinds={CONDITIONS}
        parts={rule.when}
        onChange={(when) => setRule({ ...rule, when })}
      >
        {(condition, index) => (
          <ConditionFields condition={condition} onChange={(next) => setWhen(index, next)} />
        )}
      </Parts>
      <Parts
        title="Do this"
        kinds={ACTIONS}
        parts={rule.then}
        onChange={(then) => setRule({ ...rule, then })}
      >
        {(action, index) => (
          <ActionFields action={action} subs={subs} onChange={(next) => setThen(index, next)} />
        )}
      </Parts>
      <div className="flex gap-2">
        <button className="btn bg-[var(--accent)] px-3 py-1.5 text-sm font-semibold text-[var(--accent-ink)]">
          Save rule
        </button>
        <button
          type="button"
          className="btn border border-[var(--line)] px-3 py-1.5 text-sm"
          onClick={onCancel}
        >
          Cancel
        </button>
      </div>
    </form>
  );
}

function Parts<T extends { type: string }>({
  title,
  kinds,
  parts,
  onChange,
  children,
}: {
  title: string;
  kinds: Record<string, { label: string; blank: T }>;
  parts: T[];
  onChange: (parts: T[]) => void;
  children: (part: T, index: number) => ReactNode;
}) {
  return (
    <fieldset className="space-y-3">
      <legend className="text-sm font-semibold">{title}</legend>
      {parts.map((part, index) => (
        <div key={index} className="space-y-2">
          <div className="flex gap-2">
            <select
              aria-label={`${title} ${index + 1}`}
              className={FIELD}
              value={part.type}
              onChange={(event) =>
                onChange(
                  parts.map((old, at) => (at === index ? kinds[event.target.value].blank : old)),
                )
              }
            >
              {Object.entries(kinds).map(([type, kind]) => (
                <option key={type} value={type}>
                  {kind.label}
                </option>
              ))}
            </select>
            {parts.length > 1 ? (
              <button
                type="button"
                className="btn border border-[var(--line)] px-3 py-1.5 text-sm"
                onClick={() => onChange(parts.filter((_, at) => at !== index))}
              >
                Remove
              </button>
            ) : null}
          </div>
          {children(part, index)}
        </div>
      ))}
      {parts.length < 5 ? (
        <button
          type="button"
          className="btn border border-[var(--line)] px-3 py-1.5 text-sm"
          onClick={() => {
            const unused = Object.values(kinds).find(
              (kind) => !parts.some((part) => part.type === kind.blank.type),
            );
            onChange([...parts, (unused ?? Object.values(kinds)[0]).blank]);
          }}
        >
          Add another
        </button>
      ) : null}
    </fieldset>
  );
}

function ConditionFields({
  condition,
  onChange,
}: {
  condition: Condition;
  onChange: (next: Condition) => void;
}) {
  if (condition.type === "first_contact") return null;
  if (condition.type === "regex") {
    return (
      <input
        required
        aria-label="Pattern"
        className={`${FIELD} mono`}
        placeholder="(?i)order #[0-9]+"
        value={condition.pattern}
        onChange={(event) => onChange({ ...condition, pattern: event.target.value })}
      />
    );
  }
  if (condition.type === "keyword") {
    return (
      <>
        <input
          required
          aria-label="Words"
          className={FIELD}
          placeholder="price, how much, cost"
          defaultValue={condition.words.join(", ")}
          onChange={(event) =>
            onChange({
              ...condition,
              words: event.target.value
                .split(",")
                .map((word) => word.trim())
                .filter(Boolean),
            })
          }
        />
        <label className="flex items-center gap-2 text-xs text-[var(--text-2)]">
          <input
            type="checkbox"
            checked={condition.whole_message}
            onChange={(event) => onChange({ ...condition, whole_message: event.target.checked })}
          />
          Only when it is the whole message (use this for STOP)
        </label>
      </>
    );
  }
  const hours = Array.from({ length: 24 }, (_, hour) => hour);
  return (
    <>
      <div className="grid gap-2 sm:grid-cols-3">
        {(["open", "close"] as const).map((key) => (
          <label key={key} className="text-xs text-[var(--text-2)]">
            {key === "open" ? "Opens" : "Closes"}
            <select
              className={`${FIELD} mt-1`}
              value={condition[key]}
              onChange={(event) => onChange({ ...condition, [key]: Number(event.target.value) })}
            >
              {hours.map((hour) => (
                <option key={hour} value={hour}>
                  {hour}:00
                </option>
              ))}
            </select>
          </label>
        ))}
        <label className="text-xs text-[var(--text-2)]">
          Timezone
          <input
            required
            className={`${FIELD} mt-1`}
            value={condition.timezone}
            onChange={(event) => onChange({ ...condition, timezone: event.target.value })}
          />
        </label>
      </div>
      <div className="flex flex-wrap items-center gap-2 text-xs text-[var(--text-2)]">
        Open on
        {DAYS.map((day) => {
          const chosen = condition.days.length === 0 || condition.days.includes(day);
          return (
            <button
              key={day}
              type="button"
              aria-pressed={chosen}
              className={`btn border border-[var(--line)] px-2 py-1 capitalize ${
                chosen ? "bg-[var(--elevated)] text-[var(--text)]" : ""
              }`}
              onClick={() => {
                const days = condition.days.length ? condition.days : DAYS;
                const next = days.includes(day)
                  ? days.filter((other) => other !== day)
                  : DAYS.filter((other) => other === day || days.includes(other));
                // An empty list means every day, so the last one stays on.
                if (next.length) onChange({ ...condition, days: next.length === 7 ? [] : next });
              }}
            >
              {day}
            </button>
          );
        })}
      </div>
    </>
  );
}

function ActionFields({
  action,
  subs,
  onChange,
}: {
  action: Action;
  subs: WebhookSub[];
  onChange: (next: Action) => void;
}) {
  if (action.type === "opt_out") return null;
  if (action.type === "notify") {
    return (
      <select
        required
        aria-label="Webhook"
        className={FIELD}
        value={action.subscription_id}
        onChange={(event) => onChange({ ...action, subscription_id: event.target.value })}
      >
        <option value="">{subs.length ? "Choose a webhook" : "No webhooks yet, add one first"}</option>
        {subs.map((sub) => (
          <option key={sub.id} value={sub.id}>
            {sub.url}
          </option>
        ))}
      </select>
    );
  }
  return (
    <textarea
      required
      aria-label={action.type === "reply" ? "Reply text" : "Note text"}
      maxLength={4096}
      rows={action.type === "reply" ? 3 : 1}
      className={FIELD}
      value={action.text}
      onChange={(event) => onChange({ ...action, text: event.target.value })}
    />
  );
}

function CampaignsView({ tenantScope }: { tenantScope: string }) {
  const [campaigns, setCampaigns] = useState<Campaign[]>([]);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [name, setName] = useState("");
  const [instanceId, setInstanceId] = useState("");
  const [recipients, setRecipients] = useState("");
  const [spintax, setSpintax] = useState("Hello {there|friend}");
  const [selected, setSelected] = useState<string>("");
  const [detail, setDetail] = useState<CampaignDetail | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    const [campaignRows, instanceRows] = await Promise.all([api.campaigns(), api.instances()]);
    const visible = campaignRows.filter(
      (campaign) => !tenantScope || campaign.tenant_id === tenantScope,
    );
    setCampaigns(visible);
    setInstances(instanceRows);
    setInstanceId((current) => current || instanceRows[0]?.id || "");
    setSelected((current) => current || visible[0]?.id || "");
  }

  useEffect(() => {
    reload().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : "Failed to load campaigns"),
    );
  }, [tenantScope]);

  useEffect(() => {
    if (!selected) {
      setDetail(null);
      return;
    }
    api.campaign(selected).then(setDetail).catch(() => setDetail(null));
  }, [selected]);

  async function create(event: FormEvent) {
    event.preventDefault();
    try {
      const created = await api.createCampaign({
        tenant_id: tenantScope || undefined,
        instance_id: instanceId,
        name,
      });
      const list = recipients
        .split(/[\n,]/)
        .map((item) => item.trim())
        .filter(Boolean);
      if (list.length) await api.addCampaignRecipients(created.id, list);
      if (spintax.trim()) {
        await api.draftCampaignSequence(created.id, [{ body: spintax.trim(), delay_secs: 0 }]);
      }
      setName("");
      setRecipients("");
      setSelected(created.id);
      await reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to create campaign");
    }
  }

  const instanceName = Object.fromEntries(instances.map((instance) => [instance.id, instance.name]));
  const preview = expandSpintax(detail?.steps[0]?.body ?? spintax);

  return (
    <section className="space-y-4">
      <Hero title="Campaigns" copy="Draft, approve, schedule, and pace outbound sequences." />
      {error ? <ErrorState message={error} /> : null}
      <form onSubmit={create} className="card space-y-2 p-3">
        <div className="flex flex-wrap gap-2">
          <input
            value={name}
            onChange={(event) => setName(event.target.value)}
            className="input border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
            placeholder="Campaign name"
          />
          <select
            value={instanceId}
            onChange={(event) => setInstanceId(event.target.value)}
            className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-2 text-sm"
          >
            {instances.map((instance) => (
              <option key={instance.id} value={instance.id}>
                {instance.name}
              </option>
            ))}
          </select>
          <button className="btn bg-[var(--accent)] px-3 py-2 text-sm font-semibold text-[var(--accent-ink)]">
            Create
          </button>
        </div>
        <textarea
          value={recipients}
          onChange={(event) => setRecipients(event.target.value)}
          className="input min-h-16 w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          placeholder="Recipients, one JID per line"
        />
        <input
          value={spintax}
          onChange={(event) => setSpintax(event.target.value)}
          className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 font-mono text-sm"
          placeholder="Spintax body"
        />
      </form>
      <BurstChart />
      {campaigns.length === 0 ? (
        <Empty title="No campaigns" copy="Create a draft campaign for a connected number." />
      ) : (
        <div className="grid gap-3 lg:grid-cols-[1fr_320px]">
          <div className="card overflow-x-auto">
            <table className="min-w-full text-left text-sm">
              <thead className="text-xs text-[var(--text-3)]">
                <tr>
                  <th className="px-3 py-2">Name</th>
                  <th className="px-3 py-2">Instance</th>
                  <th className="px-3 py-2">State</th>
                  <th className="px-3 py-2">Progress</th>
                  <th className="px-3 py-2">Reply</th>
                  <th className="px-3 py-2">Opt-out</th>
                  <th className="px-3 py-2">Actions</th>
                </tr>
              </thead>
              <tbody>
                {campaigns.map((campaign) => (
                  <tr
                    key={campaign.id}
                    className={`cursor-pointer border-t border-[var(--line)] ${
                      selected === campaign.id ? "bg-[var(--elevated)]" : ""
                    }`}
                    onClick={() => setSelected(campaign.id)}
                  >
                    <td className="px-3 py-2">{campaign.name}</td>
                    <td className="px-3 py-2">{instanceName[campaign.instance_id] ?? campaign.instance_id}</td>
                    <td className="px-3 py-2">
                      <Pill tone={campaignTone(campaign.status)}>{campaign.status}</Pill>
                    </td>
                    <td className="px-3 py-2">
                      <Progress value={campaignProgress(campaign.status)} max={100} />
                    </td>
                    <td className="px-3 py-2 text-[var(--text-3)]">—</td>
                    <td className="px-3 py-2 text-[var(--text-3)]">—</td>
                    <td className="px-3 py-2">
                      <div className="flex flex-wrap gap-1">
                        <Tiny onClick={() => api.campaignAction(campaign.id, "submit").then(reload)}>
                          Submit
                        </Tiny>
                        <Tiny onClick={() => api.campaignAction(campaign.id, "approve").then(reload)}>
                          Approve
                        </Tiny>
                        <Tiny
                          onClick={() =>
                            api
                              .campaignAction(campaign.id, "schedule", {
                                scheduled_at: new Date().toISOString(),
                              })
                              .then(reload)
                          }
                        >
                          Schedule
                        </Tiny>
                        <Tiny onClick={() => api.campaignAction(campaign.id, "pause").then(reload)}>
                          Pause
                        </Tiny>
                        <Tiny onClick={() => api.campaignAction(campaign.id, "resume").then(reload)}>
                          Resume
                        </Tiny>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <aside className="card space-y-3 p-3">
            <p className="text-sm font-medium">{detail?.name ?? "Select a campaign"}</p>
            <p className="text-xs text-[var(--text-3)]">
              {detail ? `${detail.recipients.length} recipients · ${detail.steps.length} steps` : ""}
            </p>
            <div className="max-w-sm rounded-[10px] bg-[#065f46] px-3 py-2 text-sm text-white">
              {preview[0] ?? "No sequence yet."}
            </div>
            {preview.slice(1).map((variant) => (
              <p key={variant} className="text-xs text-[var(--text-2)]">
                {variant}
              </p>
            ))}
            <p className="mono text-xs text-[var(--text-3)]">{detail?.steps[0]?.body ?? spintax}</p>
          </aside>
        </div>
      )}
    </section>
  );
}

function CalendarView({ tenantScope }: { tenantScope: string }) {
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

function SafetyView({ tenantScope }: { tenantScope: string }) {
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

function AccessView({ me, tenants }: { me: Me; tenants: Tenant[] }) {
  const [tokens, setTokens] = useState<TokenMeta[]>([]);
  const [subs, setSubs] = useState<WebhookSub[]>([]);
  const [deliveries, setDeliveries] = useState<WebhookDelivery[]>([]);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [webhookSecret, setWebhookSecret] = useState<string | null>(null);
  const [create, setCreate] = useState(false);
  const [tab, setTab] = useState<"json" | "curl" | "worker">("json");
  const [error, setError] = useState<string | null>(null);

  async function reload() {
    const [tokenRows, subRows, deliveryRows, instanceRows] = await Promise.all([
      api.tokens(),
      api.subscriptions(),
      api.deliveries(),
      api.instances(),
    ]);
    setTokens(tokenRows);
    setSubs(subRows);
    setDeliveries(deliveryRows);
    setInstances(instanceRows);
  }

  useEffect(() => {
    reload().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : "Failed to load access"),
    );
  }, []);

  const snippet =
    tab === "json"
      ? `{\n  "mcpServers": {\n    "evolution": {\n      "url": "${window.location.origin}/mcp"\n    }\n  }\n}`
      : tab === "worker"
        ? `{\n  "name": "evolution-mcp-worker",\n  "vars": { "ORIGIN": "${window.location.origin}" }\n}`
        : `curl -X POST ${window.location.origin}/mcp \\\n  -H "Authorization: Bearer evr_..." \\\n  -H "Content-Type: application/json"`;

  return (
    <section className="space-y-4">
      <Hero title="Access" copy="Scoped tokens, MCP connect snippets, and webhook rotation." />
      {error ? <ErrorState message={error} /> : null}
      <div className="flex justify-end">
        <button
          className="btn bg-[var(--accent)] px-3 py-1.5 text-sm font-semibold text-[var(--accent-ink)]"
          onClick={() => setCreate(true)}
        >
          Create token
        </button>
      </div>
      <div className="card overflow-x-auto">
        <table className="min-w-full text-left text-sm">
          <thead className="text-xs text-[var(--text-3)]">
            <tr>
              <th className="px-3 py-2">Name</th>
              <th className="px-3 py-2">Prefix</th>
              <th className="px-3 py-2">Scope</th>
              <th className="px-3 py-2">Last used</th>
              <th className="px-3 py-2"></th>
            </tr>
          </thead>
          <tbody>
            {tokens.map((token) => (
              <tr key={token.id} className="border-t border-[var(--line)]">
                <td className="px-3 py-2">{token.name}</td>
                <td className="mono px-3 py-2 text-xs">{token.token_prefix}</td>
                <td className="px-3 py-2">
                  {token.scope.kind === "overseer"
                    ? "Overseer"
                    : token.scope.kind === "tenant"
                      ? "TenantAdmin"
                      : "InstanceAgent"}
                </td>
                <td className="px-3 py-2 text-xs text-[var(--text-3)]">
                  {token.last_used_at ? new Date(token.last_used_at).toLocaleString() : "—"}
                </td>
                <td className="px-3 py-2">
                  {token.revoked_at ? (
                    "revoked"
                  ) : (
                    <Tiny
                      onClick={() => {
                        if (window.confirm(`Revoke ${token.name}?`)) {
                          void api.revokeToken(token.id).then(reload);
                        }
                      }}
                    >
                      Revoke
                    </Tiny>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="card p-3">
        <div className="flex gap-2">
          <Tiny onClick={() => setTab("json")}>JSON</Tiny>
          <Tiny onClick={() => setTab("curl")}>curl</Tiny>
          <Tiny onClick={() => setTab("worker")}>Worker</Tiny>
        </div>
        <pre className="mono mt-3 overflow-x-auto text-xs text-[var(--text-2)]">{snippet}</pre>
      </div>
      <div className="card p-3">
        <p className="text-sm font-medium">Webhooks</p>
        {subs.length === 0 ? (
          <p className="mt-2 text-sm text-[var(--text-3)]">No subscriptions.</p>
        ) : (
          subs.map((sub) => (
            <p key={sub.id} className="mono mt-2 text-xs">
              {sub.url}
            </p>
          ))
        )}
        <Bars values={deliveries.slice(0, 24).map((item) => (item.status === "delivered" ? 2 : 1))} />
        <div className="mt-3 flex flex-wrap gap-2">
          {instances.map((instance) => (
            <Tiny
              key={instance.id}
              onClick={() =>
                api.rotateWebhook(instance.id).then((result) => setWebhookSecret(result.secret))
              }
            >
              Rotate {instance.name}
            </Tiny>
          ))}
        </div>
        {webhookSecret ? (
          <p className="mono mt-2 break-all text-xs">
            New secret {webhookSecret}. Copy it now. If a previous secret existed, it remains valid
            for 24h.
          </p>
        ) : null}
      </div>
      {create ? (
        <TokenModal
          me={me}
          tenants={tenants}
          instances={instances}
          onClose={() => setCreate(false)}
          onCreated={() => {
            void reload();
          }}
        />
      ) : null}
    </section>
  );
}

function AuditView({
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
            autoFocus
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

function TokenModal({
  me,
  tenants,
  instances,
  onClose,
  onCreated,
}: {
  me: Me;
  tenants: Tenant[];
  instances: Instance[];
  onClose: () => void;
  onCreated: (token: string) => void;
}) {
  const [scope, setScope] = useState(me.scope.kind === "overseer" ? "tenant" : "instance");
  const [tenantId, setTenantId] = useState(tenants[0]?.id ?? "");
  const [instanceId, setInstanceId] = useState(instances[0]?.id ?? "");
  const [name, setName] = useState("agent");
  const [issued, setIssued] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    try {
      const result = await api.issueToken({
        scope,
        tenant_id: tenantId,
        instance_id: instanceId,
        name,
      });
      setIssued(result.token);
      onCreated(result.token);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to issue token");
    }
  }

  return (
    <Modal title="Create token" onClose={onClose}>
      {issued ? (
        <p className="mono text-sm">{issued}</p>
      ) : (
        <form onSubmit={submit} className="space-y-3">
          <input
            value={name}
            onChange={(event) => setName(event.target.value)}
            className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          />
          <select
            value={scope}
            onChange={(event) => setScope(event.target.value)}
            className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          >
            {me.scope.kind === "overseer" ? <option value="overseer">Overseer</option> : null}
            <option value="tenant">TenantAdmin</option>
            <option value="instance">InstanceAgent</option>
          </select>
          {scope !== "overseer" ? (
            <select
              value={tenantId}
              onChange={(event) => setTenantId(event.target.value)}
              className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
            >
              {tenants.map((tenant) => (
                <option key={tenant.id} value={tenant.id}>
                  {tenant.name}
                </option>
              ))}
            </select>
          ) : null}
          {scope === "instance" ? (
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
          ) : null}
          {error ? <ErrorState message={error} /> : null}
          <button className="btn bg-[var(--accent)] px-3 py-2 text-sm font-semibold text-[var(--accent-ink)]">
            Issue
          </button>
        </form>
      )}
    </Modal>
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

function Palette({ onClose, onGo }: { onClose: () => void; onGo: (view: View) => void }) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const items = NAV.flatMap((group) => group.items).filter((item) =>
    item.label.toLowerCase().includes(query.toLowerCase()),
  );
  return (
    <div className="fixed inset-0 z-30 flex items-start justify-center bg-black/40 pt-24">
      <button className="absolute inset-0" onClick={onClose} aria-label="Close palette" />
      <div className="card relative z-10 w-full max-w-lg p-3">
        <input
          autoFocus
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setActive(0);
          }}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown") {
              event.preventDefault();
              setActive((value) => Math.min(items.length - 1, value + 1));
            } else if (event.key === "ArrowUp") {
              event.preventDefault();
              setActive((value) => Math.max(0, value - 1));
            } else if (event.key === "Enter" && items[active]) {
              event.preventDefault();
              onGo(items[active].id);
            }
          }}
          className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          placeholder="Jump to view"
        />
        <div className="mt-2">
          {items.map((item, index) => (
            <button
              key={item.id}
              onClick={() => onGo(item.id)}
              className={`block w-full rounded-[8px] px-3 py-2 text-left text-sm ${
                index === active ? "bg-[var(--elevated)]" : "hover:bg-[var(--hover)]"
              }`}
            >
              {item.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

function Hero({ title, copy }: { title: string; copy: string }) {
  return (
    <div>
      <h1 className="text-2xl font-semibold">{title}</h1>
      <p className="mt-1 text-sm text-[var(--text-2)]">{copy}</p>
    </div>
  );
}

function HealthCard({
  label,
  value,
  detail,
}: {
  label: string;
  value: string;
  detail: string;
}) {
  return (
    <div className="card p-3">
      <p className="text-xs text-[var(--text-3)]">{label}</p>
      <p className="mt-1 text-xl font-semibold">{value}</p>
      <p className="mt-1 text-xs text-[var(--text-2)]">{detail}</p>
    </div>
  );
}

function Pill({
  children,
  tone,
}: {
  children: ReactNode;
  tone: "green" | "amber" | "red" | "sky" | "zinc";
}) {
  const color =
    tone === "green"
      ? "var(--accent)"
      : tone === "amber"
        ? "var(--amber)"
        : tone === "red"
          ? "var(--red)"
          : tone === "sky"
            ? "var(--sky)"
            : "var(--text-2)";
  return (
    <span className="badge px-2 py-0.5 text-xs" style={{ color, background: "var(--elevated)" }}>
      {children}
    </span>
  );
}

function Progress({ value, max }: { value: number; max: number }) {
  const pct = Math.min(100, Math.round((value / Math.max(max, 1)) * 100));
  return (
    <div className="h-1.5 w-24 rounded-[999px] bg-[var(--elevated)]">
      <div className="h-1.5 rounded-[999px] bg-[var(--accent)]" style={{ width: `${pct}%` }} />
    </div>
  );
}

function Bars({ values }: { values: number[] }) {
  const max = Math.max(1, ...values);
  return (
    <svg width="96" height="24" aria-hidden="true">
      {values.map((value, index) => {
        const height = value === 0 ? 2 : Math.max(3, (value / max) * 22);
        return (
          <rect
            key={index}
            x={index * 4}
            y={24 - height}
            width="3"
            height={height}
            fill={value === 0 ? "var(--line-strong)" : "var(--accent)"}
          />
        );
      })}
    </svg>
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

function BurstChart() {
  return (
    <svg viewBox="0 0 240 48" className="card h-16 w-full p-2">
      <polyline
        fill="none"
        stroke="var(--accent)"
        strokeWidth="1.5"
        points="8,36 28,12 48,12 68,36 110,36 130,12 150,12 170,36 220,36"
      />
    </svg>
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

function Meter({ label, value, max }: { label: string; value: number; max: number }) {
  return (
    <div>
      <p className="text-xs text-[var(--text-3)]">
        {label} {value.toFixed(2)}
      </p>
      <Progress value={value} max={max} />
    </div>
  );
}

type ThreadItem = {
  id: string;
  fromMe: boolean;
  text: string;
  at: number;
  stored?: InboundMessage;
};

const KIND_LABEL: Record<string, string> = {
  image: "Photo",
  video: "Video",
  audio: "Audio",
  voice: "Voice note",
  document: "Document",
  sticker: "Sticker",
  location: "Location",
  contact: "Contact",
  poll: "Poll",
  reaction: "Reaction",
};

function fileSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function MessageBody({ item }: { item: ThreadItem }) {
  const { stored, text } = item;
  if (stored?.media) {
    return (
      <>
        <MessageFile message={stored} />
        {text ? <p className="mt-2 whitespace-pre-wrap break-words">{text}</p> : null}
      </>
    );
  }
  if (text) return <span className="whitespace-pre-wrap break-words">{text}</span>;
  const label = stored?.kind ? (KIND_LABEL[stored.kind] ?? "Unsupported message") : "(no text)";
  return <span className="opacity-70">{label}</span>;
}

/** The file is fetched from WhatsApp only when somebody opens it. */
function MessageFile({ message }: { message: InboundMessage }) {
  const [url, setUrl] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const kind = message.kind ?? "document";
  const media = message.media;
  const label = KIND_LABEL[kind] ?? "File";

  useEffect(() => () => void (url && URL.revokeObjectURL(url)), [url]);

  async function open() {
    setBusy(true);
    setError(null);
    try {
      setUrl(URL.createObjectURL(await api.file(message.id)));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to open the file");
    } finally {
      setBusy(false);
    }
  }

  const name = media?.file_name ?? label;
  const about = [name, media?.size ? fileSize(media.size) : null].filter(Boolean).join(" · ");
  if (media?.view_once) return <span className="opacity-70">{label}, view once. Open it on the phone.</span>;
  if (url && (kind === "image" || kind === "sticker")) {
    return <img src={url} alt={label} className="max-h-72 min-h-8 min-w-8 max-w-full rounded-md" />;
  }
  if (url && kind === "video") return <video src={url} controls className="max-h-72 max-w-full" />;
  if (url && (kind === "audio" || kind === "voice")) {
    return <audio src={url} controls className="max-w-full" />;
  }
  return (
    <>
      {url ? (
        <a href={url} download={name} className="break-all underline">
          Save {about}
        </a>
      ) : (
        <button
          type="button"
          disabled={busy}
          onClick={() => void open()}
          className="btn min-h-8 max-w-full break-all border border-current px-2 py-1 text-left text-xs"
        >
          {busy ? "Fetching…" : `Open ${about}`}
        </button>
      )}
      {error ? <p className="mt-1 text-xs text-[var(--amber)]">{error}</p> : null}
    </>
  );
}

function Tiny({ children, onClick }: { children: ReactNode; onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="btn border border-[var(--line)] px-2 py-1 text-xs"
    >
      {children}
    </button>
  );
}

function useEscape(onClose: () => void) {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
}

function Modal({
  title,
  onClose,
  children,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
}) {
  useEscape(onClose);
  return (
    <div className="fixed inset-0 z-20 flex items-center justify-center bg-black/40 p-4">
      <button className="absolute inset-0" onClick={onClose} aria-label="Close" />
      <div className="card relative z-10 w-full max-w-md p-4">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="text-sm font-semibold">{title}</h2>
          <button onClick={onClose} className="text-xs text-[var(--text-3)]">
            Close
          </button>
        </div>
        {children}
      </div>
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
  useEscape(onClose);
  return (
    <div className="fixed inset-0 z-20 flex justify-end bg-black/40">
      <button className="flex-1" onClick={onClose} aria-label="Close drawer" />
      <aside className="h-full w-full max-w-[520px] border-l border-[var(--line)] bg-[var(--surface)] p-4">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="text-sm font-semibold">{title}</h2>
          <button onClick={onClose} className="text-xs text-[var(--text-3)]">
            Close
          </button>
        </div>
        {children}
      </aside>
    </div>
  );
}

function Skeleton() {
  return <div className="card h-32 animate-pulse bg-[var(--elevated)]" />;
}

function Empty({ title, copy }: { title: string; copy: string }) {
  return (
    <div className="card p-6">
      <p className="text-sm font-medium">{title}</p>
      <p className="mt-1 text-sm text-[var(--text-3)]">{copy}</p>
    </div>
  );
}

function ErrorState({ message }: { message: string }) {
  return <p className="text-sm text-[var(--red)]">{message}</p>;
}

function campaignTone(status: string): "green" | "amber" | "red" | "sky" | "zinc" {
  if (status === "sending" || status === "scheduled") return "sky";
  if (status === "paused") return "amber";
  if (status === "completed" || status === "approved") return "green";
  return "zinc";
}

function campaignProgress(status: string): number {
  if (status === "draft") return 0;
  if (status === "approved") return 35;
  if (status === "scheduled") return 55;
  if (status === "sending") return 75;
  if (status === "paused") return 75;
  if (status === "completed") return 100;
  return 0;
}

function expandSpintax(body: string): string[] {
  const match = body.match(/\{([^{}]+)\}/);
  if (!match) return [body];
  return match[1].split("|").map((part) => body.replace(match[0], part));
}

function healthTone(health: string): "green" | "amber" | "red" | "sky" | "zinc" {
  if (health === "connected") return "green";
  if (health === "paused") return "amber";
  if (health === "tripped") return "red";
  return "sky";
}

function slotColor(status: string) {
  if (status === "sent") return "color-mix(in srgb, var(--accent) 20%, transparent)";
  if (status === "failed") return "color-mix(in srgb, var(--red) 20%, transparent)";
  if (status === "queued") return "color-mix(in srgb, var(--sky) 20%, transparent)";
  if (status === "approved") return "color-mix(in srgb, var(--accent) 12%, transparent)";
  return "var(--elevated)";
}

/** Creates the first organisation on an empty server, then shows its token once. */
function FirstSetup({
  onSignIn,
  onCancel,
}: {
  onSignIn: (token: string) => Promise<void>;
  onCancel: () => void;
}) {
  const [values, setValues] = useState({ secret: "", organization_name: "", tenant_name: "" });
  const [token, setNewToken] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setNewToken((await api.bootstrap(values)).overseer_token);
    } catch (err) {
      const status = err instanceof ApiError ? err.status : 0;
      setError(
        status === 404
          ? "This server was started without BOOTSTRAP_SECRET. Set it and restart."
          : status === 401
            ? "That is not this server's BOOTSTRAP_SECRET."
            : status === 409
              ? "This server is already set up. Sign in with its token."
              : err instanceof Error
                ? err.message
                : "Setup failed",
      );
    } finally {
      setBusy(false);
    }
  }

  const primary =
    "btn w-full bg-[var(--accent)] px-4 py-2 text-sm font-semibold text-[var(--accent-ink)]";
  if (token) {
    return (
      <div>
        <h1 className="mt-3 text-2xl font-semibold">Save your token</h1>
        <p className="mt-2 text-sm text-[var(--text-2)]">
          This is how you sign in. It is shown only once, so keep it in a password manager.
        </p>
        <code
          data-testid="new-token"
          className="mt-6 block border border-[var(--line)] bg-[var(--surface)] px-3 py-2 text-sm break-all select-all"
        >
          {token}
        </code>
        <button type="button" onClick={() => void onSignIn(token)} className={`mt-6 ${primary}`}>
          I saved it, continue
        </button>
      </div>
    );
  }

  const fields = [
    ["secret", "BOOTSTRAP_SECRET from your .env file", "password"],
    ["organization_name", "Organisation name", "text"],
    ["tenant_name", "First team or client", "text"],
  ] as const;
  return (
    <div>
      <h1 className="mt-3 text-2xl font-semibold">Set up this server</h1>
      <form onSubmit={submit} className="mt-6 space-y-4">
        {fields.map(([name, label, type]) => (
          <label key={name} className="block text-sm text-[var(--text-2)]">
            {label}
            <input
              name={name}
              type={type}
              required
              value={values[name]}
              onChange={(event) => setValues({ ...values, [name]: event.target.value })}
              className="input mt-2 w-full border border-[var(--line)] bg-[var(--surface)] px-3 py-2 text-sm"
              autoComplete="off"
            />
          </label>
        ))}
        {error ? <p className="text-sm text-[var(--red)]">{error}</p> : null}
        <button type="submit" disabled={busy} className={primary}>
          {busy ? "Setting up…" : "Create"}
        </button>
      </form>
      <button
        type="button"
        onClick={onCancel}
        className="mt-6 text-left text-sm text-[var(--text-2)] underline"
      >
        Back to sign in
      </button>
    </div>
  );
}
