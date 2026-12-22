#!/bin/sh
# Container units written for the earlier Python image check health with `python -m app.health`.
if [ "$*" = "-m app.health" ]; then
    exec /app/nzbforge health
fi
echo "This image has no Python; use: nzbforge <command>" >&2
exit 1
