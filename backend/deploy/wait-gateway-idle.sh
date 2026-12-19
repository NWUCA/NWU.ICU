#!/bin/sh
# Run via docker exec in the gateway, including older nginx:alpine images.
# Never log client addresses, request paths or tickets. Sample the downstream
# side so that both sendfile and proxied ZIP responses are covered.
set -eu
remaining=${1:-300}
quiet=0
while :; do
    set -- /proc/net/tcp
    if [ -e /proc/net/tcp6 ]; then set -- "$@" /proc/net/tcp6; fi
    count=$(awk '
        $2 ~ /:0050$/ {
            if ($4 == "0A") listening = 1
            # Ignore only LISTEN, TIME_WAIT and fully closed connections.
            else if ($4 != "06" && $4 != "07") active++
        }
        END { if (!listening) exit 1; print active+0 }
    ' "$@") || { echo 'Cannot verify gateway connections.' >&2; exit 1; }
    if [ "$count" -eq 0 ]; then
        quiet=$((quiet + 1))
        if [ "$quiet" -ge 2 ]; then exit 0; fi
    else
        quiet=0
    fi
    if [ "$remaining" -le 0 ]; then
        echo "Gateway did not drain ($count open connections). Aborting cutover." >&2
        exit 1
    fi
    remaining=$((remaining - 1))
    sleep 1
done
