export type Scope =
  | { kind: "overseer"; organization_id: string }
  | { kind: "tenant"; organization_id: string; tenant_id: string }
  | {
      kind: "instance";
      organization_id: string;
      tenant_id: string;
      instance_id: string;
    };

export type Me = { token_id: string; scope: Scope };
export type Organization = { id: string; name: string; created_at: string };
export type Tenant = {
  id: string;
  organization_id: string;
  name: string;
  created_at: string;
};
export type Instance = {
  id: string;
  organization_id: string;
  tenant_id: string;
  name: string;
  engine_name: string;
  engine_kind?: string;
  status: string;
  created_at: string;
};
export type InstanceStatus = { instance_name: string; state: string };
export type Chat = {
  remote_jid: string;
  name: string | null;
  unread_count: number | null;
};
export type Message = {
  id: string;
  chat_id: string;
  from_me: boolean;
  text: string | null;
  timestamp: number | null;
};
export type MediaInfo = {
  mimetype: string | null;
  size: number | null;
  file_name: string | null;
  view_once: boolean;
};
export type InboundMessage = {
  id: string;
  tenant_id: string;
  instance_id: string;
  provider_message_id: string;
  chat_id: string;
  from_me: boolean;
  push_name: string | null;
  text: string | null;
  kind: string | null;
  media: MediaInfo | null;
  message_timestamp: number | null;
  created_at: string;
};
export type AuditLog = {
  id: string;
  tenant_id: string | null;
  action: string;
  resource_type: string;
  resource_id: string | null;
  details: unknown;
  outcome?: string;
  instance_id?: string | null;
  created_at: string;
};
export type PairingQr = {
  instance_name: string;
  state: string;
  code: string | null;
  base64: string | null;
};
export type PairingCode = {
  instance_name: string;
  code: string;
  expires_in_secs: number;
};
/** Rows per request, the server's default. A full page means there may be more. */
export const PAGE_SIZE = 100;
export type RateLimit = {
  instance_id: string;
  daily_cap: number | null;
  sent_count: number;
  sent_on_date: string | null;
  warmup_started_at: string | null;
  circuit_open: boolean;
  consecutive_errors: number;
  unreplied_outbound: number;
  paused: boolean;
  quiet_hours_start: number | null;
  quiet_hours_end: number | null;
  timezone: string;
  max_unreplied_outbound: number;
};
export type FleetRow = {
  instance: Instance;
  health: string;
  warmup_day: number | null;
  warmup_tier: string | null;
  daily_cap: number | null;
  effective_cap: number | null;
  sent_today: number;
  paused: boolean;
  circuit_open: boolean;
  unreplied_outbound: number;
  max_unreplied_outbound: number;
  heartbeat: number[];
  timezone: string;
};
export type FleetOverview = {
  connected: number;
  reconnecting: number;
  paused: number;
  tripped: number;
  sent_today: number;
  warmup_cap_total: number | null;
  open_breakers: number;
  awaiting_approvals: number;
  instances: FleetRow[];
};
export type Campaign = {
  id: string;
  name: string;
  status: string;
  tenant_id: string;
  instance_id: string;
  submitted_for_approval?: boolean;
};
export type CampaignDetail = Campaign & {
  recipients: { recipient: string }[];
  steps: { body: string; delay_secs: number }[];
};
export type CalendarSlot = {
  id: string;
  title: string;
  status: string;
  scheduled_at: string;
  tenant_id: string;
  instance_id: string;
  recipient: string;
  body: string | null;
};
export type Approval = {
  id: string;
  kind?: string;
  status: string;
  preview?: string;
  tenant_id?: string;
  created_at?: string;
  instance_id?: string | null;
  body?: string | null;
  to_jid?: string | null;
  error?: string | null;
};
export type ApprovalDetail = {
  id: string;
  kind?: string;
  status: string;
  preview?: string;
  tenant_id?: string;
  body?: string | null;
  to_jid?: string | null;
  instance_id?: string | null;
  error?: string | null;
  spintax_preview?: string | null;
  variants?: string[];
  warmup_day?: number | null;
  warmup_cap?: number | null;
  risk?: {
    content_similarity: number;
    hourly_velocity: number;
    cadence_cv: number | null;
    one_way_ratio: number;
    quiet_hours: boolean;
    cooldown: boolean;
  };
};
export type TokenMeta = {
  id: string;
  name: string;
  token_prefix: string;
  scope: Scope;
  created_at: string;
  expires_at: string | null;
  last_used_at: string | null;
  revoked_at: string | null;
};
export type Condition =
  | { type: "keyword"; words: string[]; whole_message: boolean }
  | { type: "regex"; pattern: string }
  | { type: "first_contact" }
  | { type: "out_of_hours"; open: number; close: number; timezone: string; days: string[] };
export type Action =
  | { type: "reply"; text: string }
  | { type: "opt_out" }
  | { type: "note"; text: string }
  | { type: "notify"; subscription_id: string };
export type RuleInput = {
  name: string;
  instance_id: string | null;
  enabled: boolean;
  when: Condition[];
  then: Action[];
};
export type AutomationRule = RuleInput & {
  id: string;
  tenant_id: string;
  run_count: number;
  last_run_at: string | null;
};
export type WebhookSub = { id: string; tenant_id: string; url: string };
export type WebhookDelivery = {
  id: string;
  status: string;
  attempts: number;
  created_at: string;
};
export type RecipientState = {
  recipient: string;
  opted_out: boolean;
  in_cooldown: boolean;
  reason: string | null;
};

const TOKEN_KEY = "overseer.token";

export function getToken(): string | null {
  return localStorage.getItem(TOKEN_KEY);
}

export function setToken(token: string | null) {
  if (token) localStorage.setItem(TOKEN_KEY, token);
  else localStorage.removeItem(TOKEN_KEY);
}

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function requestFile(path: string): Promise<Blob> {
  const response = await fetch(path, { headers: { Authorization: `Bearer ${getToken()}` } });
  if (response.ok) return response.blob();
  const data = (await response.json().catch(() => null)) as { message?: string } | null;
  throw new ApiError(response.status, data?.message ?? `Request failed (${response.status})`);
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const token = getToken();
  const headers = new Headers(init.headers);
  if (token) headers.set("Authorization", `Bearer ${token}`);
  if (init.body && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  const response = await fetch(path, { ...init, headers });
  const text = await response.text();
  const data = text ? (JSON.parse(text) as unknown) : null;
  if (!response.ok) {
    const message =
      data && typeof data === "object" && "message" in data
        ? String((data as { message: string }).message)
        : `Request failed (${response.status})`;
    throw new ApiError(response.status, message);
  }
  return data as T;
}

export const api = {
  needsSetup: () =>
    request<{ needs_setup: boolean }>("/api/bootstrap").then((state) => state.needs_setup),
  bootstrap: (body: { secret: string; organization_name: string; tenant_name: string }) =>
    request<{ overseer_token: string }>("/api/bootstrap", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  me: () => request<Me>("/api/me"),
  file: (messageId: string) => requestFile(`/api/inbound-messages/${messageId}/media`),
  organization: () => request<Organization>("/api/organization"),
  tenants: () => request<Tenant[]>("/api/tenants"),
  instances: () => request<Instance[]>("/api/instances"),
  createInstance: (body: {
    tenant_id?: string;
    name: string;
    engine_name?: string;
  }) =>
    request<Instance>("/api/instances", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  fleetStatus: () => request<Record<string, InstanceStatus>>("/api/fleet/status"),
  fleetOverview: () => request<FleetOverview>("/api/fleet/overview"),
  instanceQr: (id: string) => request<PairingQr>(`/api/instances/${id}/qr`),
  pairingCode: (id: string, phone: string) =>
    request<PairingCode>(`/api/instances/${id}/pairing-code`, {
      method: "POST",
      body: JSON.stringify({ phone }),
    }),
  pauseInstance: (id: string) =>
    request<RateLimit>(`/api/instances/${id}/pause`, { method: "POST" }),
  resumeInstance: (id: string) =>
    request<RateLimit>(`/api/instances/${id}/resume`, { method: "POST" }),
  resetBreaker: (id: string) =>
    request<RateLimit>(`/api/instances/${id}/breaker/reset`, { method: "POST" }),
  patchRateLimits: (
    id: string,
    body: {
      daily_cap?: number | null;
      warmup_started_at?: string | null;
      quiet_hours_start?: number | null;
      quiet_hours_end?: number | null;
      timezone?: string;
    },
  ) =>
    request<RateLimit>(`/api/instances/${id}/rate-limits`, {
      method: "PATCH",
      body: JSON.stringify(body),
    }),
  rateLimits: (id: string) => request<RateLimit>(`/api/instances/${id}/rate-limits`),
  killSwitch: (paused: boolean, instance_id?: string) =>
    request<{ paused: boolean }>("/api/fleet/kill-switch", {
      method: "POST",
      body: JSON.stringify({ paused, instance_id }),
    }),
  chats: (id: string) => request<Chat[]>(`/api/instances/${id}/chats`),
  messages: (id: string, chatId: string) =>
    request<Message[]>(
      `/api/instances/${id}/messages?chat_id=${encodeURIComponent(chatId)}`,
    ),
  inbound: (query: {
    instance_id: string;
    chat_id?: string;
    limit?: string;
    before?: string;
    q?: string;
  }) => request<InboundMessage[]>(`/api/inbound-messages?${new URLSearchParams(query)}`),
  /** Answers when a message arrives, or with none after half a minute. */
  newMessages: (id: string, after: number | null, signal: AbortSignal) =>
    request<{ cursor: number; messages: InboundMessage[] }>(
      `/api/instances/${id}/new-messages${after === null ? "" : `?after=${after}`}`,
      { signal },
    ),
  recipientState: (id: string, recipient: string) =>
    request<RecipientState>(
      `/api/instances/${id}/recipient-state?recipient=${encodeURIComponent(recipient)}`,
    ),
  stageSend: (id: string, to: string, text: string) =>
    request(`/api/instances/${id}/stage-send`, {
      method: "POST",
      body: JSON.stringify({ to, text }),
    }),
  auditLogs: (query = "") => request<AuditLog[]>(`/api/audit-logs${query}`),
  campaigns: () => request<Campaign[]>("/api/campaigns"),
  campaign: (id: string) => request<CampaignDetail>(`/api/campaigns/${id}`),
  createCampaign: (body: { tenant_id?: string; instance_id: string; name: string }) =>
    request<Campaign>("/api/campaigns", { method: "POST", body: JSON.stringify(body) }),
  addCampaignRecipients: (id: string, recipients: string[]) =>
    request(`/api/campaigns/${id}/recipients`, {
      method: "POST",
      body: JSON.stringify({ recipients }),
    }),
  draftCampaignSequence: (id: string, steps: { body: string; delay_secs: number }[]) =>
    request(`/api/campaigns/${id}/sequence`, {
      method: "POST",
      body: JSON.stringify({ steps }),
    }),
  campaignAction: (id: string, action: string, body?: unknown) =>
    request(`/api/campaigns/${id}/${action}`, {
      method: "POST",
      body: body ? JSON.stringify(body) : undefined,
    }),
  calendar: () => request<CalendarSlot[]>("/api/calendar"),
  planSlots: (body: unknown) =>
    request("/api/calendar/slots", { method: "POST", body: JSON.stringify(body) }),
  draftSlot: (id: string, body: string) =>
    request(`/api/calendar/slots/${id}/draft`, {
      method: "POST",
      body: JSON.stringify({ body }),
    }),
  approveSlot: (id: string) =>
    request(`/api/calendar/slots/${id}/approve`, { method: "POST" }),
  rescheduleSlot: (id: string, scheduled_at: string) =>
    request(`/api/calendar/slots/${id}/reschedule`, {
      method: "POST",
      body: JSON.stringify({ scheduled_at }),
    }),
  approvals: () => request<Approval[]>("/api/approvals"),
  approval: (id: string) => request<ApprovalDetail>(`/api/approvals/${id}`),
  decideApproval: (id: string, decision: "approve" | "reject") =>
    request<Approval>(`/api/approvals/${id}/${decision}`, { method: "POST" }),
  requestEdit: (id: string, note: string) =>
    request(`/api/approvals/${id}/request-edit`, {
      method: "POST",
      body: JSON.stringify({ note }),
    }),
  automations: (tenantId: string) =>
    request<AutomationRule[]>(`/api/automations?tenant_id=${tenantId}`),
  createAutomation: (tenantId: string, rule: RuleInput) =>
    request<AutomationRule>("/api/automations", {
      method: "POST",
      body: JSON.stringify({ tenant_id: tenantId, ...rule }),
    }),
  updateAutomation: (id: string, rule: RuleInput) =>
    request<AutomationRule>(`/api/automations/${id}`, {
      method: "PUT",
      body: JSON.stringify(rule),
    }),
  deleteAutomation: (id: string) => request(`/api/automations/${id}`, { method: "DELETE" }),
  autoSend: (id: string) => request<{ enabled: boolean }>(`/api/instances/${id}/auto-send`),
  setAutoSend: (id: string, enabled: boolean) =>
    request<{ enabled: boolean }>(`/api/instances/${id}/auto-send`, {
      method: "PUT",
      body: JSON.stringify({ enabled }),
    }),
  tokens: () => request<TokenMeta[]>("/api/tokens"),
  issueToken: (body: unknown) =>
    request<{ token_id: string; token: string; scope: Scope }>("/api/tokens", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  revokeToken: (id: string) =>
    request(`/api/tokens/${id}/revoke`, { method: "POST" }),
  subscriptions: () => request<WebhookSub[]>("/api/webhooks/subscriptions"),
  deliveries: () => request<WebhookDelivery[]>("/api/webhooks/deliveries"),
  rotateWebhook: (id: string) =>
    request<{ secret: string }>(`/api/instances/${id}/webhook-secret`, {
      method: "POST",
      body: JSON.stringify({ grace_hours: 24 }),
    }),
};
