#!/usr/bin/env bash
# Export selected application tables. Use the full backup script before releases.
set -euo pipefail
umask 077

: "${DB_CONTAINER:?Set DB_CONTAINER to the running PostgreSQL container}"
: "${BACKUP_ROOT:?Set BACKUP_ROOT to a private backup directory}"
[[ "$BACKUP_ROOT" == /* && "$(realpath -m -- "$BACKUP_ROOT")" != / ]] || exit 1
db_user=$(docker exec "$DB_CONTAINER" printenv POSTGRES_USER)
db_name=$(docker exec "$DB_CONTAINER" printenv POSTGRES_DB)
test -n "$db_user" && test -n "$db_name" || exit 1

mkdir -p -m 700 -- "$BACKUP_ROOT"
output=$(mktemp "$BACKUP_ROOT/exported_data_user_review_$(date +%Y%m%d_%H%M%S)_XXXXXX")
trap 'rm -f -- "$output"' EXIT
docker exec "$DB_CONTAINER" pg_dump -U "$db_user" -d "$db_name" \
    -t user_user -t course_assessment_review -t course_assessment_course \
    -t course_assessment_course_semester -t course_assessment_course_teachers \
    -t course_assessment_teacher --data-only --no-owner --no-privileges > "$output"
test -s "$output"
mv -- "$output" "$output.sql"
trap - EXIT
printf 'Exported to %s.sql\n' "$output"
