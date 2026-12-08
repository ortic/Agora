-- Mail listeners are connectors of their own (`config.mailboxId` names the mailbox), so a mailbox
-- can have several, each with its filter, instructions and chat.
ALTER TABLE user_connectors DROP CONSTRAINT user_connectors_kind_check;
ALTER TABLE user_connectors ADD CONSTRAINT user_connectors_kind_check CHECK (kind IN ('mail', 'mail_listener', 'http'));

INSERT INTO user_connectors (id, user_id, kind, name, enabled, config, prompt, chat_id, events, last_event_at)
SELECT gen_random_uuid(), user_id, 'mail_listener', name || ': new mail', enabled,
       jsonb_build_object('mailboxId', id, 'from', config->'from', 'subject', config->'subject', 'modelId', config->'modelId'),
       prompt, chat_id, events, last_event_at
  FROM user_connectors WHERE kind = 'mail' AND config->>'listen' = 'true';
UPDATE user_connectors SET config = config - 'listen' - 'from' - 'subject' - 'modelId', prompt = '', chat_id = NULL, events = 0, last_event_at = NULL
 WHERE kind = 'mail';
