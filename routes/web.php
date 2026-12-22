<?php

use App\Http\Controllers\AuthController;
use App\Livewire\Admin;
use App\Livewire\Spots;
use Illuminate\Support\Facades\Route;

Route::get('/login', [AuthController::class, 'form'])->name('login');
Route::post('/login', [AuthController::class, 'login'])->middleware('throttle:20,1');
Route::post('/logout', [AuthController::class, 'logout']);
Route::get('/auth/login', [AuthController::class, 'ssoLogin']);
Route::get('/auth/callback', [AuthController::class, 'callback']);
Route::get('/auth/logout', [AuthController::class, 'logout']);
Route::get('/', Spots::class)->middleware('webuser');
Route::get('/admin', Admin::class)->middleware('webuser:admin');
