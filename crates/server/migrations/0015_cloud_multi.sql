-- Several cloud environments per person (as many as an administrator allows, for everyone and
-- per person), each with a name and shared by its owner like a project is: with everyone or
-- with groups. A project names the environment its chats work in by default, and so can each
-- person for their own chats in it. Projects no longer have environments of their own: those
-- there were become their project owner's, shared the way the project is.

ALTER TABLE cloud_envs ADD COLUMN name text NOT NULL DEFAULT '';
-- private | everyone | groups (only members of cloud_env_groups)
ALTER TABLE cloud_envs ADD COLUMN access text NOT NULL DEFAULT 'private' CHECK (access IN ('private', 'everyone', 'groups'));

CREATE TABLE cloud_env_groups (
    env_id    uuid NOT NULL REFERENCES cloud_envs(id) ON DELETE CASCADE,
    group_id  uuid NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    PRIMARY KEY (env_id, group_id)
);

-- the environment the project's chats work in (of those who may use it; the others work in
-- their own)
ALTER TABLE projects ADD COLUMN env_id uuid REFERENCES cloud_envs(id) ON DELETE SET NULL;
-- and what a person chose instead for their own chats in the project
ALTER TABLE project_prefs ADD COLUMN env_id uuid REFERENCES cloud_envs(id) ON DELETE SET NULL;

-- per person: how many environments they may have (NULL: as the settings say), and the one
-- their chats work in when nothing else names one (NULL: their oldest)
CREATE TABLE cloud_users (
    user_id      uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    max_envs     integer CHECK (max_envs BETWEEN 0 AND 50),
    default_env  uuid REFERENCES cloud_envs(id) ON DELETE SET NULL
);

-- (an environment was a person's only one, or a project's)
ALTER TABLE cloud_envs DROP CONSTRAINT cloud_envs_check;
ALTER TABLE cloud_envs DROP CONSTRAINT cloud_envs_user_id_key;

UPDATE cloud_envs SET name = 'Main' WHERE user_id IS NOT NULL;
-- (what was a person's environment stays the one their chats work in)
INSERT INTO cloud_users (user_id, default_env) SELECT user_id, id FROM cloud_envs WHERE user_id IS NOT NULL;
UPDATE projects p SET env_id = e.id FROM cloud_envs e WHERE e.project_id = p.id AND p.shared_env;
INSERT INTO cloud_env_groups (env_id, group_id)
    SELECT e.id, pg.group_id FROM cloud_envs e JOIN projects p ON p.id = e.project_id JOIN project_groups pg ON pg.project_id = p.id
     WHERE p.shared_env AND p.access = 'groups';
UPDATE cloud_envs e
   SET user_id = p.user_id, name = left(p.name, 60), access = CASE WHEN p.shared_env THEN p.access ELSE 'private' END
  FROM projects p WHERE e.project_id = p.id;

ALTER TABLE cloud_envs DROP COLUMN project_id;
ALTER TABLE cloud_envs ALTER COLUMN user_id SET NOT NULL;
CREATE INDEX cloud_envs_user ON cloud_envs (user_id, created_at);
ALTER TABLE projects DROP COLUMN shared_env;

-- the setting "projects may have an environment of their own" is now "people may share theirs"
UPDATE desktop_features SET config = (config - 'sharedProjects') || jsonb_build_object('sharing', config -> 'sharedProjects')
 WHERE key = 'cloud' AND config ? 'sharedProjects';
