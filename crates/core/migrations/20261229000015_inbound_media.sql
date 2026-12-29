-- What a message was, and what its file is. NULL on messages stored before this.
ALTER TABLE inbound_messages ADD COLUMN kind TEXT;
ALTER TABLE inbound_messages ADD COLUMN media TEXT;
-- Holds the key that decrypts the file, so it is never returned by the API.
ALTER TABLE inbound_messages ADD COLUMN media_ref TEXT;
