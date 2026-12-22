<?php

namespace App\Support;

use App\Services\NetAcl;
use App\Services\Oidc;
use Illuminate\Support\Facades\DB;

/** Who is signed in to the web interface. */
final class WebSession
{
    public static function signIn(object $user, ?int $ssoExpires = null): void
    {
        session()->regenerate();
        session(['uid' => $user->id, 'kh' => hash('sha256', $user->api_key), 'sso' => $ssoExpires]);
    }

    public static function signOut(): void
    {
        session()->invalidate();
        session()->regenerateToken();
    }

    public static function user(): ?object
    {
        $uid = session('uid');
        if (! $uid || ! ($user = DB::table('users')->where('id', $uid)->first())) {
            return null;
        }
        $sso = session('sso');
        if (Oidc::enabled()) {
            // With single sign-on on, an API key is not a way into the web page
            return $sso && $sso > time() ? $user : null;
        }
        // A rotated key ends the session, and the IP allowlist applies to key sign-ins
        if ($sso || ! hash_equals(hash('sha256', $user->api_key), (string) session('kh')) || ! NetAcl::allows(NetAcl::clientIp(request()))) {
            return null;
        }

        return $user;
    }
}
