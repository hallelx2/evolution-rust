-- Engines look sessions up by engine_name alone, so one name must never belong
-- to two organisations. A trigger, not a unique index: a database that already
-- holds a duplicate must still start.
CREATE TRIGGER IF NOT EXISTS whatsapp_instances_engine_name_owner
BEFORE INSERT ON whatsapp_instances
WHEN EXISTS (
    SELECT 1 FROM whatsapp_instances
    WHERE engine_name = NEW.engine_name COLLATE NOCASE
)
BEGIN
    SELECT RAISE(ABORT, 'engine_name is already in use');
END;
