-- Logical imports may predate the upload receipt and object catalog.
CREATE TABLE IF NOT EXISTS common_resourceuploadsubmission(
    upload_request_id integer PRIMARY KEY REFERENCES common_resourceuploadrequest(id) DEFERRABLE INITIALLY DEFERRED,
    uploaded_by_id integer REFERENCES user_user(id) DEFERRABLE INITIALLY DEFERRED,
    client_request_id uuid NOT NULL,
    fingerprint varchar(64) NOT NULL,
    CONSTRAINT unique_resource_upload_submission UNIQUE(uploaded_by_id,client_request_id)
);
ALTER TABLE common_bulletin ADD COLUMN IF NOT EXISTS system_notification_sent boolean NOT NULL DEFAULT true;
ALTER TABLE common_bulletin ALTER COLUMN system_notification_sent DROP DEFAULT;
