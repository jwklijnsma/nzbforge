<?php

namespace App\Services;

use Illuminate\Support\Facades\Http;

/** Send an NZB to NZBGet or SABnzbd (Spotweb's 'send to downloader'). */
final class Downloader
{
    private const PRIORITIES = [
        'nzbget' => ['low' => -50, 'normal' => 0, 'high' => 50, 'veryhigh' => 100, 'force' => 900],
        'sabnzbd' => ['low' => -1, 'normal' => 0, 'high' => 1, 'veryhigh' => 1, 'force' => 2],
    ];

    private const DEFAULT_CATS = [
        'nzbget' => [1000 => 'Software', 2000 => 'Movies', 3000 => 'Music', 4000 => 'Software', 5000 => 'Series'],
        'sabnzbd' => [1000 => 'software', 2000 => 'movies', 3000 => 'audio', 4000 => 'software', 5000 => 'tv'],
    ];

    public static function name(): ?string
    {
        $cfg = config('nzbforge.downloader');

        return $cfg['url'] ? (['nzbget' => 'NZBGet', 'sabnzbd' => 'SABnzbd'][$cfg['kind']] ?? null) : null;
    }

    public static function categoryFor(int $cat): string
    {
        $cfg = config('nzbforge.downloader');
        $map = self::DEFAULT_CATS[$cfg['kind']] ?? [];
        if ($cfg['categories'] !== '') {
            $map = [];
            foreach (explode(',', $cfg['categories']) as $p) {
                if (str_contains($p, '=')) {
                    [$k, $v] = explode('=', $p, 2);
                    $map[(int) $k] = $v;
                }
            }
        }

        return $map[$cat] ?? $map[$cat - $cat % 1000] ?? '';
    }

    public static function send(string $nzb, string $title, int $cat): void
    {
        $cfg = config('nzbforge.downloader');
        if (! self::name()) {
            throw new \RuntimeException('No downloader configured (DOWNLOADER and DOWNLOADER_URL)');
        }
        // http(s) only, and no credentials in the URL (they go in DOWNLOADER_USER / DOWNLOADER_PASS)
        $u = parse_url($cfg['url']) ?: [];
        if (! in_array($u['scheme'] ?? '', ['http', 'https'], true) || empty($u['host']) || isset($u['user']) || isset($u['pass'])) {
            throw new \RuntimeException('DOWNLOADER_URL must be http:// or https://host:port without a user name or password');
        }
        $category = self::categoryFor($cat);
        $file = Nzb::safeFilename($title);
        // no redirects: they would send the credentials to whatever host they name
        $http = Http::timeout(30)->withoutRedirecting();
        if ($cfg['kind'] === 'nzbget') {
            if ($cfg['user'] !== '') {
                $http = $http->withBasicAuth($cfg['user'], $cfg['pass']);
            }
            $res = self::reply($http->asJson()->post("{$cfg['url']}/jsonrpc", ['method' => 'append', 'params' => [
                $file, base64_encode($nzb), $category, self::PRIORITIES['nzbget'][$cfg['priority']] ?? 0,
                false, false, '', 0, 'SCORE', [],
            ]]));
            if (($res['result'] ?? 0) <= 0) {
                throw new \RuntimeException('NZBGet refused the NZB: '.json_encode($res['error'] ?? $res));
            }

            return;
        }
        $query = http_build_query(['mode' => 'addfile', 'apikey' => $cfg['apikey'], 'output' => 'json', 'nzbname' => $title,
            'cat' => $category, 'priority' => self::PRIORITIES['sabnzbd'][$cfg['priority']] ?? 0]);
        $res = self::reply($http->attach('name', $nzb, $file, ['Content-Type' => 'application/x-nzb'])->post("{$cfg['url']}/api?$query"));
        if (empty($res['status'])) {
            throw new \RuntimeException('SABnzbd refused the NZB: '.json_encode($res['error'] ?? $res));
        }
    }

    private static function reply(\Illuminate\Http\Client\Response $r): array
    {
        if ($r->status() >= 300) { // never the URL: SABnzbd's has the API key in it
            throw new \RuntimeException("the downloader answered HTTP {$r->status()}");
        }

        return json_decode(substr($r->body(), 0, 1048576), true) ?: [];
    }
}
