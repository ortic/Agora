-- Messages typed while an answer is written wait here, not in the browser tab, so closing the tab
-- loses nothing: when the answer ends the server sends them (together, as one message).
CREATE TABLE queued_messages (
    id uuid PRIMARY KEY,
    chat_id uuid NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    content text NOT NULL,
    -- files sent with it: [{ name, mediaType, data (base64) }]
    attachments jsonb NOT NULL DEFAULT '[]',
    -- what the message box had chosen: modelId, webSearch, knowledge, mcp, cloud, effort
    options jsonb NOT NULL DEFAULT '{}',
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX queued_messages_chat ON queued_messages (chat_id, created_at);

-- why the queue waits for the person instead of going out ('stopped': they stopped the answer;
-- otherwise what went wrong sending it); NULL: it goes out when the answer ends
ALTER TABLE chats ADD COLUMN queue_held text;
