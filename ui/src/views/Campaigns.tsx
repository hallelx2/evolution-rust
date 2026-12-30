import { useEffect, useState, type FormEvent } from "react";
import { api, type Campaign, type CampaignDetail, type Instance } from "../api";
import { Empty, ErrorState, Hero, Pill, Progress, Tiny } from "../parts";

export function CampaignsView({ tenantScope }: { tenantScope: string }) {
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
