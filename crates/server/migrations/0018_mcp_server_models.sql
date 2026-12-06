-- An MCP server's tools are offered only to these models (ids of `models`; empty: every model).
-- A model deleted later simply never matches.
ALTER TABLE mcp_servers ADD COLUMN models uuid[] NOT NULL DEFAULT '{}';
