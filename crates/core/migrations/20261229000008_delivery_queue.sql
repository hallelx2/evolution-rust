-- Subscriber deliveries become a durable queue with a due time.
ALTER TABLE webhook_deliveries ADD COLUMN next_attempt_at TEXT;

UPDATE webhook_deliveries SET next_attempt_at = created_at WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_due
    ON webhook_deliveries (subscription_id, next_attempt_at)
    WHERE status = 'pending';
