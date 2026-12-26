-- when a message last changed: an app that kept a chat asks for what changed since (`GET /chats/{id}?since=`)
ALTER TABLE messages ADD COLUMN changed_at timestamptz NOT NULL DEFAULT now();

CREATE FUNCTION message_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.changed_at := clock_timestamp();
    RETURN NEW;
END $$;
CREATE TRIGGER message_changed BEFORE UPDATE ON messages FOR EACH ROW EXECUTE FUNCTION message_changed();
