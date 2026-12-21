-- Unlimited limit rows (docs/teams.md § Limits): a grant with no ceiling. The row keeps the
-- NOT NULL columns it never reads as `interval = 'total'`, `ceiling = 0`.
ALTER TABLE cloud_team_limits DROP CONSTRAINT cloud_team_limits_kind_check;
ALTER TABLE cloud_team_limits ADD CONSTRAINT cloud_team_limits_kind_check CHECK (kind IN ('requests', 'usd', 'unlimited'));
