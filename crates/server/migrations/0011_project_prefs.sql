-- What a person chose for their own chats in a project (the project's owner or anyone it is
-- shared with; nobody chooses for someone else).
CREATE TABLE project_prefs (
    project_id     uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- new chats in the project start with Server on (the cloud environment)
    cloud_default  boolean NOT NULL DEFAULT false,
    -- in the cloud environment, without asking first: file changes, and commands
    -- (none | listed: those that begin like one of auto_allow | all)
    auto_files     boolean NOT NULL DEFAULT false,
    auto_commands  text NOT NULL DEFAULT 'none' CHECK (auto_commands IN ('none', 'listed', 'all')),
    auto_allow     text[] NOT NULL DEFAULT '{}',
    updated_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, user_id)
);
