import { useEffect, useState, type ReactNode } from "react";
import {
  api,
  type Action,
  type AutomationRule,
  type Condition,
  type Instance,
  type RuleInput,
  type Tenant,
  type WebhookSub,
} from "../api";
import { Empty, ErrorState, Hero, Skeleton } from "../parts";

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

export function AutomationsView({ tenantScope, tenants }: { tenantScope: string; tenants: Tenant[] }) {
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
