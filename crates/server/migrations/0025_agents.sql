-- Sub-agents with a chat of their own: the chat that started them, and what they are
-- (`agent`: description, type, background, reported, depth, part, worktree, branch).
ALTER TABLE chats ADD COLUMN parent_chat_id uuid REFERENCES chats(id) ON DELETE CASCADE, ADD COLUMN agent jsonb;
CREATE INDEX chats_parent_idx ON chats (parent_chat_id) WHERE parent_chat_id IS NOT NULL;
