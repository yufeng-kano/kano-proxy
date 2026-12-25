-- What `kano-proxy agent launch claude-code` does without flags (docs/cli.md § Launch settings).
-- Every group carries them; only the `claude-code` group's are read.
ALTER TABLE model_groups ADD COLUMN launch_chrome BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE model_groups ADD COLUMN launch_remote_control BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE model_groups ADD COLUMN launch_separate_model BOOLEAN NOT NULL DEFAULT FALSE;
