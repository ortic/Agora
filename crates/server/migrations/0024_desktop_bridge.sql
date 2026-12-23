-- Agora Desktop's SSH bridge: a model working elsewhere (a cloud environment) runs commands on
-- hosts only the person's computer reaches, through the app on it (see desktop.rs, "bridge").
ALTER TABLE desktop_features DROP CONSTRAINT desktop_features_key_check;
ALTER TABLE desktop_features ADD CONSTRAINT desktop_features_key_check CHECK (key IN ('desktop', 'code', 'browser', 'cloud', 'models', 'bridge'));
INSERT INTO desktop_features (key) VALUES ('bridge');
