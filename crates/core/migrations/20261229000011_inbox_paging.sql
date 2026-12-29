-- One chat, newest first. Replaces the index it extends.
CREATE INDEX idx_inbound_messages_chat_created
    ON inbound_messages (instance_id, chat_id, created_at);
DROP INDEX IF EXISTS idx_inbound_messages_instance_chat;
