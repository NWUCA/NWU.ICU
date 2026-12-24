-- Optional additive telemetry. No account, browser, filename, URL or ticket.
CREATE TABLE IF NOT EXISTS nwu_download_metrics (
    id uuid PRIMARY KEY,
    started_at timestamptz NOT NULL DEFAULT now(),
    client_ip inet,
    resource_key bytea NOT NULL CHECK (octet_length(resource_key) = 32),
    size bigint NOT NULL CHECK (size >= 0),
    initial text NOT NULL CHECK (initial IN ('r2','relay','native','preview','handoff')),
    reason text CHECK (reason IN ('slow','stall','connect_error','interrupted')),
    trigger_at bigint,
    trigger_ms bigint,
    range_start bigint,
    resume_at bigint,
    direct_bytes bigint,
    direct_ms bigint,
    relay_bytes bigint,
    relay_ms bigint,
    status text CHECK (status IN ('complete','failed','cancelled')),
    server_start bigint,
    server_bytes bigint NOT NULL DEFAULT 0,
    server_requests integer NOT NULL DEFAULT 0,
    server_incomplete integer NOT NULL DEFAULT 0,
    server_ms bigint NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS nwu_download_metrics_recent ON nwu_download_metrics(started_at);
CREATE INDEX IF NOT EXISTS nwu_download_metrics_file ON nwu_download_metrics(resource_key,started_at);
