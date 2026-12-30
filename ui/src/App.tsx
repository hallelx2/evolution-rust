import { useEffect, useState, type FormEvent } from "react";
import { api, getToken, setToken, type Me, type Tenant } from "./api";
import { Palette } from "./Palette";
import { NAV, NavIcon, PATH_VIEW, type View } from "./nav";
import { AccessView } from "./views/Access";
import { ApprovalsView } from "./views/Approvals";
import { AuditView } from "./views/Audit";
import { AutomationsView } from "./views/Automations";
import { CalendarView } from "./views/Calendar";
import { CampaignsView } from "./views/Campaigns";
import { FirstSetup } from "./views/FirstSetup";
import { FleetView } from "./views/Fleet";
import { InboxView } from "./views/Inbox";
import { SafetyView } from "./views/Safety";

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
