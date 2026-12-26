-- Slice 6: fleet controls, instance-scoped tokens, webhook rotation grace,
-- approval edit requests, and audit outcomes. Additive on top of 20261226000005.

PRAGMA foreign_keys = ON;

ALTER TABLE whatsapp_instances ADD COLUMN engine_kind TEXT NOT NULL DEFAULT 'mock';

ALTER TABLE instance_rate_limits ADD COLUMN timezone TEXT NOT NULL DEFAULT 'UTC';

ALTER TABLE instance_webhook_secrets ADD COLUMN previous_secret TEXT;
ALTER TABLE instance_webhook_secrets ADD COLUMN previous_secret_expires_at TEXT;

ALTER TABLE audit_logs ADD COLUMN outcome TEXT NOT NULL DEFAULT 'allowed';
ALTER TABLE audit_logs ADD COLUMN instance_id TEXT;

CREATE INDEX IF NOT EXISTS idx_audit_logs_org_outcome_created
    ON audit_logs (organization_id, outcome, created_at);
CREATE INDEX IF NOT EXISTS idx_audit_logs_org_action_created
    ON audit_logs (organization_id, action, created_at);
CREATE INDEX IF NOT EXISTS idx_audit_logs_org_instance_created
    ON audit_logs (organization_id, instance_id, created_at);

ALTER TABLE staged_sends ADD COLUMN edit_note TEXT;
ALTER TABLE campaigns ADD COLUMN edit_note TEXT;
ALTER TABLE content_calendar_slots ADD COLUMN edit_note TEXT;

-- Rebuild staged_sends so status may be needs_edit.
CREATE TABLE staged_sends_new (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    to_jid TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'needs_edit', 'approved', 'rejected', 'sent')),
    created_by_token_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    edit_note TEXT
);

INSERT INTO staged_sends_new
    (id, organization_id, tenant_id, instance_id, to_jid, body, status,
     created_by_token_id, created_at, updated_at, edit_note)
SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
       created_by_token_id, created_at, updated_at, edit_note
FROM staged_sends;

DROP TABLE staged_sends;
ALTER TABLE staged_sends_new RENAME TO staged_sends;

CREATE INDEX IF NOT EXISTS idx_staged_sends_tenant_status
    ON staged_sends (tenant_id, status, created_at);
CREATE INDEX IF NOT EXISTS idx_staged_sends_org_status
    ON staged_sends (organization_id, status, created_at);

-- Rebuild scoped_tokens for instance scope and token metadata.
CREATE TABLE scoped_tokens_new (
    id TEXT PRIMARY KEY NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('overseer', 'tenant', 'instance')),
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT REFERENCES tenants (id),
    instance_id TEXT REFERENCES whatsapp_instances (id),
    name TEXT NOT NULL DEFAULT 'token',
    token_prefix TEXT NOT NULL DEFAULT 'evr_',
    created_at TEXT NOT NULL,
    expires_at TEXT,
    last_used_at TEXT,
    revoked_at TEXT,
    CHECK (
        (scope_kind = 'overseer' AND tenant_id IS NULL AND instance_id IS NULL)
        OR (scope_kind = 'tenant' AND tenant_id IS NOT NULL AND instance_id IS NULL)
        OR (scope_kind = 'instance' AND tenant_id IS NOT NULL AND instance_id IS NOT NULL)
    )
);

INSERT INTO scoped_tokens_new
    (id, token_hash, scope_kind, organization_id, tenant_id, instance_id,
     name, token_prefix, created_at, expires_at, last_used_at, revoked_at)
SELECT id, token_hash, scope_kind, organization_id, tenant_id, NULL,
       'token', 'evr_', created_at, NULL, NULL, revoked_at
FROM scoped_tokens;

DROP TABLE scoped_tokens;
ALTER TABLE scoped_tokens_new RENAME TO scoped_tokens;

CREATE INDEX IF NOT EXISTS idx_scoped_tokens_hash ON scoped_tokens (token_hash);
CREATE INDEX IF NOT EXISTS idx_scoped_tokens_org_created
    ON scoped_tokens (organization_id, created_at);
