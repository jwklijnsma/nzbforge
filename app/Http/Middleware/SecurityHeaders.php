<?php

namespace App\Http\Middleware;

use Closure;
use Illuminate\Http\Request;

/** Browser hardening headers on every response; no caching of API answers (they hold API keys). */
class SecurityHeaders
{
    private const CSP = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; "
        ."img-src 'self' https: http: data:; connect-src 'self'; object-src 'none'; base-uri 'self'; "
        ."form-action 'self'; frame-ancestors 'none'";

    public function handle(Request $request, Closure $next)
    {
        $response = $next($request);
        $headers = $response->headers;
        $headers->set('X-Content-Type-Options', 'nosniff');
        $headers->set('Referrer-Policy', 'no-referrer');
        $headers->set('X-Frame-Options', 'DENY');
        $headers->set('Cross-Origin-Opener-Policy', 'same-origin');
        if ($request->is('api', 'web/*', 'auth/*')) {
            $headers->set('Cache-Control', 'no-store');
        } else {
            $headers->set('Content-Security-Policy', self::CSP);
        }

        return $response;
    }
}
