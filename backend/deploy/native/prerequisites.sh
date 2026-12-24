#!/bin/bash
# Only for a dedicated blank Debian machine. Existing systems use database.md.
set -euo pipefail
export LC_ALL=C.UTF-8
umask 022
fail() { printf '%s\n' "$1" >&2; exit 1; }
apt_flags=(--no-install-recommends)
if [[ $# == 1 && $1 == --yes ]]; then
    apt_flags+=(-y)
    export DEBIAN_FRONTEND=noninteractive
elif [[ $# != 0 ]]; then
    fail "Usage: bash prerequisites.sh [--yes]"
fi
[[ $EUID == 0 && $(cat /etc/debian_version) == 13* &&
    -d /run/systemd/system && -f /sys/fs/cgroup/cgroup.controllers ]] ||
    fail "Run as root on Debian 13 with systemd and cgroup v2"
for path in /etc/postgresql /var/lib/postgresql /etc/nwuicu /etc/caddy /opt/nwuicu-native; do
    [[ ! -e $path && ! -L $path ]] || fail "Existing $path, review database.md instead"
done
apt-get update
apt-get install "${apt_flags[@]}" ca-certificates curl python3 locales tzdata \
    iproute2 caddy restic postgresql-common postgresql-client-17
if ! locale -a | grep -Fx 'en_US.utf8'; then
    printf '\nen_US.UTF-8 UTF-8\n' >> /etc/locale.gen
    locale-gen
    locale -a | grep -Fx 'en_US.utf8'
fi
[[ -z $(pg_lsclusters --no-header) ]] || fail "Unexpected PostgreSQL cluster"
grep -Eq '^[[:space:]]*include_dir[[:space:]=]+.*createcluster[.]d' /etc/postgresql-common/createcluster.conf ||
    fail "Missing createcluster.d support, see database.md"
(
    directory=/etc/postgresql-common/createcluster.d
    [[ -d $directory ]] || install -d -m 0755 "$directory"
    flag=$(mktemp --suffix=.conf "$directory/zz-nwuicu-XXXXXXXX")
    trap 'rm -f -- "$flag"' EXIT
    printf '%s\n' 'create_main_cluster = false' > "$flag"
    chmod 0644 "$flag"
    apt-get install "${apt_flags[@]}" postgresql-17
)
[[ -z $(pg_lsclusters --no-header) && -r /usr/share/postgresql/17/extension/pg_trgm.control ]] ||
    fail "Check empty cluster list and pg_trgm before continuing"
systemctl enable postgresql.service
caddy version
restic version
psql --version
