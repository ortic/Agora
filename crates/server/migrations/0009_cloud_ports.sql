-- every folder of a cloud environment (a project's, or the one of chats without a project) gets
-- a port on the server that leads into the environment: an app or a Docker container listening
-- on guest_port there is reachable at that port of Agora's address
ALTER TABLE cloud_folders ADD COLUMN port integer UNIQUE;
ALTER TABLE cloud_folders ADD COLUMN guest_port integer NOT NULL DEFAULT 443 CHECK (guest_port BETWEEN 1 AND 65535);
