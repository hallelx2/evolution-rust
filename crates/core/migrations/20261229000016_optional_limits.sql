-- A daily limit and a warm-up are the owner's choice: NULL means none.
-- Numbers that already have them keep them.
ALTER TABLE instance_rate_limits ADD COLUMN new_daily_cap INTEGER;
ALTER TABLE instance_rate_limits ADD COLUMN new_warmup_started_at TEXT;
UPDATE instance_rate_limits
SET new_daily_cap = daily_cap, new_warmup_started_at = warmup_started_at;
ALTER TABLE instance_rate_limits DROP COLUMN daily_cap;
ALTER TABLE instance_rate_limits DROP COLUMN warmup_started_at;
ALTER TABLE instance_rate_limits RENAME COLUMN new_daily_cap TO daily_cap;
ALTER TABLE instance_rate_limits RENAME COLUMN new_warmup_started_at TO warmup_started_at;
