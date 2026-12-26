#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Preserve the development project's Compose files, name and env settings.
dev_state() (
    # A clean checkout has no private .env. Supply defaults only for this read-only query.
    if [[ ! -e .env && -z ${ENV_FILE:-} && -z ${COMPOSE_ENV_FILES:-} ]]; then
        export ENV_FILE=.env.test COMPOSE_ENV_FILES=.env.test
    fi
    if [[ -z ${RESOURCE_STORAGE_HOST_PATH:-} && -z ${COMPOSE_ENV_FILES:-} ]] &&
        ! grep -Eq '^[[:space:]]*(export[[:space:]]+)?RESOURCE_STORAGE_HOST_PATH[[:space:]]*=[[:space:]]*[^[:space:]#]' .env 2>/dev/null; then
        export RESOURCE_STORAGE_HOST_PATH="$PWD/resource-storage"
    fi
    docker compose ps --all --format '{{.Name}} {{.ID}} {{.State}} {{.Health}}' | LC_ALL=C sort
)

test_dc() (
    # Shell variables take precedence over --env-file during interpolation.
    unset POSTGRES_IMAGE DB_NAME DB_USER DB_PASSWORD DB_HOST DB_PORT COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_ENV_FILES
    NWU_TEST_IMAGE="$test_image" ENV_FILE=.env.test docker compose --env-file .env.test -p "$project" \
        -f docker-compose.yaml -f docker-compose.test.yaml "$@"
)

finish() {
    local result=$? failed=0 after
    test_dc stop db || failed=1
    if after=$(dev_state); then
        printf '开发栈（测试后）\n%s\n' "${after:-无容器}"
        if [[ "$before" != "$after" ]]; then
            echo '开发栈状态发生变化，请按 ../docs/testing.md 核对。' >&2
            failed=1
        fi
    else
        echo '无法核对测试后的开发栈，请按 ../docs/testing.md 检查。' >&2
        failed=1
    fi
    exit "$((result ? result : failed))"
}

before=$(dev_state)
printf '开发栈（测试前）\n%s\n' "${before:-无容器}"
listeners=$(ss -H -ltn 'sport = :55432')
if [[ -n "$listeners" ]]; then
    echo '测试端口 55432 已被占用，未启动测试。请等待占用者释放端口。' >&2
    exit 1
fi

read -r uuid </proc/sys/kernel/random/uuid
readonly project="nwuicu-test-$uuid"
printf '测试项目 %s\n' "$project"
test_image=
build_args=(--build)
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [[ ${1:-} == --deploy-checks ]]; then
    shift
    test_dc config --quiet
    docker build --target runtime .
elif [[ ${1:-} == --test-image ]]; then
    # Buildx has already run the checks stage and loaded this exact image.
    test_image=${2:?--test-image requires a local image}
    shift 2
    test_dc config --quiet
    docker image inspect -- "$test_image" >/dev/null
    build_args=()
fi
test_dc run "${build_args[@]}" --rm -T test sh -ec '
    # cargo test lists PostgreSQL cases as ignored. Opt in only in this isolated project.
    if [ "${NWU_INTEGRATION:-}" != 1 ]; then
        echo "NWU_INTEGRATION=1 is required for PostgreSQL tests" >&2
        exit 1
    fi
    for binary in /tests/nwuicu-*; do
        "$binary" --include-ignored --test-threads=1 "$@"
    done
' test "$@"
