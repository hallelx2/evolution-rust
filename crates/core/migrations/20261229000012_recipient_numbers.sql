-- One spelling per phone number, so that an opt-out holds however the number
-- is written: digits only, no leading +, no @s.whatsapp.net.
CREATE TEMP TABLE recipient_spellings AS
SELECT tenant_id, recipient,
       replace(replace(replace(replace(replace(replace(replace(replace(
           recipient, '@s.whatsapp.net', ''), '@c.us', ''),
           '+', ''), ' ', ''), '-', ''), '(', ''), ')', ''), '.', '') AS number
FROM recipient_suppressions
WHERE recipient NOT LIKE '%@%'
   OR recipient LIKE '%@s.whatsapp.net'
   OR recipient LIKE '%@c.us';

INSERT INTO recipient_suppressions
    (tenant_id, recipient, opted_out, reason, last_outbound_at, created_at, updated_at)
SELECT old.tenant_id, spelling.number, max(old.opted_out),
       max(CASE WHEN old.opted_out = 1 THEN old.reason END),
       max(old.last_outbound_at), min(old.created_at), max(old.updated_at)
FROM recipient_suppressions AS old
JOIN recipient_spellings AS spelling USING (tenant_id, recipient)
WHERE spelling.number <> old.recipient AND spelling.number <> ''
GROUP BY old.tenant_id, spelling.number
ON CONFLICT (tenant_id, recipient) DO UPDATE SET
    reason = CASE WHEN recipient_suppressions.opted_out = 1
                  THEN recipient_suppressions.reason ELSE excluded.reason END,
    opted_out = max(recipient_suppressions.opted_out, excluded.opted_out),
    last_outbound_at = max(
        coalesce(recipient_suppressions.last_outbound_at, excluded.last_outbound_at),
        coalesce(excluded.last_outbound_at, recipient_suppressions.last_outbound_at));

DELETE FROM recipient_suppressions
WHERE EXISTS (
    SELECT 1 FROM recipient_spellings AS spelling
    WHERE spelling.tenant_id = recipient_suppressions.tenant_id
      AND spelling.recipient = recipient_suppressions.recipient
      AND spelling.number <> spelling.recipient AND spelling.number <> '');

DROP TABLE recipient_spellings;
