-- `opencode-go` becomes a builtin provider id (docs/providers.md § OpenCode Go), and a builtin id
-- wins over a stored slug. A custom endpoint or CLI provider already called that is renamed to
-- `opencode-go-custom`, or `-custom-2`, `-custom-3`, … when its user has that name too, with
-- everything keyed by the slug: account rows, pool settings, group targets and log rows
-- (docs/database.md § custom_providers, "Slug reservation vs. existing rows"). Left under the old
-- name, a log row would read as the builtin's, and spend limits would stop counting it.
DO $$
DECLARE
  owner_id TEXT;
  new_slug TEXT;
  n INTEGER;
BEGIN
  FOR owner_id IN
    SELECT user_id FROM custom_providers WHERE slug = 'opencode-go'
    UNION
    SELECT user_id FROM cli_providers WHERE slug = 'opencode-go'
  LOOP
    new_slug := 'opencode-go-custom';
    n := 1;
    WHILE EXISTS (SELECT 1 FROM custom_providers WHERE user_id = owner_id AND slug = new_slug)
       OR EXISTS (SELECT 1 FROM cli_providers WHERE user_id = owner_id AND slug = new_slug)
    LOOP
      n := n + 1;
      new_slug := 'opencode-go-custom-' || n;
    END LOOP;

    UPDATE custom_providers SET slug = new_slug WHERE user_id = owner_id AND slug = 'opencode-go';
    UPDATE cli_providers SET slug = new_slug WHERE user_id = owner_id AND slug = 'opencode-go';
    UPDATE upstream_accounts SET provider = new_slug WHERE user_id = owner_id AND provider = 'opencode-go';
    DELETE FROM provider_settings WHERE user_id = owner_id AND provider = new_slug;
    UPDATE provider_settings SET provider = new_slug WHERE user_id = owner_id AND provider = 'opencode-go';
    -- A target is stored as "<provider>/<model>" inside a JSON string, so the opening quote
    -- anchors the match to the start of an id.
    UPDATE model_group_models
    SET targets_json = replace(targets_json, '"opencode-go/', '"' || new_slug || '/')
    WHERE user_id = owner_id AND strpos(targets_json, '"opencode-go/') > 0;
    -- By account as well, for the requests of teammates the row is shared with.
    UPDATE request_logs
    SET provider = new_slug, model = regexp_replace(model, '^opencode-go/', new_slug || '/')
    WHERE provider = 'opencode-go'
      AND (user_id = owner_id
        OR account_id IN (SELECT id FROM upstream_accounts WHERE user_id = owner_id AND provider = new_slug));
  END LOOP;

  -- What still has the old name is on users without a row of that name: a teammate's group that
  -- targets a shared one, and the logs of a deleted one.
  UPDATE model_group_models
  SET targets_json = replace(targets_json, '"opencode-go/', '"opencode-go-custom/')
  WHERE strpos(targets_json, '"opencode-go/') > 0;
  UPDATE request_logs
  SET provider = 'opencode-go-custom', model = regexp_replace(model, '^opencode-go/', 'opencode-go-custom/')
  WHERE provider = 'opencode-go';
END $$;
