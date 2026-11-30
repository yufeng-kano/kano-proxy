-- Per-endpoint `count_tokens_mode` for OpenAI-format custom providers (docs/providers.md § Custom
-- endpoints): `estimate` (in-process o200k_base + image/document estimates, default), `url`
-- (forward to `count_tokens_url`), or `off` (return sentinel 0). Backfills rows that already carry
-- a `count_tokens_url` to `'url'` so existing URL-backed endpoints keep forwarding unchanged.
ALTER TABLE custom_providers ADD COLUMN count_tokens_mode TEXT NOT NULL DEFAULT 'estimate';
UPDATE custom_providers SET count_tokens_mode = 'url' WHERE count_tokens_url IS NOT NULL;
