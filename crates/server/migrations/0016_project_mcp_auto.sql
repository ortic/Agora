-- What a person lets run without asking in their own chats of a project, per MCP server:
-- {"<server id>": "read" (the tools it marks read-only) | "all"}; servers not named ask.
ALTER TABLE project_prefs ADD COLUMN auto_mcp jsonb NOT NULL DEFAULT '{}';

-- an MCP server can also always ask, whatever people chose for their projects
ALTER TABLE mcp_servers DROP CONSTRAINT mcp_servers_approval_check;
ALTER TABLE mcp_servers ADD CONSTRAINT mcp_servers_approval_check CHECK (approval IN ('ask', 'auto', 'always'));
