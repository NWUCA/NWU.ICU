-- Independent from the frozen v1 marker checked by older releases. For a
-- pre-existing extension recorded_at is the time we verified and adopted it.
CREATE TABLE public.nwu_rust_migrations (
    version integer PRIMARY KEY CHECK (version > 1),
    name text NOT NULL UNIQUE,
    digest text NOT NULL CHECK (length(digest) = 64),
    recorded_at timestamptz NOT NULL DEFAULT now()
);
