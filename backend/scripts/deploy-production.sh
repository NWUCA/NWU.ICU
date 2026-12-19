#!/usr/bin/env bash
set -Eeuo pipefail

# This legacy local-build flow is only for an empty host, never a release update.
if [[ "${1:-}" != --fresh-install || $# -gt 2 ]]; then
    echo 'First installation only: deploy-production.sh --fresh-install [env-file]' >&2
    echo 'Existing production: follow deploy/quick-update.md instead.' >&2
    exit 2
fi
shift

backend_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
env_file="$(realpath -m "${1:-${backend_root}/.env.production}")"
compose_file="${backend_root}/docker-compose.production.yaml"

for command_name in docker grep install realpath; do
  if ! command -v "${command_name}" >/dev/null 2>&1; then
    echo "Missing required command: ${command_name}" >&2
    exit 1
  fi
done

# Read the selected configuration before inspecting the selected project.
if [[ -f "$env_file" ]]; then
  export ENV_FILE="$env_file"
else
  export ENV_FILE="$backend_root/.env.production.example"
fi
source "$backend_root/deploy/load-config.sh"
project_name="${COMPOSE_PROJECT_NAME:-nwuicu}"
[[ "$project_name" =~ ^[a-z0-9][a-z0-9_-]*$ ]] || { echo 'Invalid Compose project name.' >&2; exit 2; }

# Fail before creating configuration, directories, networks or containers.
if [[ -e /etc/nwuicu/production.env || "$backend_root" == "${DEPLOY_ROOT:-/opt/nwuicu}"/releases/* ]]; then
    echo 'Refusing first installation on the managed production host/release.' >&2
    exit 2
fi
existing_containers=$(docker ps -aq --filter "label=com.docker.compose.project=$project_name")
existing_names=$(docker ps -a --format '{{.Names}}')
existing_volumes=$(docker volume ls --format '{{.Name}}')
if [[ -n "$existing_containers" ]] ||
    grep -Eq '^(pgsql|nwuicu-.+)$' <<< "$existing_names" ||
    grep -Eq "^(${project_name}_|nwuicu_)" <<< "$existing_volumes"; then
    echo 'Existing NWU.ICU containers or persistent volumes found; refusing first installation.' >&2
    echo 'No resources were changed. Use deploy/production-runbook.md.' >&2
    exit 2
fi

if [[ "${EUID}" -ne 0 ]]; then
  echo "Run this deployment script with sudo so it can prepare the persistent directories." >&2
  exit 1
fi

if [[ ! -f "${env_file}" ]]; then
  cp "${backend_root}/.env.production.example" "${env_file}"
  echo "Created ${env_file}. Replace every CHANGE_ME value, then run this script again." >&2
  exit 2
fi

if grep -Eq '^[[:space:]]*(export[[:space:]]+)?[[:alnum:]_]+=.*CHANGE_ME' "${env_file}"; then
  echo "${env_file} still contains CHANGE_ME placeholders." >&2
  exit 2
fi

set -a
# shellcheck disable=SC1090
source "${env_file}"
set +a

# Build both components from the same checkout, including on a fresh host.
repo_root="$(realpath "$backend_root/..")"
if [[ "$(git -C "$backend_root" rev-parse --show-toplevel)" != "$repo_root" ||
      "$(git -C "$repo_root/frontend" rev-parse --show-toplevel)" != "$repo_root" ]]; then
  echo 'A single checkout containing backend/ and frontend/ is required.' >&2
  exit 2
fi
revision="$(git -C "$repo_root" rev-parse HEAD)"
changes="$(git -C "$repo_root" status --porcelain)"
if [[ ! "$revision" =~ ^[0-9a-f]{40}$ || -n "$changes" ||
      "$BACKEND_GITHUB_URL" != "$FRONTEND_GITHUB_URL" ]]; then
  echo 'Check the Git revision, working tree and monorepo URLs before installation.' >&2
  exit 2
fi
export BACKEND_COMMIT="$revision" FRONTEND_COMMIT="$revision"

: "${MEDIA_STORAGE_HOST_PATH:?missing MEDIA_STORAGE_HOST_PATH}"
: "${STATIC_STORAGE_HOST_PATH:?missing STATIC_STORAGE_HOST_PATH}"
: "${RESOURCE_INDEX_HOST_PATH:?missing RESOURCE_INDEX_HOST_PATH}"
: "${RESOURCE_STORAGE_HOST_PATH:?missing RESOURCE_STORAGE_HOST_PATH}"

upload_uid="${UPLOAD_UID:-10001}"
upload_gid="${UPLOAD_GID:-10001}"
install -d -o "${upload_uid}" -g "${upload_gid}" -m 0750 \
  "${MEDIA_STORAGE_HOST_PATH}" \
  "${STATIC_STORAGE_HOST_PATH}" \
  "${RESOURCE_INDEX_HOST_PATH}"

if [[ ! -d "${RESOURCE_STORAGE_HOST_PATH}" ]]; then
  echo "Resource storage does not exist: ${RESOURCE_STORAGE_HOST_PATH}" >&2
  echo "Create/mount the AList Local storage directory and grant UID ${upload_uid} write access." >&2
  exit 2
fi

export ENV_FILE="$(realpath --relative-to="${backend_root}" "${env_file}")"
cd "${backend_root}"

install_compose() {
  docker compose -p "$project_name" --env-file "${env_file}" -f "${compose_file}" "$@"
}
install_compose up -d --build --wait db web zip-transfer
install_compose exec -T web \
  python manage.py check --deploy --fail-level ERROR
SITE_BOOTSTRAP_SHA256=$(install_compose exec -T web python manage.py publish_site_bootstrap)
[[ "$SITE_BOOTSTRAP_SHA256" =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid site bootstrap digest.' >&2; exit 1; }
export SITE_BOOTSTRAP_SHA256
install_compose up -d --build --wait gateway cron resource-worker archive-worker
install_compose exec -T resource-worker \
  test -w /resource-storage

install_compose ps
echo "Application containers are ready. Point the host proxy at http://127.0.0.1:${GATEWAY_PORT:-18080}."
