-- Retain the outcome of each accepted edit, even after later revisions.
CREATE TABLE public.nwu_upload_edit_receipts (
    user_id integer NOT NULL REFERENCES public.user_user(id) ON DELETE CASCADE,
    edit_request_id uuid NOT NULL,
    upload_request_id integer NOT NULL REFERENCES public.common_resourceuploadrequest(id) ON DELETE CASCADE,
    revision integer NOT NULL,
    fingerprint text NOT NULL,
    PRIMARY KEY (user_id, edit_request_id)
);
CREATE INDEX nwu_upload_edit_request ON public.nwu_upload_edit_receipts(upload_request_id);
