-- Models that answer through Claude Code read images and PDFs (they reach `claude -p` as
-- content blocks), so attachments are allowed for them.
UPDATE models SET capabilities = capabilities || '{"vision": true}'::jsonb
WHERE provider_id IN (SELECT id FROM providers WHERE kind = 'claude_code');
