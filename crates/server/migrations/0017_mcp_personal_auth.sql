-- How an MCP server at a URL is signed in to:
--   server  the organization's credentials (headers / environment in secrets_enc), shared by all
--   token   each person pastes a token of their own (sent as a header)
--   oauth   each person signs in with OAuth (MCP authorization: discovery, dynamic client
--           registration or a client ID set by the admin, PKCE, refresh)
ALTER TABLE mcp_servers ADD COLUMN auth text NOT NULL DEFAULT 'server' CHECK (auth IN ('server', 'token', 'oauth'));
-- the OAuth client Agora registered (or was given) and the authorization server's endpoints:
-- encrypted JSON, cleared when the server's settings change
ALTER TABLE mcp_servers ADD COLUMN oauth_client_enc bytea;

-- A person's own credentials for a server: encrypted JSON {"token", "refresh", "expiresAt"}
CREATE TABLE mcp_user_auth (
    server_id     uuid NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    secret_enc    bytea NOT NULL,
    hint          text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (server_id, user_id)
);

-- OAuth sign-ins started and not finished yet (removed after use or 15 minutes)
CREATE TABLE mcp_oauth_pending (
    state         text PRIMARY KEY,
    server_id     uuid NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    verifier      text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now()
);
