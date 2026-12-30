import { useEffect, useState } from "react";
import { api, type Approval, type ApprovalDetail } from "../api";
import { Empty, ErrorState, Hero, Progress } from "../parts";

export function ApprovalsView() {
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
