-- Additive to the imported business schema. No duplicate message bodies.
CREATE TABLE public.nwu_submission_receipts (
    user_id integer NOT NULL REFERENCES public.user_user(id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('message', 'reply')),
    submission_id uuid NOT NULL,
    target_id integer NOT NULL,
    parent_id integer NOT NULL,
    content_hash bytea NOT NULL,
    result jsonb NOT NULL,
    PRIMARY KEY (user_id, kind, submission_id)
);
