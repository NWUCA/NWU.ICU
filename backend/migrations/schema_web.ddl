CREATE INDEX IF NOT EXISTS guestbook_children ON guestbook_guestbookentry (parent_id, created_at, id);
CREATE INDEX IF NOT EXISTS review_feed ON course_assessment_review (modify_time DESC) WHERE NOT is_deleted;
CREATE INDEX IF NOT EXISTS review_threads ON course_assessment_reviewreply (review_id, id);
CREATE INDEX IF NOT EXISTS unread_notices ON common_notification (recipient_id, kind) WHERE read_at IS NULL;

-- pg_trgm ships with PostgreSQL. No custom parser or external service.
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;

CREATE INDEX IF NOT EXISTS teacher_substrings ON course_assessment_teacher
    USING gin (upper(name) gin_trgm_ops, upper(pinyin) gin_trgm_ops);

CREATE INDEX IF NOT EXISTS course_substrings ON course_assessment_course
    USING gin (upper(name) gin_trgm_ops, upper(pinyin) gin_trgm_ops);
CREATE INDEX IF NOT EXISTS course_text ON course_assessment_course USING gin (search_vector);

CREATE INDEX IF NOT EXISTS review_substrings ON course_assessment_review
    USING gin (upper(content) gin_trgm_ops, upper(pinyin) gin_trgm_ops) WHERE NOT is_deleted;
CREATE INDEX IF NOT EXISTS review_text ON course_assessment_review USING gin (search_vector) WHERE NOT is_deleted;
