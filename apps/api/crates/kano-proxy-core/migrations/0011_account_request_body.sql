-- "Custom request fields" per account (docs/providers.md § Request edits): a JSON object merged
-- into the top level of outgoing generation bodies for custom endpoints and CLI providers, with
-- `{{session_id}}` substitution. Default NULL on every existing row, so the upgrade changes no
-- request. Only `PATCH /api/providers/:provider/accounts/:id` writes it.
ALTER TABLE upstream_accounts ADD COLUMN request_body_json TEXT;
