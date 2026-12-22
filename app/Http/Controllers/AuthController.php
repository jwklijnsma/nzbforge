<?php

namespace App\Http\Controllers;

use App\Services\NetAcl;
use App\Services\Oidc;
use App\Services\Users;
use App\Support\WebSession;
use Illuminate\Http\Request;

class AuthController
{
    private static function text(string $body, int $status)
    {
        return response($body, $status, ['Content-Type' => 'text/plain']);
    }

    public function form()
    {
        return WebSession::user() ? redirect('/') : response()->view('login', ['sso' => Oidc::enabled()]);
    }

    public function login(Request $request)
    {
        abort_if(Oidc::enabled(), 403);
        $key = $request->input('api_key');
        $user = is_string($key) ? Users::byKey(trim($key)) : null;
        if (! $user) {
            return back()->withErrors(['api_key' => 'That API key was not accepted.']);
        }
        if (! NetAcl::allows(NetAcl::clientIp($request))) {
            return back()->withErrors(['api_key' => 'This API key may not be used from your IP address.']);
        }
        WebSession::signIn($user);

        return redirect('/');
    }

    public function logout(Oidc $oidc)
    {
        $sso = Oidc::enabled() && session('sso');
        WebSession::signOut();

        return redirect()->away($sso ? $oidc->logoutUrl() : url('/login'));
    }

    public function ssoInfo()
    {
        return ['enabled' => Oidc::enabled()];
    }

    public function ssoLogin(Request $request, Oidc $oidc)
    {
        if (! Oidc::enabled()) {
            return self::text('single sign-on is not configured', 404);
        }
        try {
            [$url, $pending] = $oidc->login((string) $request->query('next', '/'));
        } catch (\Throwable) {
            return self::text('login failed: the identity provider did not answer', 502);
        }
        session(['oidc' => $pending]);

        return redirect()->away($url);
    }

    public function callback(Request $request, Oidc $oidc)
    {
        if (! Oidc::enabled()) {
            return self::text('single sign-on is not configured', 404);
        }
        try {
            $login = $oidc->callback(array_filter($request->query(), 'is_string'), session()->pull('oidc'));
        } catch (\App\Services\OidcException) {
            return self::text('login failed', 403);
        } catch (\Throwable) {
            return self::text('login failed: the identity provider did not answer', 502);
        }
        WebSession::signIn($oidc->user($login), $login['exp']);

        return redirect($login['next']);
    }
}
