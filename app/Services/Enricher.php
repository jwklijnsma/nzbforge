<?php

namespace App\Services;

use App\Support\Time;
use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Http;
use Illuminate\Support\Facades\Log;

/**
 * Metadata enrichment, all free: TV via TVmaze (no key), movies via Cinemeta (no key) or TMDB when
 * TMDB_API_KEY is set. Cinemeta also fills in shows TVmaze doesn't know and movies TMDB doesn't find.
 */
class Enricher
{
    private const CACHE_HOURS = 12;

    private const MAX_REPLY = 4194304;

    private const FIELDS = ['meta_title', 'year', 'overview', 'poster_url', 'rating', 'imdbid', 'tvdbid', 'tmdbid', 'genres', 'website'];

    private const TMDB_GENRES = [28 => 'Action', 12 => 'Adventure', 16 => 'Animation', 35 => 'Comedy', 80 => 'Crime', 99 => 'Documentary',
        18 => 'Drama', 10751 => 'Family', 14 => 'Fantasy', 36 => 'History', 27 => 'Horror', 10402 => 'Music', 9648 => 'Mystery',
        10749 => 'Romance', 878 => 'Science Fiction', 10770 => 'TV Movie', 53 => 'Thriller', 10752 => 'War', 37 => 'Western'];

    private array $next = [];

    private function cfg(string $key): mixed
    {
        return config("nzbforge.enrich.$key");
    }

    /** GET JSON, spaced per site so lookups stay inside its rate limit. Null on 404. */
    private function get(string $url): ?array
    {
        $host = parse_url($url, PHP_URL_HOST);
        $perSecond = ['api.tvmaze.com' => 2, 'api.themoviedb.org' => 20][$host]
            ?? ($host === parse_url($this->cfg('cinemeta_url'), PHP_URL_HOST) ? 5 : null);
        for ($attempt = 1; ; $attempt++) {
            if ($perSecond) {
                $wait = ($this->next[$host] ?? 0) - microtime(true);
                if ($wait > 0) {
                    usleep((int) ($wait * 1e6));
                }
                $this->next[$host] = microtime(true) + 1 / $perSecond;
            }
            $r = Http::withUserAgent('nzbforge/0.1')->acceptJson()->timeout(20)->get($url);
            if ($r->status() === 429 && $attempt === 1) {
                usleep((int) (min(10, (float) ($r->header('Retry-After') ?: 2)) * 1e6));

                continue;
            }
            if ($r->status() === 404) {
                return null;
            }
            $r->throw();
            $body = $r->body();

            return strlen($body) > self::MAX_REPLY ? throw new \RuntimeException('reply too large') : json_decode($body, true, 64, JSON_THROW_ON_ERROR);
        }
    }

    /** Only plain http(s): it ends up as a link or an image in the browser. */
    private static function httpUrl(mixed $u): ?string
    {
        $u = is_string($u) ? trim($u) : '';

        return preg_match('#^https?://#i', $u) ? $u : null;
    }

    private static function clean(?string $s): string
    {
        return trim(preg_replace('/\s+/u', ' ', html_entity_decode(preg_replace('/<[^>]+>/', ' ', (string) $s), ENT_QUOTES | ENT_HTML5, 'UTF-8')) ?? '');
    }

    private function tvmaze(string $title): ?array
    {
        if (! $d = $this->get('https://api.tvmaze.com/singlesearch/shows?q='.rawurlencode($title))) {
            return null;
        }
        $ext = $d['externals'] ?? [];

        return [
            'meta_title' => $d['name'] ?? null,
            'year' => ! empty($d['premiered']) ? (int) substr($d['premiered'], 0, 4) : null,
            'overview' => self::clean($d['summary'] ?? ''),
            'poster_url' => $d['image']['medium'] ?? null,
            'rating' => $d['rating']['average'] ?? null,
            'imdbid' => $ext['imdb'] ?? null,
            'tvdbid' => $ext['thetvdb'] ?? null,
            'genres' => implode(', ', $d['genres'] ?? []),
            'website' => $d['url'] ?? null,
        ];
    }

    private function tmdb(string $title, ?int $year): ?array
    {
        $key = $this->cfg('tmdb_key');
        $q = ['api_key' => $key, 'query' => $title] + ($year ? ['year' => $year] : []);
        $results = $this->get('https://api.themoviedb.org/3/search/movie?'.http_build_query($q))['results'] ?? [];
        if (! $results) {
            return null;
        }
        $m = $results[0];
        $imdb = null;
        try {
            $imdb = $this->get("https://api.themoviedb.org/3/movie/{$m['id']}/external_ids?api_key=".rawurlencode($key))['imdb_id'] ?? null;
        } catch (\Throwable) {
        }

        return [
            'meta_title' => $m['title'] ?? null,
            'year' => ! empty($m['release_date']) ? (int) substr($m['release_date'], 0, 4) : null,
            'overview' => self::clean($m['overview'] ?? ''),
            'poster_url' => ! empty($m['poster_path']) ? "https://image.tmdb.org/t/p/w342{$m['poster_path']}" : null,
            'rating' => ! empty($m['vote_average']) ? round($m['vote_average'], 1) : null,
            'imdbid' => $imdb ?: null,
            'tmdbid' => $m['id'],
            'genres' => implode(', ', array_filter(array_map(fn ($g) => self::TMDB_GENRES[$g] ?? null, $m['genre_ids'] ?? []))),
            'website' => "https://www.themoviedb.org/movie/{$m['id']}",
        ];
    }

    private static function norm(?string $s): string
    {
        return preg_replace('/[^a-z0-9]+/', '', mb_strtolower((string) $s));
    }

    /** Free, keyless lookup: search the catalogue, pick the best title/year match, then fetch its details. */
    public function cinemeta(string $kind, string $title, ?int $year = null): ?array
    {
        $type = $kind === 'tv' ? 'series' : 'movie';
        $base = $this->cfg('cinemeta_url');
        $metas = $this->get("$base/catalog/$type/top/search=".rawurlencode($title).'.json')['metas'] ?? [];
        if (! $metas) {
            return null;
        }
        $score = function (array $m) use ($title, $year) {
            $y = substr((string) ($m['releaseInfo'] ?? ''), 0, 4);
            $y = ctype_digit($y) ? (int) $y : null;
            $same = self::norm($m['name'] ?? '') === self::norm($title);
            $yearOk = ! $year || ($y !== null && abs($y - $year) <= 1);

            return [(int) ($same && $yearOk), (int) $yearOk, (int) $same];
        };
        $best = $metas[0];
        foreach (array_slice($metas, 1, 9) as $m) { // the first (most relevant) one wins ties
            if ($score($m) > $score($best)) {
                $best = $m;
            }
        }
        if ($kind === 'movie' && $year && ! $score($best)[1]) {
            return null; // wrong film is worse than no film
        }
        $d = $this->get("$base/meta/$type/".rawurlencode((string) $best['id']).'.json')['meta'] ?? [];
        $imdb = (string) (($d['imdb_id'] ?? null) ?: ($best['imdb_id'] ?? null) ?: $best['id']);
        $y = substr((string) (($d['year'] ?? null) ?: ($d['releaseInfo'] ?? null) ?: ($best['releaseInfo'] ?? '')), 0, 4);
        $isImdb = str_starts_with($imdb, 'tt');
        $info = [
            'meta_title' => ($d['name'] ?? null) ?: ($best['name'] ?? null),
            'year' => ctype_digit($y) ? (int) $y : null,
            'overview' => self::clean($d['description'] ?? ''),
            'poster_url' => ($d['poster'] ?? null) ?: ($best['poster'] ?? null),
            'rating' => is_numeric($d['imdbRating'] ?? null) ? round((float) $d['imdbRating'], 1) : null,
            'imdbid' => $isImdb ? $imdb : null,
            'genres' => implode(', ', ($d['genres'] ?? null) ?: ($d['genre'] ?? null) ?: []),
            'website' => $isImdb ? "https://www.imdb.com/title/$imdb/" : null,
        ];
        if (! empty($d['moviedb_id'])) {
            $info['tmdbid'] = (int) $d['moviedb_id'];
        }
        if (! empty($d['tvdb_id'])) {
            $info['tvdbid'] = (int) $d['tvdb_id'];
        }

        return $info;
    }

    /** First source that knows the title wins; a failure of one source falls through to the next. */
    private function lookup(string $kind, string $title, ?int $year): ?array
    {
        $sources = $kind === 'tv' ? [fn () => $this->tvmaze($title)] : ($this->cfg('tmdb_key') ? [fn () => $this->tmdb($title, $year)] : []);
        if ($this->cfg('cinemeta')) {
            $sources[] = fn () => $this->cinemeta($kind, $title, $year);
        }
        $error = null;
        foreach ($sources as $source) {
            try {
                $info = $source();
            } catch (\Throwable $e) {
                $error = $e;

                continue;
            }
            if ($info) {
                return $info;
            }
        }

        return $error ? throw $error : null;
    }

    /** Metadata another release with the same title already got: no web lookup. */
    private function known(string $kind, string $title, ?int $year): ?array
    {
        $q = DB::table('releases')->whereBetween('category', $kind === 'tv' ? [5000, 5999] : [2000, 2999])
            ->where('title', $title)->whereNotNull('meta_title')->whereNotNull('genres');
        if ($kind === 'movie' && $year) {
            $q->where('year', $year);
        }
        $r = $q->orderByDesc('enriched_at')->first(self::FIELDS);

        return $r ? (array) $r : null;
    }

    /** Look up TV/movie releases without metadata. Returns how many matched. */
    public function run(?int $limit = null): int
    {
        $limit ??= $this->cfg('per_pass');
        $movies = $this->cfg('tmdb_key') || $this->cfg('cinemeta');
        $rows = DB::table('releases')->whereNotNull('title')
            ->where(function ($q) use ($movies) {
                $q->whereBetween('category', [5000, 5999]);
                if ($movies) {
                    $q->orWhereBetween('category', [2000, 2999]);
                }
            })
            // new releases, plus ones matched before genres were stored
            ->where(fn ($q) => $q->whereNull('enriched_at')->orWhere(fn ($q) => $q->whereNotNull('meta_title')->whereNull('genres')))
            ->orderByDesc('posted')->limit($limit)->get(['id', 'category', 'title', 'year', 'genres']);
        $results = [];
        $found = $web = $updated = 0;
        foreach ($rows as $r) {
            $kind = $r->category >= 5000 ? 'tv' : 'movie';
            $year = $kind === 'movie' && $r->year !== null ? (int) $r->year : null; // a show's year is its premiere
            $key = "$kind|".mb_strtolower($r->title)."|$year";
            if (! array_key_exists($key, $results)) {
                $cacheKey = 'meta:'.sha1($key);
                $hit = Cache::get($cacheKey);
                if ($hit !== null) {
                    $results[$key] = $hit ?: null;
                } elseif ($info = $this->known($kind, $r->title, $year)) {
                    $results[$key] = $info;
                } else {
                    try {
                        $results[$key] = $this->lookup($kind, $r->title, $year);
                        $web++;
                        Cache::put($cacheKey, $results[$key] ?? false, self::CACHE_HOURS * 3600);
                    } catch (\Throwable $e) { // network/rate limit: leave pending, try next pass
                        Log::warning("lookup failed for '{$r->title}': {$e->getMessage()}");
                        $results[$key] = false;
                    }
                }
            }
            $info = $results[$key];
            if ($info === false) {
                continue;
            }
            $values = ['enriched_at' => Time::db()];
            if ($info) {
                $found++;
                foreach ($info as $f => $v) {
                    if ($f === 'poster_url' || $f === 'website') {
                        $v = self::httpUrl($v);
                    }
                    if ($v !== null && $v !== '') {
                        $values[$f] = $v;
                    }
                }
                $values['genres'] = (string) ($info['genres'] ?? '');
            } elseif ($r->genres === null) {
                $values['genres'] = ''; // looked up, none known (stops re-checking every pass)
            }
            DB::table('releases')->where('id', $r->id)->update($values);
            $updated++;
        }
        if (count($rows)) {
            Log::info("enrich: $found of ".count($rows)." releases matched ($web web lookups)");
        }

        return $found;
    }
}
