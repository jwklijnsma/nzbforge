<?php

// Container health check: 0 when /healthz (web server and, if enabled, the scanner) answers 200
$url = 'http://127.0.0.1:'.(getenv('PORT') ?: '8000').'/healthz';
$ctx = stream_context_create(['http' => ['timeout' => (float) (getenv('HEALTH_TIMEOUT') ?: 25)]]);
if (@file_get_contents($url, false, $ctx) === false) {
    fwrite(STDERR, "unhealthy\n");
    exit(1);
}
