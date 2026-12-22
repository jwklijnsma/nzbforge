<?php

namespace App\Http\Controllers;

use App\Services\NetAcl;
use App\Services\Newznab;
use App\Services\Nzb;
use App\Services\Oidc;
use App\Services\Releases;
use App\Services\Search;
use App\Services\Users;
use App\Spotnet\Spotnet;
use App\Support\Errors;
use Illuminate\Contracts\Encryption\DecryptException;
use Illuminate\Cookie\CookieValuePrefix;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Crypt;
use Illuminate\Support\Facades\DB;

/** Newznab API: what Prowlarr / Sonarr / Radarr talk to. */
class NewznabController
{
    private static function xml(string $body)
    {
        return response($body, 200, ['Content-Type' => 'application/xml']);
    }

    private static function int(mixed $v, int $default, int $lo = 0, int $hi = 1000000000): int
    {
        return is_string($v) && preg_match('/^\s*-?\d+\s*$/', $v) ? max($lo, min($hi, (int) $v)) : $default;
    }

    /** API keys may be limited to NZBFORGE_API_ALLOWED_IPS; a browser signed in through SSO is exempt. */
    private static function ipOk(Request $request): bool
    {
        if (NetAcl::allows(NetAcl::clientIp($request))) {
            return true;
        }
        if (! Oidc::enabled() || ! $request->cookies->has(config('session.cookie'))) {
            return false;
        }
        // these routes have no cookie middleware: decrypt the session cookie here
        try {
            $name = config('session.cookie');
            $id = CookieValuePrefix::validate($name, Crypt::decryptString((string) $request->cookies->get($name)), Crypt::getAllKeys());
        } catch (DecryptException) {
            return false;
        }
        if (! $id) {
            return false;
        }
        $session = app('session')->driver();
        $session->setId($id);
        $session->start();

        return (int) $session->get('sso') > time();
    }

    public function __invoke(Request $request, Spotnet $spotnet)
    {
        $p = array_filter($request->query(), 'is_string');
        $t = $p['t'] ?? '';
        $base = rtrim($request->root(), '/');
        if ($t === 'caps') {
            return self::xml(Newznab::caps($base));
        }
        $user = Users::byKey($p['apikey'] ?? '');
        if (! $user) {
            return self::xml(Newznab::error(100, 'Incorrect user credentials'));
        }
        if (! self::ipOk($request)) {
            return self::xml(Newznab::error(100, 'API key not allowed from this IP address'));
        }

        if (in_array($t, ['search', 'tvsearch', 'movie'], true)) {
            $limit = self::int($p['limit'] ?? null, 50, 1, 100);
            $offset = self::int($p['offset'] ?? null, 0);
            $query = Search::query(array_intersect_key($p, array_flip(['q', 'cat', 'season', 'ep', 'maxage', 'tvdbid', 'imdbid', 'tmdbid'])));
            [$total] = Search::count($query);
            $rows = $query->orderByDesc('posted')->limit($limit)->offset($offset)->get()->map(fn ($r) => Releases::row($r))->all();

            return self::xml(Newznab::rss($rows, $total, $offset, $base, $user->api_key));
        }

        if ($t === 'get' || $t === 'details') {
            $rel = Releases::find($p['id'] ?? '');
            if (! $rel) {
                return self::xml(Newznab::error(300, 'No such item'));
            }
            if ($t === 'details') {
                return self::xml(Newznab::rss([$rel], 1, 0, $base, $user->api_key));
            }
            try {
                $rel = $spotnet->ensureNzb($rel); // a spot's NZB is downloaded on its first grab
            } catch (\Throwable $e) {
                return self::xml(Newznab::error(300, 'NZB not available: '.Errors::public($e, 'the NZB could not be fetched')));
            }
            try {
                $body = Nzb::build($rel);
            } catch (\InvalidArgumentException $e) {
                return self::xml(Newznab::error(300, "NZB not available: {$e->getMessage()}"));
            }
            DB::table('releases')->where('id', $rel['id'])->increment('grabs');

            return response($body, 200, ['Content-Type' => 'application/x-nzb', 'Content-Disposition' => Nzb::contentDisposition($rel['name'])]);
        }

        return self::xml(Newznab::error(202, 'No such function'));
    }
}
