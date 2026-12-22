<?php

namespace App\Http\Middleware;

use App\Support\WebSession;
use Closure;
use Illuminate\Http\Request;

class WebUser
{
    public function handle(Request $request, Closure $next, ?string $role = null)
    {
        $user = WebSession::user();
        if (! $user) {
            return redirect('/login');
        }
        abort_if($role === 'admin' && ! $user->is_admin, 403, 'Admin only');

        return $next($request);
    }
}
