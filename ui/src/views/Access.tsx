import { useEffect, useState, type FormEvent } from "react";
import {
  api,
  type Instance,
  type Me,
  type Tenant,
  type TokenMeta,
  type WebhookDelivery,
  type WebhookSub,
} from "../api";
import { Bars, ErrorState, Hero, Modal, Tiny } from "../parts";

export function AccessView({ me, tenants }: { me: Me; tenants: Tenant[] }) {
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
