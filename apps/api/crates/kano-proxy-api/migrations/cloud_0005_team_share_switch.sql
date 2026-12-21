-- The sharing switch (docs/teams.md § Scope, § Data): a share is off while it has the one open
-- period (on_at IS NULL). Closed periods stay so the sharer's private use while it was off stays
-- out of the team's usage reads and USD sums. The cascade drops them with the share.

CREATE TABLE cloud_team_share_off_periods (
  account_id TEXT NOT NULL REFERENCES cloud_team_shares(account_id) ON DELETE CASCADE,
  off_at BIGINT NOT NULL,
  on_at BIGINT CHECK (on_at IS NULL OR on_at >= off_at)
);
CREATE UNIQUE INDEX cloud_team_share_off_periods_open ON cloud_team_share_off_periods(account_id) WHERE on_at IS NULL;
CREATE INDEX cloud_team_share_off_periods_account ON cloud_team_share_off_periods(account_id, off_at);
