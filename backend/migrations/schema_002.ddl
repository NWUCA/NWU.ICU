CREATE INDEX IF NOT EXISTS nwu_user_email_ci ON user_user (lower(email), id);
CREATE INDEX IF NOT EXISTS nwu_uploaded_hash ON common_uploadedfile (file_hash) WHERE file_hash IS NOT NULL;
CREATE INDEX IF NOT EXISTS nwu_uploaded_file ON common_uploadedfile (file);
CREATE TABLE IF NOT EXISTS nwu_schedule(name text PRIMARY KEY,slot bigint NOT NULL);
