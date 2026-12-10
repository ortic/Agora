-- Rules of mail listeners: a message's sender (and subject) decides the project it is handled in
-- and how far its sender may instruct the model (`config.rules`, `config.projectId`). Each event
-- keeps where it goes; a listener has a chat per project its events go to.
ALTER TABLE user_connector_events
    -- the project of the chat it goes to (NULL: the connector's own chat, `user_connectors.chat_id`)
    ADD COLUMN project_id uuid,
    -- inform: information for the person | instruct: the sender may ask for things, writes wait
    -- for the person's confirmation | act: writes in the mailbox it arrived in run without asking
    ADD COLUMN access text NOT NULL DEFAULT 'inform' CHECK (access IN ('inform', 'instruct', 'act')),
    -- the sender's address, as verified (mail only)
    ADD COLUMN sender text,
    -- act: the rule's senders (addresses, domains), whom mail may go to without asking
    ADD COLUMN allow_to text;

CREATE TABLE user_connector_chats (
    connector_id  uuid NOT NULL REFERENCES user_connectors(id) ON DELETE CASCADE,
    project_id    uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    chat_id       uuid NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    PRIMARY KEY (connector_id, project_id)
);
