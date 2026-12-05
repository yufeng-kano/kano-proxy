-- Only a key minted for one `agent launch` session may call the claude.ai connector routes, and
-- every launch key's connector calls are counted per connector (docs/mcp-connectors.md).
ALTER TABLE api_keys ADD COLUMN launch INTEGER NOT NULL DEFAULT 0;

-- CLI 2.6–2.7 launches minted their keys before the flag existed; every one was named
-- `<agent>-launch@<device>`, so a running 2.7 session keeps its connectors across the upgrade.
UPDATE api_keys SET launch = 1 WHERE device_id IS NOT NULL AND name LIKE '%-launch@%';

-- The key, device and account ids are plain text, not foreign keys: a launch key is deleted when
-- its session ends and a revoked device deletes its keys, and this record must outlive both.
CREATE TABLE mcp_connector_use (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  api_key_id TEXT NOT NULL,
  api_key_name TEXT NOT NULL,
  device_id TEXT,
  device_name TEXT,
  account_id TEXT NOT NULL,
  account_label TEXT,
  server_id TEXT NOT NULL,
  server_name TEXT,
  calls INTEGER NOT NULL DEFAULT 0,
  failures INTEGER NOT NULL DEFAULT 0,
  first_used_at TEXT NOT NULL,
  last_used_at TEXT NOT NULL,
  UNIQUE (api_key_id, server_id)
);
CREATE INDEX mcp_connector_use_user_last_idx ON mcp_connector_use (user_id, last_used_at);
