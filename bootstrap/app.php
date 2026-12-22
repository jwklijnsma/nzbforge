<?php

use App\Http\Middleware\ApiKey;
use App\Http\Middleware\SecurityHeaders;
use App\Http\Middleware\WebUser;
use Illuminate\Foundation\Application;
use Illuminate\Foundation\Configuration\Exceptions;
use Illuminate\Foundation\Configuration\Middleware;
use Illuminate\Support\Facades\Route;
use Symfony\Component\HttpKernel\Exception\HttpException;

return Application::configure(basePath: dirname(__DIR__))
    ->withRouting(
        web: __DIR__.'/../routes/web.php',
        commands: __DIR__.'/../routes/console.php',
        // Newznab, the JSON API and the health check carry no session or CSRF token
        then: fn () => Route::group([], __DIR__.'/../routes/api.php'),
    )
    ->withMiddleware(function (Middleware $middleware) {
        $middleware->append(SecurityHeaders::class);
        // Same default as before: only a proxy on this host may set the client scheme and host
        $proxies = trim((string) env('FORWARDED_ALLOW_IPS', '127.0.0.1'));
        $middleware->trustProxies(at: $proxies === '*' ? '*' : array_filter(array_map('trim', explode(',', $proxies))));
        $middleware->alias(['apikey' => ApiKey::class, 'webuser' => WebUser::class]);
    })
    ->withExceptions(function (Exceptions $exceptions) {
        $exceptions->render(function (HttpException $e, $request) {
            if ($request->is('web/*')) {
                return response()->json(['detail' => $e->getMessage()], $e->getStatusCode());
            }
        });
    })->create();
