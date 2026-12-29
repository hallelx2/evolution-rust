-- Outbound jobs carry their own due time and position in the sequence.
-- `not_before` is NULL for jobs that may go at once (calendar slots check
-- their own scheduled_at).
ALTER TABLE outbound_jobs ADD COLUMN not_before TEXT;
ALTER TABLE outbound_jobs ADD COLUMN step_index INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbound_jobs ADD COLUMN delay_secs INTEGER NOT NULL DEFAULT 0;

UPDATE outbound_jobs
SET not_before = (SELECT c.scheduled_at FROM campaigns c WHERE c.id = outbound_jobs.campaign_id),
    step_index = COALESCE(
        (SELECT s.step_index FROM campaign_steps s WHERE s.id = outbound_jobs.step_id), 0),
    delay_secs = COALESCE(
        (SELECT s.delay_secs FROM campaign_steps s WHERE s.id = outbound_jobs.step_id), 0)
WHERE campaign_id IS NOT NULL;

CREATE INDEX idx_outbound_jobs_sequence
    ON outbound_jobs (campaign_id, recipient, step_index);
