BEGIN;
DO $$ BEGIN
    IF current_database() <> 'nwuicu_test' OR EXISTS(SELECT 1 FROM user_user)
      OR EXISTS (SELECT 1 FROM course_assessment_teacher) THEN RAISE EXCEPTION 'requires a fresh disposable test database'; END IF;
END $$;
INSERT INTO course_assessment_school (id,name) SELECT i,'学院'||i FROM generate_series(1,40) i ON CONFLICT DO NOTHING;
INSERT INTO user_user(id,password,is_superuser,username,first_name,last_name,email,is_staff,is_active,date_joined,nickname,avatar_uuid,college_email_verified,private_reply,private_review,uuid)
VALUES(1,'!',false,'synthetic','','','fixture@example.org',false,true,now(),'同学','c3fd49e2-87ce-4980-9719-ac745774b6d3',false,0,0,gen_random_uuid());
INSERT INTO guestbook_guestbookentry(id,is_deleted,content,anonymous,created_at,like_count,author_id,board,title,is_visible,priority,updated_at)
SELECT i,false,'测试留言'||i,false,now()-i*interval '1 minute',0,1,'guestbook','',true,0,now() FROM generate_series(1,1000) i;
INSERT INTO course_assessment_teacher (id,name,school_id,pinyin,created_time,search_vector)
SELECT i,n,1+i%40,py,now(),setweight(to_tsvector(n),'A')||setweight(to_tsvector(py),'B') FROM
(SELECT i, CASE WHEN i%500=0 THEN '重庆银行' ELSE '西北大学' END||i AS n,
 CASE WHEN i%500=0 THEN 'chongqingyinhang' ELSE 'xibeidaxue' END||i AS py
 FROM generate_series(1,10000) i) names;
COMMIT;
ANALYZE;
