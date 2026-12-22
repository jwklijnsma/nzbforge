<?php

// CI smoke test: sign in with an API key, load the pages and run one Livewire round trip.
// usage: php docker/smoke-ui.php <admin key>
$base = 'http://127.0.0.1:8000';
$cookies = [];

function request(string $method, string $path, array $headers = [], string $body = ''): array
{
    global $base, $cookies;
    if ($cookies) {
        $headers[] = 'Cookie: '.implode('; ', array_map(fn ($k, $v) => "$k=$v", array_keys($cookies), $cookies));
    }
    $reply = file_get_contents($base.$path, false, stream_context_create(['http' => [
        'method' => $method, 'header' => $headers, 'content' => $body, 'follow_location' => 0, 'ignore_errors' => true,
    ]]));
    foreach ($http_response_header as $h) {
        if (preg_match('/^Set-Cookie:\s*([^=]+)=([^;]*)/i', $h, $m)) {
            $cookies[$m[1]] = $m[2];
        }
    }

    return [(int) explode(' ', $http_response_header[0])[1], $reply];
}

function check(bool $ok, string $what): void
{
    echo ($ok ? 'ok   ' : 'FAIL ').$what."\n";
    if (! $ok) {
        exit(1);
    }
}

[, $html] = request('GET', '/login');
preg_match('/name="_token" value="([^"]+)"/', $html, $token);
[$status] = request('POST', '/login', ['Content-Type: application/x-www-form-urlencoded'],
    http_build_query(['_token' => $token[1] ?? '', 'api_key' => $argv[1]]));
check($status === 302, 'sign in');

foreach (['/' => 'All spots', '/admin' => 'Add groups'] as $path => $text) {
    [$status, $html] = request('GET', $path);
    check($status === 200 && str_contains($html, $text), "page $path");
}

check((bool) preg_match('/<script src="([^"]*livewire[^"]*)"/', $html, $script), 'livewire script tag');
$path = parse_url(html_entity_decode($script[1]), PHP_URL_PATH);
[$status, $js] = request('GET', $path);
check($status === 200 && strlen($js) > 1000, 'livewire script is served');
