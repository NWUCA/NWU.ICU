-- A revision cannot be reused. A missing link means the reader must rescan.
CREATE TABLE public.nwu_resource_index_change (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    previous uuid NOT NULL UNIQUE,
    revision uuid NOT NULL,
    path text NOT NULL,
    destination text
);
INSERT INTO public.resource_index_revision DEFAULT VALUES ON CONFLICT DO NOTHING;
-- Guard reads which span a path-based permission change during a folder rename.
ALTER TABLE public.resource_index_revision ADD COLUMN directory_revision uuid NOT NULL DEFAULT gen_random_uuid();
