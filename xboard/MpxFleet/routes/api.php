<?php

use Illuminate\Support\Facades\Route;
use Plugin\MpxFleet\Controllers\AdminController;
use Plugin\MpxFleet\Controllers\ApiController;
use Plugin\MpxFleet\Services\FormChoices;

Route::pushMiddlewareToGroup('api', FormChoices::class);

// See api/README.md of the project. MPX Provision has the same addresses.
Route::prefix('api/v1/mpx')->group(function () {
    Route::get('info', [ApiController::class, 'info']);
    Route::post('login', [ApiController::class, 'login']);
    Route::post('logout', [ApiController::class, 'logout']);
    Route::get('config', [ApiController::class, 'config']);
    Route::get('link', [ApiController::class, 'link']);
    Route::post('link/reset', [ApiController::class, 'resetLink']);
    Route::get('link/{token}', [ApiController::class, 'byLink']);
    Route::get('devices', [ApiController::class, 'devices']);
    Route::post('devices/remove', [ApiController::class, 'removeDevice']);
    Route::get('downloads', [ApiController::class, 'downloads']);
    Route::post('exit/{token}', [ApiController::class, 'exit']);
});

Route::prefix('api/v2/' . admin_setting('secure_path', admin_setting('frontend_admin_path', hash('crc32b', config('app.key')))) . '/mpx')
    ->middleware(['admin', 'log'])
    ->group(function () {
        foreach (['tunnel', 'relay', 'landing', 'user', 'online'] as $page) {
            Route::get("$page/fetch", [AdminController::class, $page . 'Fetch']);
            if ($page !== 'online') {
                Route::post("$page/save", [AdminController::class, $page . 'Save']);
            }
            if ($page !== 'user') {
                Route::post("$page/drop", [AdminController::class, $page . 'Drop']);
            }
        }
    });
