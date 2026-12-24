#!/usr/bin/env bash
# Offline restore into disposable RAM-backed PostgreSQL. No service ports.
set -euo pipefail
cd "$(dirname "$0")/.."
dump=$(realpath "$1")
digest="$2"
[[ "$digest" =~ ^[a-fA-F0-9]{64}$ ]]
[[ "$(sha256sum <"$dump" | cut -d' ' -f1)" == "${digest,,}" ]] || { echo 'archive checksum mismatch' >&2; exit 1; }
project=nwuicu-test-$(cat /proc/sys/kernel/random/uuid)
unset DB_HOST DB_USER DB_NAME DB_PASSWORD DB_PORT COMPOSE_PROJECT_NAME COMPOSE_FILE COMPOSE_ENV_FILES POSTGRES_IMAGE
export ENV_FILE=.env.test
tmp=$(mktemp -d)
cat >"$tmp/offline.yaml" <<'YAML'
services:
  db:
    image: postgres:17
    environment:
      PGDATA: /ram/pg
    volumes: !override
      - type: tmpfs
        target: /ram
        tmpfs:
          size: 2147483648
    ports: !reset []
    command: ["postgres","-c","log_min_error_statement=panic","-c","log_error_verbosity=terse"]
  test:
    image: ${RUST_IMAGE:-nwuicu-rust:local}
    pull_policy: never
networks:
  app-network:
    internal: true
YAML
dc(){ docker compose --env-file .env.test -p "$project" -f docker-compose.yaml -f docker-compose.test.yaml -f "$tmp/offline.yaml" "$@"; }
dev(){ docker ps -a --filter label=com.docker.compose.project=nwuicu --format '{{.ID}} {{.Names}} {{.State}}' | sort; }
before=$(dev)
printf 'Development before %s\nProject %s\n' "$before" "$project"
finish(){
    dc stop db
    after=$(dev)
    printf 'Development after %s\n' "$after"
    [[ "$after" == "$before" ]]
}
trap finish EXIT
dc up --no-build --wait -d db
# Exercise first install on a separate database, before reading any legacy data.
dc exec -T db createdb -U nwuicu_test nwuicu_clean_install
fresh(){ dc run --no-deps --pull never --rm -e DB_NAME=nwuicu_clean_install -T test /nwuicu "$@"; }
fresh site-config >/dev/null
fresh migrate --plan | grep -F 'initialize database'
fresh init
fresh migrate --check
fresh check
pg(){ dc exec -T db psql -X -qAt -v ON_ERROR_STOP=1 -U nwuicu_test -d nwuicu_test "$@"; }
dc exec -T db bash -eu -c '
  pg_restore --list > /ram/catalog
  sed -E "/ (EXTENSION - zhparser|COMMENT - EXTENSION zhparser|TEXT SEARCH CONFIGURATION public chinese_zh)( |$)/d" /ram/catalog > /ram/restore
  diff /ram/catalog /ram/restore | grep "^< " || true
' < "$dump"
dc exec -T db pg_restore -U nwuicu_test -d nwuicu_test --exit-on-error --single-transaction --no-owner --no-acl --use-list=/ram/restore < "$dump"
# Only metadata and checksums ever leave PostgreSQL. Save the original projection
# before adding columns. A repeated row contributes its digest once per copy.
pg <<'SQL'
SELECT 'source '||app||' '||max(name) FROM django_migrations GROUP BY app ORDER BY app;
SQL
pg >"$tmp/check.ddl" <<'SQL'
SELECT format('SELECT %L, count(*), encode(sha256(convert_to(coalesce(string_agg(h,''''
ORDER BY h),''''),''UTF8'')),''hex'') FROM (SELECT encode(sha256(convert_to(row_to_json(t)::text,''UTF8'')),''hex'') h FROM (SELECT %s FROM public.%I) t) rows;',
 table_name,string_agg(quote_ident(column_name),',' ORDER BY ordinal_position),table_name)
FROM information_schema.columns WHERE table_schema='public'
AND table_name IN (SELECT tablename FROM pg_tables WHERE schemaname='public')
GROUP BY table_name ORDER BY table_name;
SQL
pg <"$tmp/check.ddl" >"$tmp/before"
pg >"$tmp/sequences.ddl" <<'SQL'
SELECT format('SELECT %L,last_value,is_called FROM public.%I;',sequencename,sequencename)
FROM pg_sequences WHERE schemaname='public' ORDER BY sequencename;
SQL
pg <"$tmp/sequences.ddl" >"$tmp/previous-sequences"
dc run --no-deps --pull never --rm -T test /nwuicu site-config >/dev/null
for option in --plan '' --check ''; do
    dc run --no-deps --pull never --rm -T test /nwuicu migrate $option
done
dc run --no-deps --pull never --rm -T test /nwuicu check
pg <"$tmp/sequences.ddl" >"$tmp/new-sequences"
diff -u "$tmp/previous-sequences" "$tmp/new-sequences"
echo "$(wc -l <"$tmp/new-sequences") original sequences matched"
pg <<'SQL'
SELECT CASE WHEN password LIKE 'pbkdf2_sha256$%' THEN 'pbkdf2'
            WHEN password LIKE '$argon2id$v=19$m=19456,t=2,p=1$%' THEN 'argon2id'
            WHEN password LIKE 'argon2$%' OR password LIKE '$argon2%' THEN 'other_argon2'
            WHEN password = '' THEN 'blank'
            WHEN password LIKE 'bcrypt%$%' THEN 'bcrypt'
            WHEN password LIKE 'scrypt$%' THEN 'scrypt'
            WHEN password LIKE 'pbkdf2_sha1$%' THEN 'pbkdf2_sha1'
            WHEN password LIKE 'md5$%' THEN 'md5'
            WHEN password LIKE 'sha1$%' THEN 'sha1'
            WHEN password LIKE '!%' THEN 'disabled'
            ELSE 'unknown' END AS algorithm, count(*), count(*) FILTER (WHERE is_active) AS active FROM user_user GROUP BY 1;
SELECT 'blank account recovery',count(*) FILTER (WHERE is_staff),
    count(*) FILTER (WHERE is_superuser),
    count(*) FILTER (WHERE btrim(email) = ''),
    count(*) FILTER (WHERE btrim(email) <> '' AND EXISTS (
      SELECT FROM user_user earlier WHERE earlier.is_active AND lower(earlier.email)=lower(u.email)
      AND earlier.id < u.id
    ))
FROM user_user u WHERE u.is_active AND u.password='';
SELECT 'mapped grants',count(*) FROM nwu_permissions;
DO $$
BEGIN
    IF EXISTS (
        SELECT user_id, t.app_label||'.'||p.codename AS permission FROM (
          SELECT user_id,permission_id FROM user_user_user_permissions
          UNION SELECT user_id,permission_id FROM user_user_groups JOIN auth_group_permissions USING(group_id)
        ) g JOIN auth_permission p ON p.id=g.permission_id JOIN django_content_type t ON t.id=p.content_type_id
        WHERE t.app_label||'.'||p.codename IN ('guestbook.moderate_reports','guestbook.publish_announcements',
          'common.review_resource_uploads','common.manage_resource_files','management_panel.change_telegramnotificationsettings')
        EXCEPT SELECT user_id,permission FROM nwu_permissions
    ) THEN RAISE EXCEPTION 'missing permission mapping'; END IF;
END $$;
SQL
pg <"$tmp/check.ddl" >"$tmp/after"
diff -u "$tmp/before" "$tmp/after"
awk -F'|' '{n+=$2; if ($1 ~ /^(user_user|course_assessment_review|common_uploadedfile|guestbook_guestbookentry|course_assessment_course)$/)print $1,$2} END {print NR,"tables",n,"original rows matched"}' "$tmp/after"
pg -c "SELECT 'missing: '||table_name||'.'||column_name FROM (VALUES
$(awk '/^CREATE TABLE public\./{split($3,a,"."); t=a[2];next} /^\);/{t=""} t && /^    / && $1!="CONSTRAINT"{gsub(/"/,"",$1);printf "%s(\x27%s\x27,\x27%s\x27)",sep,t,$1;sep=","}' migrations/schema.ddl)
) AS expected(table_name,column_name) LEFT JOIN information_schema.columns c USING(table_name,column_name) WHERE c.table_schema IS NULL" >"$tmp/missing"
cat "$tmp/missing"
test ! -s "$tmp/missing"

# Derived search data may intentionally change. Compare the remaining columns
# independently, then repeat the backfill and check determinism of all columns.
pg >"$tmp/source.ddl" <<'SQL'
SELECT format('SELECT %L, count(*), encode(sha256(convert_to(coalesce(string_agg(h,''''
ORDER BY h),''''),''UTF8'')),''hex'') FROM (SELECT encode(sha256(convert_to((to_jsonb(t)
- ''pinyin'' - ''search_vector'')::text,''UTF8'')),''hex'') h FROM public.%I t) rows;',t,t)
FROM unnest(ARRAY['course_assessment_teacher','course_assessment_course','course_assessment_review']) t
ORDER BY t;
SQL
pg <"$tmp/source.ddl" >"$tmp/source"
for round in 1 2; do
    dc run --no-deps --pull never --rm -T test /nwuicu reindex
    pg <"$tmp/source.ddl" >"$tmp/current"
    diff -u "$tmp/source" "$tmp/current"
    pg <"$tmp/check.ddl" >"$tmp/round-$round"
done
diff -u "$tmp/round-1" "$tmp/round-2"
pg -c 'ANALYZE'
echo 'Search rebuilt twice, source data retained and output stable'
