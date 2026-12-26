export type Scope =
  | { kind: "overseer"; organization_id: string }
  | { kind: "tenant"; organization_id: string; tenant_id: string };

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
export type InboundMessage = {
  id: string;
  tenant_id: string;
  instance_id: string;
  provider_message_id: string;
  chat_id: string;
  from_me: boolean;
  push_name: string | null;
  text: string | null;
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
  created_at: string;
};
export type PairingQr = {
  instance_name: string;
  state: string;
  code: string | null;
  base64: string | null;
};
export type Campaign = {
  id: string;
  name: string;
  status: string;
  tenant_id?: string;
};
export type CalendarSlot = {
  id: string;
  title: string;
  status: string;
  scheduled_for?: string;
  tenant_id?: string;
};
export type Approval = {
  id: string;
  kind?: string;
  status: string;
  preview?: string;
  tenant_id?: string;
  created_at?: string;
};

const TOKEN_KEY = "overseer.token";

export function getToken(): string | null {
  return sessionStorage.getItem(TOKEN_KEY);
}

export function setToken(token: string | null) {
  if (token) sessionStorage.setItem(TOKEN_KEY, token);
  else sessionStorage.removeItem(TOKEN_KEY);
}

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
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

export async function optional<T>(path: string): Promise<T | null> {
  try {
    return await request<T>(path);
  } catch (error) {
    if (error instanceof ApiError && (error.status === 404 || error.status === 405)) {
      return null;
    }
    throw error;
  }
}

export const api = {
  me: () => request<Me>("/api/me"),
  organization: () => request<Organization>("/api/organization"),
  tenants: () => request<Tenant[]>("/api/tenants"),
  instances: () => request<Instance[]>("/api/instances"),
  instanceStatus: (id: string) => request<InstanceStatus>(`/api/instances/${id}/status`),
  instanceQr: (id: string) => request<PairingQr>(`/api/instances/${id}/qr`),
  chats: (id: string) => request<Chat[]>(`/api/instances/${id}/chats`),
  messages: (id: string, chatId: string) =>
    request<Message[]>(
      `/api/instances/${id}/messages?chat_id=${encodeURIComponent(chatId)}`,
    ),
  inbound: (tenantId?: string) =>
    request<InboundMessage[]>(
      tenantId ? `/api/inbound-messages?tenant_id=${tenantId}` : "/api/inbound-messages",
    ),
  auditLogs: () => request<AuditLog[]>("/api/audit-logs"),
  campaigns: () => optional<Campaign[]>("/api/campaigns"),
  calendar: () => optional<CalendarSlot[]>("/api/calendar"),
  approvals: () => optional<Approval[]>("/api/approvals"),
  decideApproval: (id: string, decision: "approve" | "reject") =>
    request<Approval>(`/api/approvals/${id}/${decision}`, { method: "POST" }),
};
