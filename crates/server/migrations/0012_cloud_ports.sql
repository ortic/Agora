-- More ports of an environment beside its folders' app ports: a database, a cache, another web
-- app. Each gets a port on the server (from the same range as the folders') leading to
-- guest_port in the VM.
CREATE TABLE cloud_ports (
    id          uuid PRIMARY KEY,
    env_id      uuid NOT NULL REFERENCES cloud_envs(id) ON DELETE CASCADE,
    name        text NOT NULL,
    port        integer NOT NULL UNIQUE,
    guest_port  integer NOT NULL CHECK (guest_port BETWEEN 1 AND 65535),
    -- tcp: passed on as it is (databases and the like); http: a web app, HTTPS on the tailnet
    kind        text NOT NULL CHECK (kind IN ('tcp', 'http')),
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (env_id, guest_port)
);
