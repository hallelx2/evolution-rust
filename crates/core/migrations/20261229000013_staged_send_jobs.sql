-- An approved reply becomes an outbound job, so it is sent, paced and guarded
-- like everything else. Replies approved before this get no job: sending them
-- all at once on upgrade, long after the conversation, would do harm.
CREATE TABLE staged_sends_new (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    to_jid TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL CHECK (
        status IN ('draft', 'needs_edit', 'approved', 'rejected', 'sent', 'failed')
    ),
    created_by_token_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    edit_note TEXT,
    -- Why an approved reply was not sent.
    error TEXT
);
INSERT INTO staged_sends_new
    (id, organization_id, tenant_id, instance_id, to_jid, body, status,
     created_by_token_id, created_at, updated_at, edit_note)
SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
       created_by_token_id, created_at, updated_at, edit_note
FROM staged_sends;
DROP TABLE staged_sends;
ALTER TABLE staged_sends_new RENAME TO staged_sends;
CREATE INDEX idx_staged_sends_tenant_status
    ON staged_sends (tenant_id, status, created_at);
CREATE INDEX idx_staged_sends_org_status
    ON staged_sends (organization_id, status, created_at);

CREATE TABLE outbound_jobs_new (
    id TEXT PRIMARY KEY NOT NULL,
    organization_id TEXT NOT NULL REFERENCES organizations (id),
    tenant_id TEXT NOT NULL REFERENCES tenants (id),
    instance_id TEXT NOT NULL REFERENCES whatsapp_instances (id),
    campaign_id TEXT REFERENCES campaigns (id),
    calendar_slot_id TEXT REFERENCES content_calendar_slots (id),
    staged_send_id TEXT REFERENCES staged_sends (id),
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
    not_before TEXT,
    step_index INTEGER NOT NULL DEFAULT 0,
    delay_secs INTEGER NOT NULL DEFAULT 0,
    UNIQUE (tenant_id, recipient, step_id),
    CHECK (
        (campaign_id IS NOT NULL) + (calendar_slot_id IS NOT NULL)
            + (staged_send_id IS NOT NULL) = 1
    )
);
INSERT INTO outbound_jobs_new
    (id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
     step_id, recipient, body, idempotency_key, status, claimed_at, claimed_by,
     provider_message_id, last_error, attempt_count, created_at, updated_at,
     not_before, step_index, delay_secs)
SELECT id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
       step_id, recipient, body, idempotency_key, status, claimed_at, claimed_by,
       provider_message_id, last_error, attempt_count, created_at, updated_at,
       not_before, step_index, delay_secs
FROM outbound_jobs;
DROP TABLE outbound_jobs;
ALTER TABLE outbound_jobs_new RENAME TO outbound_jobs;
CREATE INDEX idx_outbound_jobs_status ON outbound_jobs (status, created_at);
CREATE INDEX idx_outbound_jobs_instance ON outbound_jobs (instance_id, status);
CREATE INDEX idx_outbound_jobs_tenant ON outbound_jobs (tenant_id);
CREATE INDEX idx_outbound_jobs_campaign
    ON outbound_jobs (tenant_id, campaign_id, created_at);
CREATE INDEX idx_outbound_jobs_claimable
    ON outbound_jobs (status, created_at, instance_id);
CREATE INDEX idx_outbound_jobs_sequence
    ON outbound_jobs (campaign_id, recipient, step_index);

-- The reply follows its job in the same write, whichever path ends the job:
-- a send, a refusal, an opt-out or a crash.
CREATE TRIGGER staged_send_follows_job
AFTER UPDATE OF status ON outbound_jobs
WHEN NEW.staged_send_id IS NOT NULL AND NEW.status IN ('sent', 'failed', 'skipped')
BEGIN
    UPDATE staged_sends
    SET status = CASE NEW.status WHEN 'sent' THEN 'sent' ELSE 'failed' END,
        error = CASE NEW.status WHEN 'sent' THEN NULL ELSE NEW.last_error END,
        updated_at = NEW.updated_at
    WHERE id = NEW.staged_send_id AND status = 'approved';
END;
