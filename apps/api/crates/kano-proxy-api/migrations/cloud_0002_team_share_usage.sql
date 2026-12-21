-- Full share (docs/teams.md § Scope): the owner may let members see a shared account's
-- upstream usage windows (5h / weekly). Off for every existing share.
ALTER TABLE cloud_team_shares ADD COLUMN show_usage BOOLEAN NOT NULL DEFAULT FALSE;
