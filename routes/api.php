<?php

use App\Http\Controllers\ApiController;
use App\Http\Controllers\AuthController;
use App\Http\Controllers\NewznabController;
use App\Services\Status;
use App\Support\State;
use Illuminate\Support\Facades\Route;

// Container health: 200 while the web server answers and, if the scanner is on, its process is alive.
// No database query: while the scanner writes heavily a query can wait, and a failing check restarts the container.
Route::get('/healthz', fn () => Status::scannerEnabled() && ! State::locked('scanner')
    ? response('scanner process stopped', 503, ['Content-Type' => 'text/plain'])
    : response('ok', 200, ['Content-Type' => 'text/plain']));

Route::get('/api', NewznabController::class);
Route::get('/web/sso', [AuthController::class, 'ssoInfo']);

Route::prefix('web')->controller(ApiController::class)->group(function () {
    Route::middleware('apikey')->group(function () {
        Route::get('me', 'me');
        Route::get('search', 'search');
        Route::get('categories', 'categories');
        Route::get('release/{guid}', 'show');
        Route::post('release/{guid}/send', 'send');
        Route::get('stats', 'stats');
        Route::get('jobs', 'jobs');
    });
    Route::middleware('apikey:admin')->group(function () {
        Route::get('groups', 'groups');
        Route::post('groups', 'storeGroup');
        Route::post('groups/import', 'import');
        Route::patch('groups/{name}', 'updateGroup');
        Route::delete('groups/{name}', 'destroyGroup');
        Route::post('pull', 'pull');
        Route::get('spotnet', 'spotnet');
        Route::get('maintenance', 'maintenance');
        Route::post('maintenance/reindex', 'reindex');
        Route::post('maintenance/cleanup', 'cleanup');
    });
});
