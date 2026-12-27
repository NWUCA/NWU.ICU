-- The browser retains the event UUID until acknowledged. Replaying a batch
-- (including from a second tab) cannot inflate the dashboard counts.
CREATE TABLE public.nwu_frontend_events (
    id uuid PRIMARY KEY,
    occurred_at timestamptz NOT NULL,
    release text NOT NULL,
    page text NOT NULL,
    browser text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('error', 'load', 'route', 'directory')),
    error_type text,
    chunk text,
    line integer,
    col integer,
    ms integer CHECK (ms BETWEEN 0 AND 600000),
    CHECK (CASE WHEN kind = 'error'
        THEN error_type IS NOT NULL AND chunk IS NOT NULL AND line IS NOT NULL AND col IS NOT NULL AND ms IS NULL
        ELSE error_type IS NULL AND chunk IS NULL AND line IS NULL AND col IS NULL AND ms IS NOT NULL END)
);
CREATE INDEX nwu_frontend_events_recent ON public.nwu_frontend_events (occurred_at);
