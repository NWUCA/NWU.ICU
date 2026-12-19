#!/bin/sh
# Run inside the gateway before Nginx starts. An unconfigured/old installation
# uses the live endpoint. Never keep a previous start's fragment on fallback.
set -eu
# A restart cannot retain downloads from a previous worker generation.
if [ -d /run/nwuicu-drain-downloads ]; then rmdir /run/nwuicu-drain-downloads; fi
directory=/run/nwuicu-site-bootstrap
umask 022
mkdir -p "$directory"
rm -f "$directory/fragment.html"
digest=${SITE_BOOTSTRAP_SHA256:-}
[ -n "$digest" ] || exit 0
case "$digest" in
  *[!0-9a-f]*) echo 'Invalid site bootstrap digest, using Django' >&2; exit 0 ;;
esac
if [ "${#digest}" -ne 64 ]; then
    echo 'Invalid site bootstrap digest length, using Django' >&2
    exit 0
fi
source_file=/srv/django-static/.site-bootstrap/$digest.html
temporary=$(mktemp "$directory/fragment.XXXXXX")
trap 'rm -f "$temporary"' EXIT
if cp "$source_file" "$temporary" &&
   printf '%s  %s\n' "$digest" "$temporary" | sha256sum -c - >/dev/null; then
    chmod 0644 "$temporary"
    mv -f "$temporary" "$directory/fragment.html"
else
    echo 'Missing or invalid site bootstrap fragment, using Django' >&2
fi
