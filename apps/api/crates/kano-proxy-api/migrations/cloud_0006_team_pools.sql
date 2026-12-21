-- Per-sharer pools (docs/teams.md § Scope, § Limits "Access", § Data `cloud_0006_team_pools.sql`).
-- Every share starts Restricted, so nobody gains access. A limit row now belongs to the pool its
-- scope names, and only that pool's sharer writes it:
--   * the team owner's own member rows go: no row governs a sharer's own accounts any more, and
--     the team owner no longer needs a row of their own;
--   * `team` and `provider:<id>` rows, which only the team owner could write, become the team
--     owner's `pool:<owner>` and `pool:<owner>/<id>` rows, ids, revisions and ledgers kept;
--   * `account:`/`model:` rows and `share:` caps stay as they are; an account row now belongs to
--     the pool of the account's sharer.

ALTER TABLE cloud_team_shares
  ADD COLUMN access TEXT NOT NULL DEFAULT 'restricted' CHECK (access IN ('restricted', 'public'));

DELETE FROM cloud_team_limits l
USING cloud_teams t
WHERE l.team_id = t.id AND l.member_user_id = t.owner_user_id AND l.scope NOT LIKE 'share:%';

UPDATE cloud_team_limits l
SET scope = 'pool:' || t.owner_user_id
FROM cloud_teams t
WHERE l.team_id = t.id AND l.scope = 'team';

UPDATE cloud_team_limits l
SET scope = 'pool:' || t.owner_user_id || '/' || substr(l.scope, length('provider:') + 1)
FROM cloud_teams t
WHERE l.team_id = t.id AND l.scope LIKE 'provider:%';
