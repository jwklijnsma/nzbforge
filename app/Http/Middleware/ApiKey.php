<?php

namespace App\Http\Middleware;

use App\Services\NetAcl;
use App\Services\Users;
use Closure;
use Illuminate\Http\Request;

/** X-Api-Key for the JSON API; `apikey:admin` for admin-only routes. */
class ApiKey
{
    public function handle(Request $request, Closure $next, ?string $role = null)
    {
        $user = Users::byKey((string) $request->header('X-Api-Key'));
        abort_unless($user !== null, 401, 'Invalid API key');
        abort_unless(NetAcl::allows(NetAcl::clientIp($request)), 403, 'This API key may not be used from your IP address');
        abort_if($role === 'admin' && ! $user->is_admin, 403, 'Admin only');
        $request->attributes->set('user', $user);

        return $next($request);
    }
}
