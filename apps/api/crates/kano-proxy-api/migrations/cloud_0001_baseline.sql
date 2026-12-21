-- Baseline of the second migration history (docs/database.md § Migrations): the shape these
-- tables had when the history moved to PostgreSQL, expressed once.
-- Cloud timestamps are epoch milliseconds (BIGINT); flags are 0/1 integers; ids TEXT.
-- Foreign keys reference the core baseline (users, upstream_accounts), applied first.

CREATE TABLE cloud_subscriptions (
  user_id TEXT PRIMARY KEY REFERENCES users(id),
  customer_id TEXT UNIQUE,
  subscription_id TEXT UNIQUE,
  status TEXT NOT NULL,
  period_start BIGINT NOT NULL,
  period_end BIGINT NOT NULL,
  request_limit BIGINT NOT NULL CHECK (request_limit >= 0),
  cancel_at_period_end INTEGER NOT NULL DEFAULT 0 CHECK (cancel_at_period_end IN (0, 1)),
  updated_at BIGINT NOT NULL,
  provider_updated_at BIGINT NOT NULL DEFAULT 0,
  price_id TEXT,
  CHECK (period_end > period_start)
);

CREATE TABLE cloud_requests (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id),
  subscription_id TEXT,
  period_start BIGINT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('reserved', 'consumed', 'released')),
  created_at BIGINT NOT NULL,
  settled_at BIGINT
);
CREATE INDEX cloud_requests_allowance ON cloud_requests(user_id, subscription_id, period_start, state);

CREATE TABLE cloud_checkouts (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL UNIQUE REFERENCES users(id),
  price_id TEXT NOT NULL,
  transaction_id TEXT UNIQUE,
  created_at BIGINT NOT NULL,
  completed_at BIGINT
);

CREATE TABLE cloud_payment_events (
  id TEXT PRIMARY KEY,
  event_type TEXT NOT NULL,
  processed_at BIGINT NOT NULL
);

CREATE TABLE cloud_teams (
  id TEXT PRIMARY KEY,
  owner_user_id TEXT NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  created_at BIGINT NOT NULL
);

CREATE TABLE cloud_team_members (
  team_id TEXT NOT NULL REFERENCES cloud_teams(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
  role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
  joined_at BIGINT NOT NULL
);
CREATE INDEX cloud_team_members_team ON cloud_team_members(team_id);

CREATE TABLE cloud_team_invites (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES cloud_teams(id) ON DELETE CASCADE,
  email TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  accepted_by TEXT REFERENCES users(id) ON DELETE SET NULL,
  UNIQUE (team_id, email)
);
CREATE INDEX cloud_team_invites_team ON cloud_team_invites(team_id);

CREATE TABLE cloud_team_shares (
  team_id TEXT NOT NULL REFERENCES cloud_teams(id) ON DELETE CASCADE,
  account_id TEXT NOT NULL UNIQUE REFERENCES upstream_accounts(id) ON DELETE CASCADE,
  created_at BIGINT NOT NULL
);
CREATE INDEX cloud_team_shares_team ON cloud_team_shares(team_id, created_at);

CREATE TABLE cloud_team_limits (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES cloud_teams(id) ON DELETE CASCADE,
  member_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  scope TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('requests', 'usd')),
  interval TEXT NOT NULL CHECK (interval IN ('daily', 'weekly', 'monthly', 'total')),
  ceiling DOUBLE PRECISION NOT NULL CHECK (ceiling >= 0),
  reset_anchor BIGINT,
  utc_offset_minutes INTEGER NOT NULL DEFAULT 0,
  period_start BIGINT,
  reset_at BIGINT,
  reset_generation INTEGER NOT NULL DEFAULT 0,
  revision INTEGER NOT NULL DEFAULT 0,
  UNIQUE (team_id, member_user_id, scope, kind)
);

CREATE TABLE cloud_team_pool_order (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  account_id TEXT NOT NULL REFERENCES upstream_accounts(id) ON DELETE CASCADE,
  priority INTEGER NOT NULL,
  PRIMARY KEY (user_id, account_id)
);

CREATE TABLE cloud_team_requests (
  id TEXT PRIMARY KEY,
  limit_id TEXT NOT NULL REFERENCES cloud_team_limits(id) ON DELETE CASCADE,
  member_user_id TEXT NOT NULL,
  window_start BIGINT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('reserved', 'consumed', 'released')),
  created_at BIGINT NOT NULL,
  settled_at BIGINT,
  reset_generation INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX cloud_team_requests_window ON cloud_team_requests(limit_id, window_start, state);
CREATE INDEX cloud_team_requests_created ON cloud_team_requests(created_at);
CREATE INDEX cloud_team_requests_started_idx ON cloud_team_requests(limit_id, reset_generation, created_at, state);

CREATE TABLE cloud_team_limit_write_guards (
  id TEXT PRIMARY KEY,
  valid INTEGER NOT NULL CHECK (valid = 1)
);
