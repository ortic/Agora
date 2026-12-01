-- What the chat list needs to point out chats with news: an answer finished after the person
-- last looked at the chat.
ALTER TABLE chats ADD COLUMN answered_at timestamptz;
ALTER TABLE chats ADD COLUMN read_at timestamptz;
-- everything up to now counts as seen
UPDATE chats SET answered_at = updated_at, read_at = now();
