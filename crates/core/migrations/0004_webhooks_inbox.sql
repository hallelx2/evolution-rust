-- Slice 4: inbound webhook inbox, per-instance secrets, and agent subscriptions.
-- Version 4 sorts before the timestamped bootstrap schema, so these tables
-- intentionally omit foreign keys. Application code resolves instances and
-- tenants after webhook authentication.

CREATE TABLE IF NOT EXISTS instance_webhook_secrets (
    instance_id TEXT PRIMARY KEY NOT NULL,
    secret TEXT NOT NULL,
    created_at TEXT NOT NULL,
    rotated_at TEXT
);

CREATE TABLE IF NOT EXISTS inbound_messages (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    provider_message_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    from_me INTEGER NOT NULL DEFAULT 0,
    push_name TEXT,
    text TEXT,
    message_timestamp INTEGER,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (instance_id, provider_message_id)
);

CREATE INDEX IF NOT EXISTS idx_inbound_messages_tenant_created
    ON inbound_messages (tenant_id, created_at);
CREATE INDEX IF NOT EXISTS idx_inbound_messages_instance_chat
    ON inbound_messages (instance_id, chat_id);

CREATE TABLE IF NOT EXISTS webhook_subscriptions (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    url TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (tenant_id, url)
);

CREATE INDEX IF NOT EXISTS idx_webhook_subscriptions_tenant
    ON webhook_subscriptions (tenant_id);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY NOT NULL,
    subscription_id TEXT NOT NULL,
    inbound_message_id TEXT,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_status_code INTEGER,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_tenant_created
    ON webhook_deliveries (tenant_id, created_at);
