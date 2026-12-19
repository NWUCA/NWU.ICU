#!/usr/bin/env bash
# Sourced by release-compose.sh. State is data, never eval'd or sourced.
_release_assign() {
  local field
  while IFS= read -r field; do
    [[ "$field" =~ ^[A-Z][A-Z0-9_]*= ]] || return 1
    export "$field" || return 1
  done <<< "$1"
}

_release_read() {
  local values
  values=$(python3 -B "${release_compose_helper%/*}/release_state.py" "$@") || return 1
  _release_assign "$values"
}

release_init() {
  : "${RELEASE:?}" "${RELEASE_ID:?}" "${OLD:?}" "${SNAPSHOT_ROOT:?}" "${DB_CONTAINER:?}"
  export RELEASE RELEASE_ID OLD SNAPSHOT_ROOT DB_CONTAINER OLD_ENV_FILE PROXY_CONTAINER
  export DOWNLOAD_EDGE_LOG_FILE DOWNLOAD_ACCESS_LOG_FILE RESOURCE_TEST_PATH
  export UMAMI_DATABASE="${UMAMI_DATABASE-umami}" RELEASE_MODE="$release_mode"
  _release_read init "$SNAPSHOT_ROOT/$RELEASE_ID.state.json" || return 1
  printf 'Release checkpoint: %s\n' "$RELEASE_STATE_FILE"
}

release_status() {
  _release_read status "${RELEASE_STATE_FILE:?}" || return 1
  printf 'release=%s phase=%s pending=%s cutover=%s\n' \
    "$RELEASE_ID" "$RELEASE_PHASE" "$RELEASE_PENDING" "${CUTOVER_STARTED_AT:--}"
}

release_begin() { _release_read begin "${RELEASE_STATE_FILE:?}" "${1:?step}"; }
release_done()  { _release_read done "${RELEASE_STATE_FILE:?}" "${1:?step}"; }
release_retry() { _release_read retry "${RELEASE_STATE_FILE:?}" "${1:?step}"; }

# Runs only in the previous release's clean shell. Use the NEW verification
# tools and wait helper, but the OLD working directory, manifest and env file.
_rollback_operation() {
  local action="$1" state="$2" flag="${3:-}" values gateway
  local scripts="${release_compose_helper%/*}"
  local -a verify=(python3 -B "$scripts/verify_release.py") flags=()
  case "$flag" in
    --loopback-only) flags+=("$flag") ;;
    '') ;;
    *) return 1 ;;
  esac
  values=$(python3 -B "$scripts/verify_rollback.py" "$state") || return 1
  _release_assign "$values" || return 1
  case "$action" in
    check) echo 'Previous release, database, storage, bootstrap and local image IDs verified.' ;;
    rollback_core)
      if [[ ! -f "$RELEASE_STATE_DIR/verification.json" ]]; then
        mkdir -p -m 0700 -- "$RELEASE_STATE_DIR" || return 1
        "${verify[@]}" baseline --rollback || return 1
      fi
      gateway=$(dc ps -q gateway) || return 1
      if [[ -n "$gateway" ]]; then
        switch_core || return 1
      else
        # Never treat a stopped or restarting gateway as an absent gateway.
        gateway=$(dc ps --all -q gateway) || return 1
        [[ -z "$gateway" ]] || { echo 'Inspect the stopped gateway before rollback.' >&2; return 1; }
        switch_core --allow-missing || return 1
      fi
      "${verify[@]}" core "${flags[@]}" ;;
    rollback_workers)
      "${verify[@]}" core "${flags[@]}" || return 1
      "${verify[@]}" queues --idle || return 1
      dc up -d --no-deps --no-build --pull never --wait resource-worker archive-worker || return 1
      "${verify[@]}" workers ;;
    rollback_cron)
      dc up -d --no-deps --no-build --pull never --wait cron || return 1
      "${verify[@]}" all "${flags[@]}" ;;
    rollback_verify)
      "${verify[@]}" all || return 1
      "${verify[@]}" observe ;;
    *) return 1 ;;
  esac
}

rollback_check() {
  _release_read previous "${RELEASE_STATE_FILE:?}" || return 1
  _previous_release check "$RELEASE_STATE_FILE"
}

rollback_begin() {
  [[ "$#" == 1 && "$1" == --db-compatible ]] || {
    echo 'Confirm schema/data compatibility and stopped conflicting operations first.' >&2
    return 1
  }
  rollback_check || return 1
  _release_read rollback "$RELEASE_STATE_FILE" "$1"
}

_rollback_step() {
  [[ "$#" == 1 || ( "$#" == 2 && "$2" == --loopback-only && "$1" != rollback_verify ) ]] || return 1
  release_begin "$1" || return 1
  _previous_release "$1" "$RELEASE_STATE_FILE" "${2:-}" || return 1
  release_done "$1"
}

rollback_core()    { _rollback_step rollback_core "$@"; }
rollback_workers() { _rollback_step rollback_workers "$@"; }
rollback_cron()    { _rollback_step rollback_cron "$@"; }
rollback_verify()  { _rollback_step rollback_verify "$@"; }
