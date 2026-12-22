<?php

// DATABASE_URL keeps the form nzbforge always used (SQLAlchemy URLs), so an existing setup keeps working:
//   sqlite:////data/nzbforge.db   postgresql+psycopg://user:pass@host/db   mysql+pymysql://user:pass@host/db
$url = (string) env('DATABASE_URL', 'sqlite:///./nzbforge.db');
$sqlite = str_starts_with($url, 'sqlite');
$path = $sqlite ? preg_replace('#^sqlite(\+\w+)?:///#', '', $url) : '';
if ($sqlite && $path !== ':memory:' && ! str_starts_with($path, '/')) {
    $path = dirname(__DIR__).'/'.preg_replace('#^\./#', '', $path);
}
$server = $sqlite ? [] : (parse_url($url) ?: []);
$scheme = explode('+', $server['scheme'] ?? '')[0];
$common = [
    'host' => $server['host'] ?? '127.0.0.1',
    'port' => $server['port'] ?? null,
    'database' => ltrim($server['path'] ?? '', '/'),
    'username' => rawurldecode($server['user'] ?? ''),
    'password' => rawurldecode($server['pass'] ?? ''),
    'prefix' => '',
];

return [
    'default' => $sqlite ? 'sqlite' : (str_starts_with($scheme, 'postgres') ? 'pgsql' : 'mariadb'),
    'connections' => [
        'sqlite' => [
            'driver' => 'sqlite',
            'database' => $path,
            'prefix' => '',
            'foreign_key_constraints' => true,
            // web requests and the scanner share the file
            'busy_timeout' => 30000,
            'transaction_mode' => 'IMMEDIATE',
        ],
        'pgsql' => ['driver' => 'pgsql', 'charset' => 'utf8'] + array_merge($common, ['port' => $common['port'] ?? 5432]),
        'mariadb' => ['driver' => 'mariadb', 'charset' => 'utf8mb4', 'collation' => 'utf8mb4_unicode_ci']
            + array_merge($common, ['port' => $common['port'] ?? 3306]),
    ],
];
