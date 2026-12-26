-- Multi-tenant control plane schema.
-- SQLite types are chosen so a later Postgres migration can map:
--   TEXT ids        -> UUID
--   TEXT timestamps -> TIMESTAMPTZ
--   TEXT json       -> JSONB
-- without changing application-level newtypes.

PRAGMA foreign_keys = ON;

CREATE TABLE organizations (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE tenants (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    name TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX idx_tenants_organization_id ON tenants (organization_id);

CREATE TABLE whatsapp_instances (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    name TEXT NOT NULL,
    engine_name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'unknown',
    created_at TEXT NOT NULL,
    UNIQUE (organization_id, engine_name)
);

CREATE INDEX idx_instances_tenant_id ON whatsapp_instances (tenant_id);
CREATE INDEX idx_instances_organization_id ON whatsapp_instances (organization_id);

CREATE TABLE scoped_tokens (
    id TEXT PRIMARY KEY NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('overseer', 'tenant')),
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT REFERENCES tenants (id),
    created_at TEXT NOT NULL,
    revoked_at TEXT,
    CHECK (
        (scope_kind = 'overseer' AND tenant_id IS NULL)
        OR (scope_kind = 'tenant' AND tenant_id IS NOT NULL)
    )
);

CREATE INDEX idx_scoped_tokens_hash ON scoped_tokens (token_hash);

CREATE TABLE audit_logs (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT REFERENCES tenants (id),
    actor_token_id TEXT NOT NULL,
    action TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_id TEXT,
    details TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);

CREATE INDEX idx_audit_logs_org_created ON audit_logs (organization_id, created_at);

CREATE TRIGGER audit_logs_no_update
BEFORE UPDATE ON audit_logs
BEGIN
    SELECT RAISE(ABORT, 'audit_logs is append-only');
END;

CREATE TRIGGER audit_logs_no_delete
BEFORE DELETE ON audit_logs
BEGIN
    SELECT RAISE(ABORT, 'audit_logs is append-only');
END;
