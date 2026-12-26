-- Slice 3: outreach campaigns, content calendar, paced outbound jobs, and anti-ban limits.
-- Version 20261226000003 sorts after the Slice 1 init migration (20261226000001).
-- Parallel slices should use 20261226000002 / 20261226000004 to avoid collisions.

PRAGMA foreign_keys = ON;

CREATE TABLE campaigns (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    instance_id TEXT NOT NULL REFERENCES whatsapp_instances (id),
    name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (
        status IN ('draft', 'approved', 'scheduled', 'sending', 'paused', 'completed')
    ),
    submitted_for_approval INTEGER NOT NULL DEFAULT 0,
    scheduled_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_campaigns_tenant_id ON campaigns (tenant_id);
CREATE INDEX idx_campaigns_instance_id ON campaigns (instance_id);
CREATE INDEX idx_campaigns_status ON campaigns (status);

CREATE TABLE campaign_recipients (
    id TEXT PRIMARY KEY NOT NULL,
    campaign_id TEXT NOT NULL REFERENCES campaigns (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    recipient TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (campaign_id, recipient)
);

CREATE INDEX idx_campaign_recipients_tenant ON campaign_recipients (tenant_id);

CREATE TABLE campaign_steps (
    id TEXT PRIMARY KEY NOT NULL,
    campaign_id TEXT NOT NULL REFERENCES campaigns (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    step_index INTEGER NOT NULL,
    body TEXT NOT NULL,
    delay_secs INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    UNIQUE (campaign_id, step_index)
);

CREATE INDEX idx_campaign_steps_tenant ON campaign_steps (tenant_id);

CREATE TABLE content_calendar_slots (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    instance_id TEXT NOT NULL REFERENCES whatsapp_instances (id),
    recipient TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT,
    status TEXT NOT NULL CHECK (
        status IN ('idea', 'drafted', 'approved', 'queued', 'sent', 'failed')
    ),
    scheduled_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_calendar_slots_tenant ON content_calendar_slots (tenant_id);
CREATE INDEX idx_calendar_slots_instance ON content_calendar_slots (instance_id);
CREATE INDEX idx_calendar_slots_status ON content_calendar_slots (status);
CREATE INDEX idx_calendar_slots_scheduled ON content_calendar_slots (tenant_id, scheduled_at);

CREATE TABLE outbound_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    instance_id TEXT NOT NULL REFERENCES whatsapp_instances (id),
    campaign_id TEXT REFERENCES campaigns (id),
    calendar_slot_id TEXT REFERENCES content_calendar_slots (id),
    step_id TEXT NOT NULL,
    recipient TEXT NOT NULL,
    body TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (
        status IN ('pending', 'claimed', 'sending', 'sent', 'failed', 'skipped')
    ),
    claimed_at TEXT,
    claimed_by TEXT,
    provider_message_id TEXT,
    last_error TEXT,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (tenant_id, recipient, step_id),
    CHECK (
        (campaign_id IS NOT NULL AND calendar_slot_id IS NULL)
        OR (campaign_id IS NULL AND calendar_slot_id IS NOT NULL)
    )
);

CREATE INDEX idx_outbound_jobs_status ON outbound_jobs (status, created_at);
CREATE INDEX idx_outbound_jobs_instance ON outbound_jobs (instance_id, status);
CREATE INDEX idx_outbound_jobs_tenant ON outbound_jobs (tenant_id);

CREATE TABLE instance_rate_limits (
    instance_id TEXT PRIMARY KEY NOT NULL REFERENCES whatsapp_instances (id),
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    daily_cap INTEGER NOT NULL,
    sent_on_date TEXT,
    sent_count INTEGER NOT NULL DEFAULT 0,
    warmup_started_at TEXT NOT NULL,
    circuit_open INTEGER NOT NULL DEFAULT 0,
    circuit_reason TEXT,
    consecutive_errors INTEGER NOT NULL DEFAULT 0,
    unreplied_outbound INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    pause_reason TEXT,
    min_recipient_cooldown_secs INTEGER NOT NULL DEFAULT 86400,
    max_unreplied_outbound INTEGER NOT NULL DEFAULT 50,
    quiet_hours_start INTEGER,
    quiet_hours_end INTEGER,
    jitter_ms_min INTEGER NOT NULL DEFAULT 250,
    jitter_ms_max INTEGER NOT NULL DEFAULT 1500,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_instance_rate_limits_tenant ON instance_rate_limits (tenant_id);

CREATE TABLE recipient_suppressions (
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    recipient TEXT NOT NULL,
    opted_out INTEGER NOT NULL DEFAULT 0,
    reason TEXT,
    last_outbound_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, recipient)
);

CREATE INDEX idx_recipient_suppressions_opted_out
    ON recipient_suppressions (tenant_id, opted_out);

CREATE TABLE instance_recent_sends (
    id TEXT PRIMARY KEY NOT NULL,
    instance_id TEXT NOT NULL REFERENCES whatsapp_instances (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    content_hash TEXT NOT NULL,
    normalized_body TEXT NOT NULL,
    sent_at TEXT NOT NULL
);

CREATE INDEX idx_instance_recent_sends_instance_time
    ON instance_recent_sends (instance_id, sent_at);

CREATE TABLE instance_pacing_state (
    instance_id TEXT PRIMARY KEY NOT NULL REFERENCES whatsapp_instances (id),
    burst_count INTEGER NOT NULL DEFAULT 0,
    burst_target INTEGER NOT NULL DEFAULT 3,
    rest_until TEXT,
    last_send_at TEXT,
    updated_at TEXT NOT NULL
);
