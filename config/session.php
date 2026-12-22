<?php

return [
    'driver' => env('SESSION_DRIVER', 'file'),
    'lifetime' => (int) (60 * (float) env('NZBFORGE_OIDC_SESSION_HOURS', 12)),
    'expire_on_close' => false,
    'files' => storage_path('framework/sessions'),
    'cookie' => 'nzbforge_session',
    'path' => '/',
    'secure' => str_starts_with((string) env('NZBFORGE_PUBLIC_URL', ''), 'https://'),
    'http_only' => true,
    // Lax, not Strict: the browser comes back from the sign-on provider on a cross-site redirect
    'same_site' => 'lax',
    'lottery' => [2, 100],
];
