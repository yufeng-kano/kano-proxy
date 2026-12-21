-- App connect (docs/app-connect.md § Storage): single-use authorization codes, stored as their
-- SHA-256 only, and the one key each user holds per first-party app. Deleting the key on the
-- Access page cascades its mapping row; deleting the user takes both.

CREATE TABLE cloud_connect_codes (
  code_hash TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  client_id TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  code_challenge TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  used_at BIGINT
);
CREATE INDEX cloud_connect_codes_expires ON cloud_connect_codes(expires_at);
CREATE INDEX cloud_connect_codes_user ON cloud_connect_codes(user_id);

CREATE TABLE cloud_connect_keys (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  client_id TEXT NOT NULL,
  api_key_id TEXT NOT NULL UNIQUE REFERENCES api_keys(id) ON DELETE CASCADE,
  created_at BIGINT NOT NULL,
  PRIMARY KEY (user_id, client_id)
);
