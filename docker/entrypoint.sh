#!/bin/sh
# serve (default): prepare the database, start the scanner processes and the web server.
# Anything else is run as a command.
set -e
cd /app

# Session cookies are encrypted with this key: generated once and kept next to the database
if [ -z "${APP_KEY:-}" ]; then
    keyfile="${APP_KEY_FILE:-/data/app.key}"
    if [ ! -s "$keyfile" ]; then
        (umask 077 && php -r 'echo "base64:".base64_encode(random_bytes(32));' > "$keyfile")
    fi
    APP_KEY=$(cat "$keyfile")
    export APP_KEY
fi

[ "${1:-serve}" = serve ] || exec "$@"

php artisan nzbforge:init
php artisan nzbforge:search-index &

# Restart a background process that died; exit status 0 means it has nothing to do
keep() {
    while ! php artisan "$@"; do
        echo "[nzbforge] $1 stopped, restarting in 10s" >&2
        sleep 10
    done
}
keep nzbforge:scan &
keep nzbforge:enrich --loop &
keep schedule:work &

exec frankenphp run --config /app/docker/Caddyfile --adapter caddyfile
