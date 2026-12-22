<?php

return [
    'name' => 'nzbforge',
    'env' => env('APP_ENV', 'production'),
    'debug' => (bool) env('APP_DEBUG', false),
    'url' => env('NZBFORGE_PUBLIC_URL', env('APP_URL', 'http://localhost:8000')),
    // All stored times are naive UTC (as the database always had them); TZ only changes what is shown
    'timezone' => 'UTC',
    'key' => env('APP_KEY'),
    'cipher' => 'AES-256-CBC',
];
