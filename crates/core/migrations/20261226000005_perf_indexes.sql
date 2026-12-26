-- Performance indexes for hot tenant-scoped reads.
-- Versions stay strictly after 20261226000004 so a fresh database applies
-- init, MCP, outreach, and webhook schema first.

CREATE INDEX IF NOT EXISTS idx_audit_logs_tenant_created
    ON audit_logs (organization_id, tenant_id, created_at);

CREATE INDEX IF NOT EXISTS idx_instances_org_created
    ON whatsapp_instances (organization_id, created_at);
CREATE INDEX IF NOT EXISTS idx_instances_tenant_created
    ON whatsapp_instances (tenant_id, created_at);

CREATE INDEX IF NOT EXISTS idx_inbound_messages_org_created
    ON inbound_messages (organization_id, created_at);
CREATE INDEX IF NOT EXISTS idx_inbound_messages_org_tenant_created
    ON inbound_messages (organization_id, tenant_id, created_at);
CREATE INDEX IF NOT EXISTS idx_inbound_messages_org_instance_created
    ON inbound_messages (organization_id, instance_id, created_at);
CREATE INDEX IF NOT EXISTS idx_inbound_messages_org_tenant_instance_created
    ON inbound_messages (organization_id, tenant_id, instance_id, created_at);

CREATE INDEX IF NOT EXISTS idx_webhook_subscriptions_org_created
    ON webhook_subscriptions (organization_id, created_at);
CREATE INDEX IF NOT EXISTS idx_webhook_subscriptions_org_tenant_created
    ON webhook_subscriptions (organization_id, tenant_id, created_at);

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_org_created
    ON webhook_deliveries (organization_id, created_at);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_org_tenant_created
    ON webhook_deliveries (organization_id, tenant_id, created_at);

CREATE INDEX IF NOT EXISTS idx_outbound_jobs_campaign
    ON outbound_jobs (tenant_id, campaign_id, created_at);
CREATE INDEX IF NOT EXISTS idx_outbound_jobs_claimable
    ON outbound_jobs (status, created_at, instance_id);

CREATE INDEX IF NOT EXISTS idx_staged_sends_org_status
    ON staged_sends (organization_id, status, created_at);

CREATE INDEX IF NOT EXISTS idx_campaigns_org_tenant
    ON campaigns (organization_id, tenant_id, created_at);
