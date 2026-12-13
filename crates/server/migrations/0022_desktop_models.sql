-- Agora Desktop: people share models of the Ollama on their computer with everyone in Agora.
-- The server can't reach that computer, so requests to such a model go down the app's connection
-- (see desktop.rs, "shared models"); to everything else it is an OpenAI-compatible provider.

-- who may share models: a feature like the others (access, groups)
ALTER TABLE desktop_features DROP CONSTRAINT desktop_features_key_check;
ALTER TABLE desktop_features ADD CONSTRAINT desktop_features_key_check CHECK (key IN ('desktop', 'code', 'browser', 'cloud', 'models'));
INSERT INTO desktop_features (key) VALUES ('models');

-- the provider that stands for a device's models (NULL: an ordinary provider). Its base URL is
-- the server's own relay route and its key a token only the server knows.
ALTER TABLE providers ADD COLUMN device_id uuid REFERENCES devices(id) ON DELETE CASCADE;
CREATE UNIQUE INDEX providers_device ON providers (device_id) WHERE device_id IS NOT NULL;
-- false while the device isn't connected (or may not share any more): its models aren't offered
ALTER TABLE providers ADD COLUMN online boolean NOT NULL DEFAULT true;

-- a shared model its device doesn't offer at the moment. The row stays (chats, usage and what an
-- administrator set on it refer to it) and comes back when the device shares the model again;
-- `enabled` remains the administrator's switch.
ALTER TABLE models ADD COLUMN withdrawn boolean NOT NULL DEFAULT false;
