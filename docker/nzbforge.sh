#!/bin/sh
# The `nzbforge` command inside the container: `nzbforge start` runs the server, anything else is a
# console command (for example `podman exec nzbforge nzbforge add-group alt.binaries.example`).
set -eu

# Fewer heaps in the C library: by default it keeps up to eight per processor, each with freed memory.
export MALLOC_ARENA_MAX="${MALLOC_ARENA_MAX:-2}"
export MALLOC_TRIM_THRESHOLD_="${MALLOC_TRIM_THRESHOLD_:-131072}"

# The key that signs cookies: APP_KEY, or one made on the first start and kept with the data.
if [ -z "${APP_KEY:-}" ]; then
    keyfile="${APP_KEY_FILE:-/data/app.key}"
    if [ ! -s "$keyfile" ]; then
        key=$(/app/nzbforge key:generate --show)
        (umask 077 && printf '%s\n' "$key" > "$keyfile")
    fi
    APP_KEY=$(cat "$keyfile")
    export APP_KEY
fi

if [ "${1:-}" = start ]; then
    # Creates or upgrades the tables; on the very first start it also makes the admin user.
    /app/nzbforge db:init
    exec /app/nzbforge serve --host 0.0.0.0 --port "${PORT:-8000}"
fi
exec /app/nzbforge "$@"
