-- A single review can change the shared prior and hence normalized_rating
-- across many courses. No query filters or sorts by this display value.
-- Retire only the stock index and leave room for same-page (HOT) updates
-- so these changes need not reinsert unchanged keys into every GIN index.
DO $$
BEGIN
    IF pg_get_indexdef(to_regclass('public.course_assessment_course_normalized_rating_467f65e7'))
       = 'CREATE INDEX course_assessment_course_normalized_rating_467f65e7 ON public.course_assessment_course USING btree (normalized_rating)' THEN
        DROP INDEX public.course_assessment_course_normalized_rating_467f65e7;
    END IF;
    ALTER TABLE public.course_assessment_course SET (fillfactor = 60);
END
$$;

-- A wildcard on either side of one or two Han characters leaves pg_trgm
-- without a complete trigram. Store exact fragments only for bounded course
-- names (varchar(30)), never for unbounded review bodies.
CREATE FUNCTION public.nwu_course_parts(text) RETURNS text[]
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
    RETURN ARRAY(
        SELECT substr(word, pos, len)
        FROM (SELECT translate($1, '（） 　', '()') AS word) normalized,
             generate_series(1, length(word)) pos, generate_series(1, 2) len
        WHERE pos + len <= length(word) + 1
    );

CREATE INDEX nwu_course_short ON public.course_assessment_course
    USING gin (public.nwu_course_parts(name));
CREATE INDEX nwu_course_normalized ON public.course_assessment_course
    USING gin (upper(translate(name, '（） 　', '()')) gin_trgm_ops);
CREATE INDEX nwu_course_code ON public.course_assessment_course (upper(course_code));

-- Many offerings tie on the first key. Include both tie breakers to let
-- PostgreSQL stop after the requested page even for a catalogue with no votes.
CREATE INDEX nwu_course_rating ON public.course_assessment_course (average_rating DESC, like_count, id);
CREATE INDEX nwu_course_popular ON public.course_assessment_course (review_count DESC, like_count, id);

ANALYZE public.course_assessment_course;
