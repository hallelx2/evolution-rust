CREATE TABLE automation_rules (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    -- NULL covers every number of the tenant.
    instance_id TEXT REFERENCES whatsapp_instances (id),
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    conditions TEXT NOT NULL,
    actions TEXT NOT NULL,
    run_count INTEGER NOT NULL DEFAULT 0,
    last_run_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_automation_rules_tenant ON automation_rules (tenant_id, created_at);

-- Messages waiting for the rules, written with the message itself and removed
-- by the transaction that acts on them, so each is acted on exactly once.
CREATE TABLE automation_queue (
    message_id TEXT PRIMARY KEY NOT NULL REFERENCES inbound_messages (id),
    attempts INTEGER NOT NULL DEFAULT 0
);

-- Which rule wrote a reply. NULL means a person or an agent did.
ALTER TABLE staged_sends ADD COLUMN automation_rule_id TEXT;
CREATE INDEX idx_staged_sends_automation
    ON staged_sends (instance_id, to_jid, created_at)
    WHERE automation_rule_id IS NOT NULL;
