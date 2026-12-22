#!/bin/sh
# Compatibility with units and scripts written for the Python image:
#   python -m app.health
#   python -m app.cli <command> ...
if [ "$1" = -m ] && [ "$2" = app.health ]; then
    exec php /app/docker/health.php
fi
if [ "$1" = -m ] && [ "$2" = app.cli ] && [ -n "$3" ]; then
    command=$3
    shift 3
    exec php /app/artisan "nzbforge:$command" "$@"
fi
echo "nzbforge no longer contains Python; use: php /app/artisan nzbforge:<command>" >&2
exit 1
