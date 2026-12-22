<?php

/*
 * The same environment variables as the Python version.
 *
 * PROFILE=spotnet: a light, Spotweb-like setup (like Spottarr): Spotnet on, no alt.binaries pulling, a year
 * of spots. It only fills in settings you did not set yourself.
 */
$profile = strtolower(trim((string) env('PROFILE', 'full')));
$defaults = $profile === 'spotnet'
    ? ['SPOTNET' => '1', 'BINARIES' => '0', 'SPOTNET_DAYS' => '365', 'RETENTION_DAYS' => '365']
    : [];
$get = function (string $key, $default = '') use ($defaults) {
    $v = env($key);
    // env() turns "true"/"false"/"null"/"(empty)" into PHP values; go back to strings
    $v = match (true) {
        $v === true => '1', $v === false => '0', default => $v,
    };

    return $v ?? $defaults[$key] ?? $default;
};
$on = fn (string $key, string $default = '0') => in_array(strtolower(trim((string) $get($key, $default))), ['1', 'true', 'yes', 'on'], true);
$int = fn (string $key, int $default) => (int) $get($key, $default);
$num = fn (string $key, float $default) => (float) $get($key, $default);
$str = fn (string $key, string $default = '') => (string) $get($key, $default);

$url = $str('DATABASE_URL', 'sqlite:///./nzbforge.db');
$state = str_starts_with($url, 'sqlite:////')
    ? dirname(substr($url, strlen('sqlite:///'))).'/state'
    : dirname(__DIR__).'/storage/app/state';

return [
    'state_dir' => $str('NZBFORGE_STATE_DIR', $state),
    'display_timezone' => $str('TZ', 'UTC'),
    'admin_key' => trim($str('ADMIN_KEY')),

    'nntp' => [
        'host' => $str('NNTP_HOST'),
        'port' => $int('NNTP_PORT', 563),
        'user' => $str('NNTP_USER'),
        'pass' => $str('NNTP_PASS'),
        'ssl' => $str('NNTP_SSL', '1') === '1',
        'connections' => max(1, $int('NNTP_CONNECTIONS', 8)),
        'compress' => $str('NNTP_COMPRESS', '1') === '1',
        'connect_timeout' => $int('NNTP_CONNECT_TIMEOUT', 30),
        'timeout' => $int('NNTP_TIMEOUT', 60),
        'idle_check' => $int('NNTP_IDLE_CHECK', 20),
        'retries' => max(1, $int('NNTP_RETRIES', 4)),
        'max_response' => (int) ($num('NNTP_MAX_RESPONSE_MB', 512) * (1 << 20)),
    ],

    'scanner' => [
        'mode' => strtolower(trim($str('SCANNER', 'auto'))),
        'batch' => max(1, $int('SCAN_BATCH', 10000)),
        'interval' => $int('SCAN_INTERVAL', 300),
        'initial_articles' => $int('INITIAL_ARTICLES', 200000),
        'initial_days' => $num('INITIAL_DAYS', 0),
        'catch_up_days' => $num('CATCH_UP_DAYS', 0),
        'catch_up_min' => 100000,
        'min_completion' => $num('MIN_COMPLETION', 0.90),
        'expire_days' => $int('EXPIRE_DAYS', 3),
        'skip_stale_days' => $int('SKIP_STALE_DAYS', 30),
        'skip_junk_after' => $int('SKIP_JUNK_AFTER', 50000),
        'skip_junk_ratio' => $num('SKIP_JUNK_RATIO', 0.01),
        'nfo_per_pass' => $int('NFO_PER_PASS', 100),
        'postprocess_every' => $int('POSTPROCESS_EVERY', 300),
        'finalize_seconds' => $int('FINALIZE_SECONDS', 60),
        'expire_behind_hours' => $num('EXPIRE_BEHIND_HOURS', 6),
        'collection_max_days' => $num('COLLECTION_MAX_DAYS', 0),
        'import_adult' => $on('IMPORT_ADULT', '1'),
        'binaries' => $on('BINARIES', '1'),
    ],

    'enrich' => [
        'tmdb_key' => $str('TMDB_API_KEY'),
        'per_pass' => $int('ENRICH_PER_PASS', 1000),
        'every' => max(5, $int('ENRICH_EVERY', 60)),
        'cinemeta' => $str('CINEMETA', '1') === '1',
        'cinemeta_url' => rtrim($str('CINEMETA_URL', 'https://v3-cinemeta.strem.io'), '/'),
    ],

    'spotnet' => [
        'enabled' => $on('SPOTNET'),
        'spot_group' => $str('SPOTNET_SPOT_GROUP', 'free.pt'),
        'nzb_group' => $str('SPOTNET_NZB_GROUP', 'alt.binaries.ftd'),
        'comment_group' => $str('SPOTNET_COMMENT_GROUP', 'free.usenet'),
        'report_group' => $str('SPOTNET_REPORT_GROUP', 'free.willey'),
        'days' => $num('SPOTNET_DAYS', 30),
        'full_per_pass' => $int('SPOTNET_FULL_PER_PASS', 500),
        'comments_per_pass' => $int('SPOTNET_COMMENTS_PER_PASS', 500),
        'report_limit' => $int('SPOTNET_REPORT_LIMIT', 2),
    ],

    'cleanup' => [
        'retention_days' => $num('RETENTION_DAYS', 0),
        'skip_obfuscated' => $on('SKIP_OBFUSCATED'),
        'maintenance_at' => trim($str('MAINTENANCE_AT', '04:30')),
        'vacuum' => $on('MAINTENANCE_VACUUM'),
    ],

    'downloader' => [
        'kind' => strtolower(trim($str('DOWNLOADER'))),
        'url' => rtrim($str('DOWNLOADER_URL'), '/'),
        'user' => $str('DOWNLOADER_USER'),
        'pass' => $str('DOWNLOADER_PASS'),
        'apikey' => $str('DOWNLOADER_APIKEY'),
        'categories' => $str('DOWNLOADER_CATEGORIES'),
        'priority' => strtolower(trim($str('DOWNLOADER_PRIORITY', 'normal'))),
    ],

    'nzb_max_segments' => $int('NZB_MAX_SEGMENTS', 1000000),

    'api' => [
        'allowed_ips' => $str('NZBFORGE_API_ALLOWED_IPS'),
        'trust_proxy' => $on('NZBFORGE_API_TRUST_PROXY'),
    ],

    'oidc' => [
        'issuer' => trim($str('NZBFORGE_OIDC_ISSUER')),
        'client_id' => trim($str('NZBFORGE_OIDC_CLIENT_ID')),
        'client_secret' => trim($str('NZBFORGE_OIDC_CLIENT_SECRET')),
        'client_secret_file' => trim($str('NZBFORGE_OIDC_CLIENT_SECRET_FILE')),
        'public_url' => rtrim(trim($str('NZBFORGE_PUBLIC_URL')), '/'),
        'allowed_groups' => array_values(array_filter(array_map('trim', explode(',', $str('NZBFORGE_OIDC_ALLOWED_GROUPS'))))),
        'admin_groups' => array_values(array_filter(array_map('trim', explode(',', $str('NZBFORGE_OIDC_ADMIN_GROUPS'))))),
        'session_hours' => $num('NZBFORGE_OIDC_SESSION_HOURS', 12),
    ],
];
