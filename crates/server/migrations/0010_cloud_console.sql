-- the password of the `agora` user in a cloud environment, for its terminal (the serial
-- console in the web app); encrypted (crypto.rs), made when it is first asked for
ALTER TABLE cloud_envs ADD COLUMN console_password_enc bytea;
