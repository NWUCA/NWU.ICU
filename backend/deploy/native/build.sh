#!/usr/bin/env bash
# Build on a Linux workstation. Never deploy or start a site here.
set -euo pipefail
umask 077

usage() {
    echo 'Usage: bash backend/deploy/native/build.sh --output DIR [--builder docker|host] [--commit FULL_SHA] [--allow-local] [--host-network]'
}
fail() { printf 'build: %s\n' "$*" >&2; exit 1; }

output= revision= builder=docker
local_only=false
network=default
while (($#)); do
    case "$1" in
        --output) output=${2:?missing output directory}; shift 2 ;;
        --commit) revision=${2:?missing full commit}; shift 2 ;;
        --builder) builder=${2:?missing builder}; shift 2 ;;
        --allow-local) local_only=true; shift ;;
        --host-network) network=host; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done
[[ -n "$output" ]] || fail 'specify --output DIR outside the checkout'
[[ "$builder" == docker || "$builder" == host ]] || fail 'choose docker or host'
[[ "$network" == default || "$builder" == docker ]] || fail '--host-network is for Docker builds'
[[ "$(uname -s)" == Linux ]] || fail 'a Linux build host is required'
python3 -IB -c 'import sys; sys.exit(sys.version_info < (3, 11))' || fail 'Python 3.11+ is required'
repo=$(git rev-parse --show-toplevel)
repo=$(realpath "$repo")
output=$(realpath -m -- "$output")
[[ "$output/" != "$repo/"* ]] || fail 'output must be outside the checkout'
cd "$repo"
changes=$(git status --porcelain --untracked-files=normal)
[[ -z "$changes" ]] || fail 'use a clean checkout'
rev=$(git rev-parse --verify HEAD)
[[ -z "$revision" || "$revision" == "$rev" ]] || fail '--commit must match the full checked-out SHA'
if "$local_only"; then
    [[ -n "$revision" ]] || fail '--allow-local requires --commit FULL_SHA'
else
    remote=$(git for-each-ref --contains="$rev" --format='%(refname)' refs/remotes/origin/)
    [[ -n "$remote" ]] || fail 'HEAD not found on origin. Fetch first, or use --allow-local --commit FULL_SHA for a rehearsal'
fi
dest="$output/$rev"
[[ ! -e "$dest" && ! -L "$dest" ]] || fail 'release output already exists'
mkdir -p "$output"
work=$(mktemp -d)
stage=
cleanup() {
    rm -rf -- "$work"
    if [[ -n "$stage" ]]; then rm -rf -- "$stage"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
work=$(realpath "$work")
stage=$(mktemp -d "$output/.native.XXXXXXXX")
src="$work/src"
mkdir "$src"
# Export only committed input, including the packers. Never send a developer
# checkout, node_modules, target, a private .env or Git credentials to builders.
# Match checkout modes for BuildKit's COPY cache. The enclosing work directory
# stays private and the packages below still use the restrictive umask.
git -c core.autocrlf=false archive --format=tar "$rev" backend frontend |
    (umask 022; tar --no-same-permissions -xf - -C "$src")
tools="$src/backend/deploy"

docker_args=(--network "$network")
host_env=("PATH=$PATH" "HOME=$HOME" "npm_config_userconfig=/dev/null")
for var in HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy; do
    [[ -n "${!var:-}" ]] || continue
    if [[ "${!var}" == *@* || ( "${var^^}" != NO_PROXY && ! "${!var}" =~ ^https?://[[:alnum:].:_-]+/?$ ) ]]; then
        fail "use a credential-free HTTP(S) proxy for $var"
    fi
    docker_args+=(--build-arg "$var")
    host_env+=("$var=${!var}")
done

# Reuse the existing BuildKit dependency layers but export only the needed
# files. No image tags, containers, host bind mounts or published ports.
export_stage() {
    local project=$1 source=$2 target=$3
    shift 3
    {
        cat "$src/$project/Dockerfile"
        printf '\nFROM scratch AS native-export\nCOPY --from=build %s %s\n' "$source" "$target"
    } | DOCKER_BUILDKIT=1 docker build -f - --target native-export \
        --output "type=local,dest=$work/$project" "${docker_args[@]}" "$@" "$src/$project"
}

printf 'Building %s (%s)\n' "$rev" "$builder"
if [[ "$builder" == docker ]]; then
    export_stage frontend /app/dist /dist --build-arg "FRONTEND_COMMIT=$rev" --build-arg "BACKEND_COMMIT=$rev"
    export_stage backend /nwuicu /nwuicu
    raw="$work/frontend/dist"
    binary="$work/backend/nwuicu"
else
    [[ "$(env -i "${host_env[@]}" node -p 'process.versions.node.split(".")[0]')" == 22 ]] || fail 'use Node.js 22'
    (
        cd "$src/frontend"
        [[ "$(env -i "${host_env[@]}" pnpm --version)" == 9.10.0 ]] || fail 'use pnpm 9.10.0'
        env -i "${host_env[@]}" pnpm install --frozen-lockfile --prefer-offline
        env -i "${host_env[@]}" VITE_FRONTEND_COMMIT="$rev" VITE_BACKEND_COMMIT="$rev" pnpm build
    )
    (
        cd "$src/backend"
        env -i "${host_env[@]}" cargo build --locked --release --bin nwuicu --target-dir "$work/target"
    )
    raw="$src/frontend/dist"
    binary="$work/target/release/nwuicu"
fi
install -m 0755 "$binary" "$work/nwuicu"
python3 -IB "$tools/single/pack-frontend.py" --dist "$raw" --output "$work/dist" --commit "$rev"
python3 -IB "$tools/native/release.py" pack --binary "$work/nwuicu" --dist "$work/dist" \
    --commit "$rev" --output "$work/$rev.tar.gz"
install -m 0600 "$work/$rev.tar.gz" "$stage/$rev.tar.gz"
# Archiving a commit from this subdirectory preserves its timestamp and
# Git commit ID. Archiving a bare tree would record the current time instead.
git -C backend/deploy -c core.autocrlf=false archive --format=tar --output="$stage/tools.tar" "$rev" \
    recovery.py single/backup.py single/pack-frontend.py single/Caddyfile native
(
    cd "$stage"
    sha256sum "$rev.tar.gz" tools.tar > SHA256SUMS
    sha256sum -c SHA256SUMS
)
mv -Tn -- "$stage" "$dest"
[[ ! -d "$stage" ]] || fail 'release output already exists'
stage=
printf 'Release directory: %s\n' "$dest"
cat "$dest/SHA256SUMS"
