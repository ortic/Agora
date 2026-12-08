-- Connectors of a person: what they connect for themselves. A mailbox (IMAP/SMTP) models can
-- read and, when allowed, write in the person's chats; and listeners, which hand what arrives
-- (new mail, an HTTP request) to a chat of the person's, where a model answers it.
CREATE TABLE user_connectors (
    id             uuid PRIMARY KEY,
    user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- mail | http
    kind           text NOT NULL CHECK (kind IN ('mail', 'http')),
    name           text NOT NULL,
    enabled        boolean NOT NULL DEFAULT true,
    -- mail: address, servers, what models may do, whether new mail is listened for; both: modelId
    config         jsonb NOT NULL DEFAULT '{}',
    -- mail: the mailbox's password
    secret_enc     bytea,
    -- http: the hash of the token requests must carry
    token_hash     bytea,
    token_hint     text,
    -- what the model is asked to do with what arrives
    prompt         text NOT NULL DEFAULT '',
    -- the chat what arrives is sent to (made at the first event)
    chat_id        uuid REFERENCES chats(id) ON DELETE SET NULL,
    events         bigint NOT NULL DEFAULT 0,
    last_event_at  timestamptz,
    last_error     text,
    created_at     timestamptz NOT NULL DEFAULT now(),
    -- changes with the settings only: mail connections are rebuilt when it does
    updated_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX user_connectors_user ON user_connectors (user_id);

-- What arrived, until it is in the chat. `key` makes an event arrive once (a message's
-- reference, a request's Idempotency-Key), also when several replicas see it.
CREATE TABLE user_connector_events (
    id            uuid PRIMARY KEY,
    connector_id  uuid NOT NULL REFERENCES user_connectors(id) ON DELETE CASCADE,
    key           text NOT NULL,
    content       text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    delivered_at  timestamptz,
    error         text,
    UNIQUE (connector_id, key)
);
CREATE INDEX user_connector_events_pending ON user_connector_events (connector_id) WHERE delivered_at IS NULL;
