<?php

use Illuminate\Support\Facades\Route;
use Plugin\MpxFleet\Controllers\AdminController;
use Plugin\MpxFleet\Controllers\ApiController;
use Plugin\MpxFleet\Services\FormChoices;

Route::pushMiddlewareToGroup('api', FormChoices::class);

// See api/README.md of the project. MPX Provision has the same addresses.
Route::prefix('api/v1/mpx')->group(function () {
    Route::get('sub/{token}', [ApiController::class, 'subscription']);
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
            if ($page !== 'user' && $page !== 'online') {
                Route::post("$page/drop", [AdminController::class, $page . 'Drop']);
            }
        }
    });
