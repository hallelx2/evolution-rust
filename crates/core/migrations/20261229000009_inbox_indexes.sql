-- Both are covered by the organisation-first indexes, which every query uses,
-- and each one costs a write per message.
DROP INDEX IF EXISTS idx_inbound_messages_tenant_created;
DROP INDEX IF EXISTS idx_inbound_messages_org_tenant_instance_created;
