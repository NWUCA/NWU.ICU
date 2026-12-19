#!/usr/bin/env bash
# Source from the target release's backend root, with set -euo pipefail.
verify_release_checkout() {
  local mode="$1" root changes
  if [[ "$mode" == --legacy ]]; then
    # Old split releases can have two different SHAs or predate image manifests.
    [[ "${PWD##*/}" == NWU.ICU ]] || return 1
    [[ -z "${BACKEND_COMMIT:-}" ]] && return 0
    [[ "$BACKEND_COMMIT" == "$(git rev-parse HEAD)" &&
       "$FRONTEND_COMMIT" == "$(git -C ../new_nwu_icu_frontend rev-parse HEAD)" ]]
    return
  fi

  root=$(realpath ..) || return 1
  [[ "$(pwd -P)" == "$root/backend" &&
     "$(git rev-parse --show-toplevel)" == "$root" &&
     "$(git -C ../frontend rev-parse --show-toplevel)" == "$root" ]] || return 1
  # Old locally built releases use literal image tags in the server override.
  if [[ "$mode" == --rollback && -z "${BACKEND_COMMIT:-}" ]]; then return 0; fi
  [[ "$BACKEND_COMMIT" =~ ^[0-9a-f]{40}$ && "$FRONTEND_COMMIT" == "$BACKEND_COMMIT" &&
     "$BACKEND_COMMIT" == "$(git rev-parse HEAD)" ]] || return 1
  if [[ "$mode" != --rollback ]]; then
    changes=$(git -C .. status --porcelain --untracked-files=normal) || return 1
    [[ -z "$changes" ]] || { echo 'Release checkout is not clean.' >&2; return 1; }
  fi
}

# All three input files are trusted, operator-owned Bash assignments.
load_release_config() {
  local mode="${1:-registry}" expected_backend="${BACKEND_COMMIT:-}" expected_frontend="${FRONTEND_COMMIT:-}"
  [[ "${ENV_FILE:-}" == /* && -f "$ENV_FILE" && -f docker-compose.production.yaml &&
     -f ../docker-compose.server.yaml ]] || {
    echo 'Check the release directory, server override and absolute ENV_FILE.' >&2
    return 1
  }
  if [[ -f deploy/load-config.sh ]]; then
    source deploy/load-config.sh || return 1
  else
    # Older releases did not always ship load-config.sh.
    local selected="$ENV_FILE"
    set -a
    source "$selected" || { set +a; return 1; }
    set +a
    export ENV_FILE="$selected"
  fi
  unset SITE_BOOTSTRAP_SHA256 BACKEND_COMMIT FRONTEND_COMMIT
  if [[ "$mode" == --local-build ]]; then
    : "${BACKEND_IMAGE:?set local backend image}" "${GATEWAY_IMAGE:?set local gateway image}"
    BACKEND_COMMIT="${expected_backend:?set the backend commit}"
    FRONTEND_COMMIT="${expected_frontend:?set the frontend commit}"
  else
    unset BACKEND_IMAGE GATEWAY_IMAGE
    if [[ -f ../release-images.env ]]; then
      source ../release-images.env || return 1
      : "${BACKEND_IMAGE:?}" "${GATEWAY_IMAGE:?}" "${BACKEND_COMMIT:?}" "${FRONTEND_COMMIT:?}"
    elif [[ "$mode" != --legacy && "$mode" != --rollback ]]; then
      echo 'Missing release-images.env for registry deployment.' >&2
      return 1
    fi
  fi
  if [[ "$mode" != --legacy && "$mode" != --rollback &&
        "${BACKEND_GITHUB_URL:-}" != "${FRONTEND_GITHUB_URL:-}" ]]; then
    echo 'Set both GitHub URLs to the monorepo URL.' >&2
    return 1
  fi
  if [[ -n "$expected_backend" && "$expected_backend" != "${BACKEND_COMMIT:-}" ]] ||
     [[ -n "$expected_frontend" && "$expected_frontend" != "${FRONTEND_COMMIT:-}" ]] ||
     ! verify_release_checkout "$mode"; then
    echo 'Check the release layout, planned commits and checked-out revision.' >&2
    return 1
  fi
  export BACKEND_IMAGE GATEWAY_IMAGE BACKEND_COMMIT FRONTEND_COMMIT
  if [[ -f ../site-bootstrap.env ]]; then
    source ../site-bootstrap.env || return 1
    [[ "${SITE_BOOTSTRAP_SHA256:-}" =~ ^[0-9a-f]{64}$ ]] || {
      echo 'Invalid site-bootstrap.env.' >&2
      return 1
    }
    export SITE_BOOTSTRAP_SHA256
  fi
}

release_backend_root="$PWD"
release_compose_helper="$(realpath "${BASH_SOURCE[0]}")"
source "${release_compose_helper%/*}/release-progress.sh" || return 1
release_mode="${1:-registry}"
unset RELEASE_ROLLBACK_ONLY
if [[ "$release_mode" == --resume-rollback ]]; then
  export RELEASE_ROLLBACK_ONLY=1
  _release_read resume "${2:?provide absolute path to release.state.json}" || return 1
elif [[ "$release_mode" == --resume ]]; then
  _release_read resume "${2:?provide absolute path to release.state.json}" || return 1
  release_mode="$RELEASE_MODE"
fi
if [[ "$release_mode" != --resume-rollback ]]; then
  load_release_config "$release_mode" || return 1
fi
if [[ "${1:-}" == --resume || "${1:-}" == --resume-rollback ]]; then
  release_status || return 1
fi

dc() {
  [[ -z "${RELEASE_ROLLBACK_ONLY:-}" ]] || { echo 'Rollback-only shell. Use old_dc.' >&2; return 1; }
  (cd "$release_backend_root" && docker compose --env-file "$ENV_FILE" \
    -f docker-compose.production.yaml -f ../docker-compose.server.yaml "$@")
}

# A subshell keeps cleanup traps local to this cutover. Do not start either
# replacement while a gateway response (including a ZIP stream) is in flight.
switch_core() (
  set -euo pipefail
  local web gateway current current_web gate=/run/nwuicu-drain-downloads
  local generation marker='' started mode="${1:-online}"
  local wait_script="${release_compose_helper%/*}/wait-gateway-idle.sh"
  case "$mode" in online|--allow-missing|--first-download) ;; *) return 1 ;; esac
  gateway_generation() {
    local state
    state=$(docker inspect --type container --format '{{.State.Status}} {{.State.StartedAt}} {{.RestartCount}}' "$gateway") || return 1
    [[ "$state" == running\ * ]] || return 1
    printf '%s\n' "$state"
  }
  still_paused() {
    local observed
    observed=$(dc ps -q gateway) && [[ "$observed" == "$gateway" ]] || return 1
    [[ -n "$gateway" ]] || return 0
    observed=$(gateway_generation) && [[ "$observed" == "$generation" ]] || return 1
    if [[ -n "$marker" ]]; then
      observed=$(docker exec "$gateway" stat -c '%d:%i:%Z' "$gate") &&
        [[ "$observed" == "$marker" ]] || return 1
    fi
  }
  finish_drain() {
    local end
    if [[ -n "$marker" ]] && still_paused; then
      docker exec "$gateway" rmdir "$gate" || return 1
    fi
    end=$(date +%s) || return 1
    printf 'Gateway drain %s..%s (UTC epoch)\n' "$started" "$end" >&2
    if [[ -n "${RELEASE_STATE_DIR:-}" ]]; then
      printf '%s %s %s\n' "$started" "$end" "${marker:+paused}" >> "$RELEASE_STATE_DIR/download-windows"
    fi
  }
  web=$(dc ps -q web) || return 1
  gateway=$(dc ps -q gateway) || return 1
  [[ -n "$gateway" || "$mode" == --allow-missing ]] || return 1
  [[ -z "${OLD_GATEWAY_ID:-}" || "$gateway" == "$OLD_GATEWAY_ID" ]] || return 1
  if [[ -n "$gateway" ]]; then
    generation=$(gateway_generation) || return 1
    if [[ -n "${OLD_GATEWAY_ID:-}" ]]; then
      [[ "$generation" == "running ${OLD_GATEWAY_STARTED_AT:?} ${OLD_GATEWAY_RESTARTS:?}" ]] || {
        echo 'Gateway restarted after the release baseline. Inspect active downloads.' >&2
        return 1
      }
    fi
    started=$(date +%s) || return 1
    if docker exec "$gateway" grep -Fq "$gate" /etc/nginx/conf.d/default.conf; then
      docker exec "$gateway" mkdir "$gate" || return 1
      marker=$(docker exec "$gateway" stat -c '%d:%i:%Z' "$gate") && [[ -n "$marker" ]] || return 1
    elif [[ $? -eq 1 ]]; then
      echo 'Legacy gateway: checking idle connections without blocking new downloads.' >&2
    else
      return 1
    fi
    trap 'finish_drain || exit 1' EXIT
    docker exec -i "$gateway" sh -s < "$wait_script" || return 1
  fi
  still_paused || return 1
  dc up -d --no-deps --no-build --pull never --timeout 330 --wait --wait-timeout 120 zip-transfer || return 1
  # The same container can restart while Compose waits for zip-transfer. Its
  # entrypoint clears the pause directory, admitting new downloads again.
  if [[ -n "$gateway" && -z "$marker" ]]; then
    docker exec -i "$gateway" sh -s < "$wait_script" || return 1
  fi
  still_paused || return 1
  local -a up=(up -d --no-deps --no-build --pull never --timeout 330 --wait --wait-timeout 180)
  if [[ "$mode" == --first-download ]]; then
    dc "${up[@]}" gateway || return 1
    current=$(dc ps -q gateway) || return 1
    local mount
    mount=$(docker inspect --type container --format '{{range .Mounts}}{{if eq .Destination "/srv/resources"}}{{.Source}} {{.RW}}{{end}}{{end}}' "$current") || return 1
    [[ "$mount" == "${RESOURCE_STORAGE_HOST_PATH:?} false" ]] || return 1
    dc exec -T --user resource-reader gateway test -r "/srv/resources${RESOURCE_TEST_PATH:?}" || return 1
    dc "${up[@]}" web || return 1
  else
    dc "${up[@]}" web gateway || return 1
  fi
  current=$(dc ps -q gateway) || return 1
  current_web=$(dc ps -q web) || return 1
  [[ -n "$current" && -n "$current_web" ]] || return 1
  if [[ "$current" == "$gateway" ]]; then still_paused || return 1; fi
  if [[ "$mode" == --first-download || ( "$current" == "$gateway" && "$web" != "$current_web" ) ]]; then
    dc exec -T gateway nginx -t && dc exec -T gateway nginx -s reload
  fi
)

_previous_release() {
  # Compose shell variables override --env-file. Preserve the Docker connection,
  # but never pass current-release settings or digests to the rollback target.
  local key
  local -a keep=()
  for key in PATH HOME DOCKER_HOST DOCKER_CONTEXT DOCKER_CONFIG DOCKER_TLS_VERIFY DOCKER_CERT_PATH SSH_AUTH_SOCK XDG_RUNTIME_DIR; do
    if [[ -v "$key" ]]; then keep+=("$key=${!key}"); fi
  done
  # A public probe path can be set in the new env but absent from the previous one.
  if [[ "$1" != dc && -n "${RESOURCE_TEST_PATH:-}" ]]; then
    keep+=("RESOURCE_TEST_PATH=$RESOURCE_TEST_PATH")
  fi
  env -i "${keep[@]}" ENV_FILE="${OLD_ENV_FILE:-$ENV_FILE}" bash -c '
    set -euo pipefail
    if [[ -f "$1/backend/docker-compose.production.yaml" ]]; then
      cd "$1/backend"
      source "$2" --rollback
    else
      cd "$1/NWU.ICU"
      source "$2" --legacy
    fi
    shift 2
    if [[ "$1" == dc ]]; then
      shift
      dc "$@"
    else
      _rollback_operation "$@"
    fi
  ' bash "${OLD:?set verified previous release}" "$release_compose_helper" "$@"
}

old_dc() {
  _previous_release dc "$@"
}
