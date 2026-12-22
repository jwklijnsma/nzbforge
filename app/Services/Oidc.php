<?php

namespace App\Services;

use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\Http;

/**
 * Optional OIDC login (authentik or any OpenID Connect provider): authorization code flow with PKCE, state and
 * nonce. The ID token comes straight from the token endpoint over TLS with the client secret, so its signature
 * is not checked again (OpenID Connect Core 3.1.3.7, rule 6); issuer, audience, expiry and nonce are.
 */
class Oidc
{
    public static function enabled(): bool
    {
        return config('nzbforge.oidc.issuer') !== '';
    }

    private function cfg(): array
    {
        $c = config('nzbforge.oidc');
        if ($c['client_secret'] === '' && $c['client_secret_file'] !== '') {
            $c['client_secret'] = trim((string) file_get_contents($c['client_secret_file']));
        }
        foreach (['client_id' => 'OIDC_CLIENT_ID', 'client_secret' => 'OIDC_CLIENT_SECRET', 'public_url' => 'PUBLIC_URL'] as $k => $env) {
            if ($c[$k] === '') {
                throw new OidcException("NZBFORGE_OIDC_ISSUER is set but not: NZBFORGE_$env");
            }
        }
        $c['issuer'] = rtrim($c['issuer'], '/').'/';

        return $c;
    }

    /** A path on this site, or "/": "//host" and "/\host" are read by browsers as another site. */
    public static function safeNext(mixed $path): string
    {
        if (! is_string($path) || ! str_starts_with($path, '/') || str_starts_with($path, '//') || str_contains($path, '\\')
            || strlen($path) > 1024 || preg_match('/[\x00-\x1f\x7f]/', $path)) {
            return '/';
        }

        return $path;
    }

    private function metadata(): array
    {
        $issuer = $this->cfg()['issuer'];

        return Cache::remember('oidc:'.sha1($issuer), 3600, function () use ($issuer) {
            $meta = Http::timeout(10)->get($issuer.'.well-known/openid-configuration')->throw()->json();
            if (rtrim($meta['issuer'] ?? '', '/') !== rtrim($issuer, '/')) {
                throw new OidcException('issuer in the discovery document does not match');
            }

            return $meta;
        });
    }

    private static function b64url(string $data): string
    {
        return rtrim(strtr(base64_encode($data), '+/', '-_'), '=');
    }

    /** [url to send the browser to, what to keep in its session] */
    public function login(string $next = '/'): array
    {
        $c = $this->cfg();
        $pending = ['state' => self::b64url(random_bytes(24)), 'nonce' => self::b64url(random_bytes(24)),
            'verifier' => self::b64url(random_bytes(48)), 'next' => self::safeNext($next), 't' => time()];
        $query = http_build_query(['response_type' => 'code', 'client_id' => $c['client_id'],
            'redirect_uri' => $c['public_url'].'/auth/callback', 'scope' => 'openid profile email', 'state' => $pending['state'],
            'nonce' => $pending['nonce'], 'code_challenge' => self::b64url(hash('sha256', $pending['verifier'], true)),
            'code_challenge_method' => 'S256']);

        return [$this->metadata()['authorization_endpoint']."?$query", $pending];
    }

    /** Finish a login: ['user' => , 'groups' => , 'exp' => , 'next' => ] */
    public function callback(array $params, ?array $pending): array
    {
        if (! empty($params['error'])) {
            throw new OidcException('login refused');
        }
        if (! $pending || $pending['t'] < time() - 600 || ! hash_equals($pending['state'], (string) ($params['state'] ?? ''))) {
            throw new OidcException('login expired or not started here, try again');
        }
        if (empty($params['code'])) {
            throw new OidcException('no authorization code');
        }
        $c = $this->cfg();
        $r = Http::timeout(10)->withBasicAuth($c['client_id'], $c['client_secret'])->asForm()->post($this->metadata()['token_endpoint'], [
            'grant_type' => 'authorization_code', 'code' => (string) $params['code'],
            'redirect_uri' => $c['public_url'].'/auth/callback', 'code_verifier' => $pending['verifier']]);
        if (! $r->successful()) {
            throw new OidcException("token endpoint answered {$r->status()}");
        }
        $part = explode('.', (string) $r->json('id_token'))[1] ?? '';
        $claims = json_decode((string) base64_decode(strtr($part, '-_', '+/')), true);
        if (! is_array($claims)) {
            throw new OidcException('malformed ID token');
        }
        if (rtrim((string) ($claims['iss'] ?? ''), '/') !== rtrim($c['issuer'], '/')) {
            throw new OidcException('ID token from another issuer');
        }
        if (! in_array($c['client_id'], (array) ($claims['aud'] ?? []), true)) {
            throw new OidcException('ID token for another client');
        }
        if ((float) ($claims['exp'] ?? 0) < time()) {
            throw new OidcException('ID token expired');
        }
        if (($claims['nonce'] ?? null) !== $pending['nonce']) {
            throw new OidcException('nonce mismatch');
        }
        $groups = array_slice(array_map('strval', (array) ($claims['groups'] ?? [])), 0, 100);
        if ($c['allowed_groups'] && ! array_intersect($c['allowed_groups'], $groups)) {
            throw new OidcException('your account is not in a group that may use this app');
        }
        $user = (string) (($claims['preferred_username'] ?? null) ?: ($claims['email'] ?? null) ?: ($claims['sub'] ?? ''));

        return ['user' => mb_substr($user, 0, 64), 'groups' => $groups, 'exp' => time() + (int) ($c['session_hours'] * 3600),
            'next' => $pending['next']];
    }

    public function logoutUrl(): string
    {
        try {
            return $this->metadata()['end_session_endpoint'] ?? '/';
        } catch (\Throwable) {
            return '/';
        }
    }

    /** The user of a verified login, created on the first one; members of the admin groups are admin. */
    public function user(array $session): object
    {
        $admins = config('nzbforge.oidc.admin_groups');
        $admin = (bool) array_intersect($admins, $session['groups']);
        $user = \Illuminate\Support\Facades\DB::table('users')->where('username', $session['user'])->first();
        if (! $user) {
            Users::create($session['user'], $admin);
        } elseif ($admins) {
            \Illuminate\Support\Facades\DB::table('users')->where('id', $user->id)->update(['is_admin' => $admin]);
        }

        return \Illuminate\Support\Facades\DB::table('users')->where('username', $session['user'])->first();
    }
}
