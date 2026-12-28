-- Only new error events have context. Existing events and timings stay NULL.
ALTER TABLE public.nwu_frontend_events ADD COLUMN error_context jsonb;
