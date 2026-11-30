-- Cloud environments: a virtual machine on the server, per person or per shared project, in
-- which models work on code (like in a dev container on the person's computer, but it keeps
-- running when that computer is off).

-- who may have one: a feature like the desktop app's (access, groups, settings)
ALTER TABLE desktop_features DROP CONSTRAINT desktop_features_key_check;
ALTER TABLE desktop_features ADD CONSTRAINT desktop_features_key_check CHECK (key IN ('desktop', 'code', 'browser', 'cloud'));
INSERT INTO desktop_features (key) VALUES ('cloud');

CREATE TABLE cloud_envs (
    id               uuid PRIMARY KEY,
    -- a person's own environment, or a shared project's (exactly one of the two)
    user_id          uuid UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    project_id       uuid UNIQUE REFERENCES projects(id) ON DELETE CASCADE,
    CHECK ((user_id IS NULL) <> (project_id IS NULL)),
    -- what it was created with
    cpus             integer NOT NULL,
    memory_mib       integer NOT NULL,
    disk_gib         integer NOT NULL,
    image            text NOT NULL,
    -- stays running (also after a restart of the server) instead of stopping when idle
    keep_running     boolean NOT NULL DEFAULT false,
    created_at       timestamptz NOT NULL DEFAULT now(),
    -- the last tool call (or start) in it
    last_used_at     timestamptz NOT NULL DEFAULT now(),
    started_at       timestamptz,
    stopped_at       timestamptz,
    -- unused for long: since then its owner is asked (in the app) whether it is still needed;
    -- set back when it is used or kept, and it is deleted when nobody answers in time
    notice_at        timestamptz,
    last_error       text
);

-- the folders of projects in an environment (fixed at first use, so renaming a project
-- doesn't lose its files)
CREATE TABLE cloud_folders (
    env_id      uuid NOT NULL REFERENCES cloud_envs(id) ON DELETE CASCADE,
    -- NULL: chats without a project
    project_id  uuid REFERENCES projects(id) ON DELETE SET NULL,
    folder      text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (env_id, folder)
);
CREATE UNIQUE INDEX cloud_folders_project ON cloud_folders (env_id, project_id) WHERE project_id IS NOT NULL;

-- a project can name its git repository (cloned into its folder at first use) and have a
-- cloud environment of its own that everyone it is shared with works in
ALTER TABLE projects ADD COLUMN git_url text;
ALTER TABLE projects ADD COLUMN shared_env boolean NOT NULL DEFAULT false;

-- calls in cloud environments are recorded like the desktop app's
ALTER TABLE tool_events ADD COLUMN env_id uuid;
CREATE INDEX tool_events_env ON tool_events (env_id, created_at) WHERE env_id IS NOT NULL;
