-- A suspended account must remain distinct from one awaiting email activation.
ALTER TABLE user_user ADD COLUMN IF NOT EXISTS suspended boolean NOT NULL DEFAULT false;

-- Only digests of session IDs, email action tokens and CAPTCHA grants persist.
CREATE TABLE IF NOT EXISTS nwu_sessions (
    digest text PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES user_user(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    elevated_until timestamptz,
    credential_id bigint REFERENCES management_panel_adminpasskeycredential(id) ON DELETE SET NULL,
    revision bigint
);
CREATE INDEX IF NOT EXISTS nwu_sessions_user ON nwu_sessions(user_id);
CREATE INDEX IF NOT EXISTS nwu_sessions_expiry ON nwu_sessions(expires_at);

CREATE TABLE IF NOT EXISTS nwu_actions (
    user_id bigint NOT NULL REFERENCES user_user(id) ON DELETE CASCADE,
    purpose text NOT NULL,
    digest text NOT NULL UNIQUE,
    email text NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY(user_id,purpose)
);
CREATE TABLE IF NOT EXISTS nwu_captcha (
    id text PRIMARY KEY,
    answer text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS nwu_proofs (
    digest text PRIMARY KEY,
    actor text NOT NULL,
    scope text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS nwu_limit (
    id text PRIMARY KEY,
    hits timestamptz[] NOT NULL DEFAULT '{}',
    expires_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS nwu_login_state (
    id text PRIMARY KEY,
    failures integer NOT NULL DEFAULT 0,
    grants integer NOT NULL DEFAULT 0,
    grant_until timestamptz,
    blocked_until timestamptz,
    level integer NOT NULL DEFAULT 0,
    expires_at timestamptz NOT NULL
);
-- Store the latest N admitted requests, newest first. The Nth hit determines
-- when the next slot becomes available. Concurrent updates lock only one key.
CREATE OR REPLACE FUNCTION nwu_admit(bucket text, quota integer, seconds integer)
RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
    stamp timestamptz := clock_timestamp();
    duration interval := make_interval(secs => seconds);
    wait_seconds integer;
BEGIN
    INSERT INTO nwu_limit AS l (id,hits,expires_at)
    VALUES (bucket,ARRAY[stamp],stamp+duration)
    ON CONFLICT (id) DO UPDATE
    SET hits = stamp || l.hits[1:quota-1], expires_at = stamp+duration
    WHERE l.hits[quota] IS NULL OR l.hits[quota] <= stamp-duration;
    IF FOUND THEN RETURN 0; END IF;
    SELECT ceil(extract(epoch FROM (hits[quota]+duration-stamp)))::integer
    INTO wait_seconds FROM nwu_limit WHERE id=bucket;
    RETURN greatest(1,wait_seconds);
END $$;
CREATE TABLE IF NOT EXISTS nwu_permissions (
    user_id bigint NOT NULL REFERENCES user_user(id) ON DELETE CASCADE,
    permission text NOT NULL,
    PRIMARY KEY(user_id,permission)
);
CREATE TABLE IF NOT EXISTS nwu_ceremonies (
    session_digest text PRIMARY KEY REFERENCES nwu_sessions(digest) ON DELETE CASCADE,
    kind text NOT NULL,
    session_data jsonb NOT NULL,
    enrollment_id bigint,
    name text NOT NULL,
    expires_at timestamptz NOT NULL
);
ALTER TABLE management_panel_adminpasskeycredential ADD COLUMN IF NOT EXISTS backup_eligible boolean;
