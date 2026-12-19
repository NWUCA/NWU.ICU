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
    unset DB_NAME DB_USER DB_PASSWORD DB_HOST DB_PORT COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_ENV_FILES
    ENV_FILE=.env.test docker compose --env-file .env.test -p "$project" \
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
deploy_checks=0
if [[ ${1:-} == --deploy-checks ]]; then
    shift
    deploy_checks=1
    cli=$(realpath "$(command -v docker)")
    plugin=$(docker info --format '{{range .ClientInfo.Plugins}}{{if eq .Name "compose"}}{{.Path}}{{end}}{{end}}')
    [[ -f "$cli" && -x "$plugin" && -f "$plugin" ]] || {
        echo '需要本机 Linux Docker CLI 和 Compose 插件以单独验证部署配置。' >&2
        exit 1
    }
    plugin=$(realpath "$plugin")
fi
printf '测试项目 %s\n' "$project"
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
test_dc run --rm -T test sh -ec '
    python manage.py check
    python manage.py makemigrations --check --dry-run
    pytest -q -rs "$@"
' test "$@"

if (( deploy_checks )); then
    # Keep elevated permissions limited to the stubbed first-install guard.
    extra=(run --rm --no-deps -T -v "$PWD:/app:ro")
    test_dc "${extra[@]}" --user 0 test python -B -m unittest -v \
        deploy.tests.test_first_install_guard.FirstInstallGuardTests.test_custom_project_is_used_for_startup_and_all_post_install_checks
    # Compose config only needs the two executables, never a Docker socket.
    test_dc "${extra[@]}" -v "$cli:/usr/local/bin/docker:ro" \
        -v "$plugin:/usr/local/lib/docker/cli-plugins/docker-compose:ro" test sh -ec '
        docker compose version
        python -B -m unittest -v deploy.tests.test_registry_compose
    '
fi
