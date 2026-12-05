-- A model group may name one of its owner's Claude Code accounts as its MCP account: the
-- account whose claude.ai connectors the group's `/g/<slug>/mcp` routes list and relay
-- (docs/mcp-connectors.md). Removing the account turns the connectors off.
ALTER TABLE model_groups ADD COLUMN mcp_account_id TEXT REFERENCES upstream_accounts(id) ON DELETE SET NULL;
