-- Slice 2: MCP contact notes, draft-gated outbound sends, and per-instance
-- auto-send policy. Version 20261226000002 sorts after Slice 1's
-- 20261226000001_init.sql so a fresh database applies init first.
-- Application code still resolves tenant/instance ownership through
-- AuthScope before every read or write.

CREATE TABLE IF NOT EXISTS contact_notes (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    contact_jid TEXT NOT NULL,
    notes TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (tenant_id, instance_id, contact_jid)
);

CREATE INDEX IF NOT EXISTS idx_contact_notes_instance
    ON contact_notes (instance_id, contact_jid);

CREATE TABLE IF NOT EXISTS staged_sends (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    to_jid TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'approved', 'rejected', 'sent')),
    created_by_token_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_staged_sends_tenant_status
    ON staged_sends (tenant_id, status, created_at);

CREATE TABLE IF NOT EXISTS instance_auto_send_policies (
    instance_id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    auto_send_policy INTEGER NOT NULL DEFAULT 0 CHECK (auto_send_policy IN (0, 1)),
    updated_at TEXT NOT NULL
);
